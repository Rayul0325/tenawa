//! Shared helpers of the `create*` tests: stand-in agent definitions (no
//! real agent is ever started), a bench over the in-memory engine that can
//! also run `machine.exec`, a second computer to hand calls to, and git in
//! scratch folders.
#![allow(dead_code)]

use crate::common::{HOST, START, Scratch, at};
use serde_json::{Map, Value, json};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tenawa_agents::{AgentSet, LiveAgentSet, USER_DIR_NAME};
use tenawa_core::{ErrorCode, StartMode, ToolError, ToolResult};
use tenawa_engine::fake::FakeEngine;
use tenawa_engine::{
    AttachRequest, Attachment, ChangeStream, Engine, EngineError, EngineExt, ListQuery, Refusal,
    SubscribeOptions,
};
use tenawa_session::Audience;
use tenawa_store::{HistoryEntry, HistoryQuery, Store};
use tenawa_tools::{
    BoxFuture, Caller, ComputerSessions, Computers, Dispatcher, HiddenSessions, ManualClock, SharedTool,
    ThisComputer, ToolContext, ToolSet,
};

/// The file the stand-in agent writes its arguments to, in the folder it was
/// started in: one argument after the other, each followed by a NUL byte.
///
/// It is written under another name and then given this one, so that a
/// test that finds it finds all of it: a file that the shell has opened
/// and not written yet would read as "no arguments".
pub const STANDIN_ARGS_FILE: &str = "standin-args";

/// The bare program name the stand-in agent `onpath` is started by.
pub const ONPATH_PROGRAM: &str = "tenawa-standin";

/// The launcher a program with a bare name is started through, so that the
/// engine cannot take the name for one of its templates.
pub const LAUNCHER: &str = "/usr/bin/env";

/// What the stand-in agent's command line starts with, before the options
/// tenawa adds: the program, its script and its name.
pub const STANDIN_COMMAND_LEN: usize = 4;

/// The stand-in agents: user definitions whose command is a harmless program.
///
/// - `standin` writes its arguments to [`STANDIN_ARGS_FILE`], reports `idle`
///   the way an agent does and stays alive. It has an option for the "do not
///   ask" mode (`--no-questions`) and one for reporting (`--report-status`).
/// - `plain` stays alive and has no option for the "do not ask" mode.
/// - `ghost` names a program, by its full path, that does not exist: the
///   engine cannot start it.
/// - `bare` is started by a bare program name (`cat`), found on the search
///   path, the way `claude` and `codex` are.
/// - `onpath` is started by the bare name [`ONPATH_PROGRAM`], a script a
///   test puts on the search path with [`write_onpath_program`]. It writes
///   its arguments like `standin`, reports `idle` and stays alive as itself,
///   so that it is recognized as `onpath` and nothing else.
/// - `absent` is started by a bare name no program on the search path has.
/// - `odd` and `dashed` have program names no launcher can carry (`a=b`,
///   `-x`).
pub fn write_agent_definitions(config_dir: &Path) -> PathBuf {
    let dir = config_dir.join(USER_DIR_NAME);
    std::fs::create_dir_all(&dir).unwrap();
    let standin = format!(
        r#"name = "standin"
programs = ["cat"]
command = ["/bin/sh", "-c", '''printf '%s\0' "$@" > {STANDIN_ARGS_FILE}.part; /bin/mv {STANDIN_ARGS_FILE}.part {STANDIN_ARGS_FILE}; printf '\033]7501;state=idle\033\\'; exec cat''', "standin"]
bypass_args = ["--no-questions"]
status_args = ["--report-status"]
"#
    );
    std::fs::write(dir.join("standin.toml"), standin).unwrap();
    std::fs::write(
        dir.join("plain.toml"),
        "name = \"plain\"\nprograms = [\"plain-agent\"]\ncommand = [\"/bin/sh\", \"-c\", \"exec cat\", \"plain\"]\n",
    )
    .unwrap();
    std::fs::write(
        dir.join("bare.toml"),
        "name = \"bare\"\nprograms = [\"bare-agent\"]\ncommand = [\"cat\"]\n",
    )
    .unwrap();
    std::fs::write(
        dir.join("onpath.toml"),
        format!(
            "name = \"onpath\"\nprograms = [\"{ONPATH_PROGRAM}\"]\ninterpreters = [\"sh\", \"bash\", \"dash\"]\ncommand = [\"{ONPATH_PROGRAM}\"]\n"
        ),
    )
    .unwrap();
    for (name, program) in [("absent", "tenawa-no-such-program"), ("odd", "a=b"), ("dashed", "-x")] {
        std::fs::write(
            dir.join(format!("{name}.toml")),
            format!("name = \"{name}\"\nprograms = [\"{name}-agent\"]\ncommand = [\"{program}\"]\n"),
        )
        .unwrap();
    }
    std::fs::write(
        dir.join("ghost.toml"),
        "name = \"ghost\"\nprograms = [\"ghost-agent\"]\ncommand = [\"/nonexistent/tenawa-test-agent\"]\n",
    )
    .unwrap();
    dir
}

/// Put the program of the stand-in agent `onpath` into `bin`, a folder on
/// the search path of the programs a test starts.
pub fn write_onpath_program(bin: &Path) {
    use std::os::unix::fs::PermissionsExt;
    let script = format!(
        "#!/bin/sh\nprintf '%s\\0' \"$@\" > {STANDIN_ARGS_FILE}.part\n/bin/mv {STANDIN_ARGS_FILE}.part {STANDIN_ARGS_FILE}\nprintf '\\033]7501;state=idle\\033\\\\'\nwhile read -r line; do :; done\n"
    );
    let program = bin.join(ONPATH_PROGRAM);
    std::fs::write(&program, script).unwrap();
    std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o755)).unwrap();
}

/// The built-in definitions plus the stand-ins, followed in their folder
/// as the service follows it.
pub fn stand_in_agents(config_dir: &Path) -> LiveAgentSet {
    let agents = AgentSet::follow(write_agent_definitions(config_dir));
    assert!(agents.current().rejected().is_empty(), "{:?}", agents.current().rejected());
    agents
}

/// The read tools plus the creating tools, which are told `home`.
pub fn tools_knowing(home: Option<&Path>) -> ToolSet {
    let creating: Vec<SharedTool> = match home {
        Some(home) => tenawa_tools::create::tools_with_home(home),
        None => tenawa_tools::create::tools(),
    };
    ToolSet::new(tenawa_tools::read::tools().into_iter().chain(creating)).unwrap()
}

/// A refusal as the engine words one.
pub fn refusal(kind: &str, message: &str) -> EngineError {
    EngineError::Refused(Refusal {
        code: -32000,
        kind: Some(kind.to_string()),
        message: message.to_string(),
        hint: Some(String::new()),
        raw: json!({"code": -32000, "message": message, "data": {"kind": kind, "hint": ""}}),
    })
}

/// The environment of programs a test runs itself (git): nothing of the
/// developer's, and a scratch home.
pub fn clean_env(home: &Path) -> BTreeMap<String, String> {
    BTreeMap::from([
        ("PATH".to_string(), "/usr/bin:/bin:/usr/local/bin:/opt/homebrew/bin".to_string()),
        ("HOME".to_string(), home.display().to_string()),
        ("GIT_CONFIG_GLOBAL".to_string(), "/dev/null".to_string()),
        ("GIT_CONFIG_NOSYSTEM".to_string(), "1".to_string()),
        ("LANG".to_string(), "C".to_string()),
    ])
}

/// The in-memory engine, plus `machine.exec`: the program really runs on this
/// computer, in a clean environment, and the answer has the engine's shape.
#[derive(Clone)]
pub struct ExecEngine {
    pub fake: FakeEngine,
    env: BTreeMap<String, String>,
    execs: Arc<Mutex<Vec<Value>>>,
    spoiled: Arc<Mutex<Option<(String, Spoil)>>>,
    before: Arc<Mutex<Option<(String, Meanwhile)>>>,
    gates: Arc<Mutex<Vec<Hold>>>,
}

/// Something that happens on this computer just before a program runs.
type Meanwhile = Arc<dyn Fn() + Send + Sync>;

/// How long a held call waits for its release before the test ends by
/// panicking in it.
pub const HOLD_LIMIT: Duration = Duration::from_secs(30);

/// A gate in front of one engine call: see [`ExecEngine::hold`].
#[derive(Clone)]
pub struct Hold {
    method: String,
    words: Vec<String>,
    taken: Arc<AtomicBool>,
    arrived: Arc<AtomicBool>,
    open: Arc<tokio::sync::Semaphore>,
}

impl Hold {
    /// Whether this gate takes the call, and only the first one it takes.
    fn claims(&self, method: &str, params: &Value) -> bool {
        let matches = method == self.method
            && (self.words.is_empty()
                || params["argv"].as_array().is_some_and(|argv| {
                    self.words.iter().all(|word| argv.iter().any(|part| part == word.as_str()))
                }));
        matches && !self.taken.swap(true, Ordering::SeqCst)
    }

    async fn pass(&self) {
        self.arrived.store(true, Ordering::SeqCst);
        let released = tokio::time::timeout(HOLD_LIMIT, self.open.acquire()).await;
        let permit = released.expect("the held call was never released");
        permit.expect("the gate was closed").forget();
    }

    /// Whether the call is held in front of the engine right now (or was).
    pub fn arrived(&self) -> bool {
        self.arrived.load(Ordering::SeqCst)
    }

    /// Let the held call go on.
    pub fn release(&self) {
        self.open.add_permits(1);
    }
}

/// Wait until `ready` holds, by at most about five seconds, and panic
/// naming `what` when it does not: a test that waits for something that a
/// regression stops from happening fails instead of hanging.
pub async fn eventually(what: &str, ready: impl Fn() -> bool) {
    for _ in 0..500 {
        if ready() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("it never happened: {what}");
}

/// How a program run through [`ExecEngine`] goes wrong.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Spoil {
    /// It does not run and ends with exit code 1.
    Refuse,
    /// It runs, and then says it failed (exit code 1).
    RunThenFail,
}

impl ExecEngine {
    pub fn new(fake: FakeEngine, env: BTreeMap<String, String>) -> ExecEngine {
        ExecEngine {
            fake,
            env,
            execs: Arc::new(Mutex::new(Vec::new())),
            spoiled: Arc::new(Mutex::new(None)),
            before: Arc::new(Mutex::new(None)),
            gates: Arc::new(Mutex::new(Vec::new())),
        }
    }

    /// Hold the first call of the engine function `method` (for
    /// `machine.exec`: the first one whose arguments hold every one of
    /// `words`) in front of the engine until [`Hold::release`]. The gate is
    /// awaited, not blocked on, so the other calls of a test on one thread
    /// go on meanwhile. A gate nobody releases ends the test by a bound
    /// ([`HOLD_LIMIT`]), not by hanging it.
    pub fn hold(&self, method: &str, words: &[&str]) -> Hold {
        let hold = Hold {
            method: method.to_string(),
            words: words.iter().map(|word| (*word).to_string()).collect(),
            taken: Arc::new(AtomicBool::new(false)),
            arrived: Arc::new(AtomicBool::new(false)),
            open: Arc::new(tokio::sync::Semaphore::new(0)),
        };
        self.gates.lock().unwrap().push(hold.clone());
        hold
    }

    /// How many `machine.exec` ran (or are being run) with every one of
    /// `words` among their arguments.
    pub fn execs_with(&self, words: &[&str]) -> usize {
        let has = |exec: &Value| {
            let argv = exec["argv"].as_array().unwrap();
            words.iter().all(|word| argv.iter().any(|part| part == word))
        };
        self.execs.lock().unwrap().iter().filter(|exec| has(exec)).count()
    }

    /// Just before a program with `word` among its arguments runs, or the
    /// engine function `word` is called, `action` happens (somebody else
    /// changing things in between).
    pub fn before(&self, word: &str, action: impl Fn() + Send + Sync + 'static) {
        *self.before.lock().unwrap() = Some((word.to_string(), Arc::new(action)));
    }

    /// From now on every program with `word` among its arguments goes wrong.
    pub fn spoil(&self, word: &str, how: Spoil) {
        *self.spoiled.lock().unwrap() = Some((word.to_string(), how));
    }

    /// The arguments of every `machine.exec` that ran here.
    pub fn execs(&self) -> Vec<Value> {
        self.execs.lock().unwrap().clone()
    }

    fn exec(&self, params: &Value) -> Result<Value, EngineError> {
        self.execs.lock().unwrap().push(params.clone());
        let argv: Vec<&str> =
            params["argv"].as_array().unwrap().iter().map(|part| part.as_str().unwrap()).collect();
        let mut command = Command::new(argv[0]);
        command.args(&argv[1..]).env_clear().envs(&self.env).stdin(Stdio::null());
        if let Some(extra) = params["env"].as_object() {
            command.envs(extra.iter().map(|(key, value)| (key, value.as_str().unwrap())));
        }
        if let Some(folder) = params["cwd"].as_str() {
            command.current_dir(folder);
        }
        let before = self.before.lock().unwrap().clone().filter(|(word, _)| argv.contains(&word.as_str()));
        if let Some((_, action)) = before {
            action();
        }
        let spoiled = self.spoiled.lock().unwrap().clone().filter(|(word, _)| argv.contains(&word.as_str()));
        let failed = json!({
            "code": 1, "ms": 1, "signal": null, "stdout": "", "stderr": base64(b"fatal: spoiled by the test\n"),
            "timed_out": false, "truncated": false
        });
        if let Some((_, Spoil::Refuse)) = spoiled {
            return Ok(failed);
        }
        match command.output() {
            Ok(_) if spoiled.is_some() => Ok(failed),
            Ok(output) => Ok(json!({
                "code": output.status.code(), "ms": 1, "signal": null,
                "stdout": base64(&output.stdout), "stderr": base64(&output.stderr),
                "timed_out": false, "truncated": false
            })),
            Err(error) => Err(refusal("spawn_failed", &format!("cannot start {}: {error}", argv[0]))),
        }
    }
}

impl Engine for ExecEngine {
    fn call<'a>(
        &'a self,
        method: &'a str,
        params: Value,
        timeout: Option<Duration>,
    ) -> BoxFuture<'a, Result<Value, EngineError>> {
        Box::pin(async move {
            let before = self.before.lock().unwrap().clone().filter(|(word, _)| word == method);
            if let Some((_, action)) = before {
                action();
            }
            let held = self.gates.lock().unwrap().iter().find(|gate| gate.claims(method, &params)).cloned();
            if let Some(gate) = held {
                gate.pass().await;
            }
            let answer = self.fake.call(method, params.clone(), timeout).await;
            // Whatever a test scripted for `machine.exec` (or the engine being
            // down) comes first; otherwise the program runs.
            match answer {
                Err(error) if method == "machine.exec" && error.kind() == Some("unknown_method") => {
                    self.exec(&params)
                }
                other => other,
            }
        })
    }

    fn subscribe(&self, options: SubscribeOptions) -> ChangeStream {
        self.fake.subscribe(options)
    }

    fn attach(&self, request: AttachRequest) -> BoxFuture<'_, Result<Attachment, EngineError>> {
        self.fake.attach(request)
    }
}

/// A real engine of an isolated test space, with every program it starts
/// (terminals and `machine.exec`) given the scratch environment: no test
/// program ever sees a person's home folder or shell settings.
#[derive(Clone)]
pub struct SpaceEngine {
    inner: Arc<dyn Engine>,
    env: BTreeMap<String, String>,
}

impl SpaceEngine {
    pub fn new(inner: Arc<dyn Engine>, env: BTreeMap<String, String>) -> SpaceEngine {
        SpaceEngine { inner, env }
    }
}

impl Engine for SpaceEngine {
    fn call<'a>(
        &'a self,
        method: &'a str,
        mut params: Value,
        timeout: Option<Duration>,
    ) -> BoxFuture<'a, Result<Value, EngineError>> {
        Box::pin(async move {
            if let ("terminal.run" | "machine.exec", Some(fields)) = (method, params.as_object_mut()) {
                let mut env = self.env.clone();
                if let Some(given) = fields.get("env").and_then(Value::as_object) {
                    env.extend(
                        given.iter().map(|(key, value)| (key.clone(), value.as_str().unwrap().to_string())),
                    );
                }
                fields.insert("env".to_string(), json!(env));
            }
            self.inner.call(method, params, timeout).await
        })
    }

    fn subscribe(&self, options: SubscribeOptions) -> ChangeStream {
        self.inner.subscribe(options)
    }

    fn attach(&self, request: AttachRequest) -> BoxFuture<'_, Result<Attachment, EngineError>> {
        self.inner.attach(request)
    }
}

/// The creating tools over the in-memory engine, with the stand-in agents.
pub struct Bench {
    pub fake: FakeEngine,
    pub engine: ExecEngine,
    pub store: Store,
    pub context: ToolContext,
    pub dispatcher: Dispatcher,
    /// The home folder the tools were told (it exists).
    pub home: PathBuf,
    /// An existing folder to start sessions in.
    pub work: PathBuf,
    pub scratch: Scratch,
}

impl Bench {
    /// The tools know the home folder; nothing is chosen in the settings yet.
    pub fn new() -> Bench {
        Bench::build(true)
    }

    /// The tools were not told a home folder.
    pub fn without_home() -> Bench {
        Bench::build(false)
    }

    /// [`Bench::new`] with the start mode `ask` and the default agent
    /// `standin` chosen.
    pub fn ready() -> Bench {
        let bench = Bench::new();
        bench.choose(Some(StartMode::Ask), Some("standin"));
        bench
    }

    fn build(knows_home: bool) -> Bench {
        let scratch = Scratch::new();
        // Canonical, so that paths compare equal to what git prints.
        let root = std::fs::canonicalize(&scratch.root).unwrap();
        let (home, work) = (root.join("home"), root.join("work"));
        std::fs::create_dir_all(&home).unwrap();
        std::fs::create_dir_all(&work).unwrap();
        let store = Store::open(&scratch.dirs()).unwrap();
        let agents = stand_in_agents(&scratch.dirs().config);
        let fake = FakeEngine::new();
        let engine = ExecEngine::new(fake.clone(), clean_env(&home));
        let clock = Arc::new(ManualClock::new(at(START)));
        let shared: Arc<dyn Engine> = Arc::new(engine.clone());
        let context = ToolContext::new(shared, store.clone(), agents, HOST, clock);
        let dispatcher =
            Dispatcher::new(context.clone(), tools_knowing(knows_home.then_some(home.as_path())));
        Bench { fake, engine, store, context, dispatcher, home, work, scratch }
    }

    /// Set (or clear) the start mode and the default agent in the settings.
    pub fn choose(&self, mode: Option<StartMode>, agent: Option<&str>) {
        self.store
            .update_settings(|settings| {
                settings.start_mode = mode;
                settings.default_agent = agent.map(str::to_string);
            })
            .unwrap();
    }

    pub async fn call(&self, caller: &Caller, tool: &str, input: Value) -> ToolResult {
        self.dispatcher.call(caller, tool, input).await
    }

    /// The call as the command line makes it.
    pub async fn cli(&self, tool: &str, input: Value) -> ToolResult {
        self.call(&Caller::cli(), tool, input).await
    }

    /// The arguments of every `terminal.run` the engine got.
    pub fn runs(&self) -> Vec<Value> {
        self.fake.calls_of("terminal.run")
    }

    /// The names of the engine functions called so far, in order.
    pub fn called(&self) -> Vec<String> {
        self.fake.calls().into_iter().map(|call| call.method).collect()
    }

    /// Every terminal the engine holds, finished ones included.
    pub async fn terminals(&self) -> Vec<Value> {
        let listed = self.fake.list(&ListQuery { all: true, labels: BTreeMap::new() }).await.unwrap();
        listed.into_iter().map(|terminal| terminal.into_raw()).collect()
    }

    /// The last call written to the history.
    pub fn last_line(&self) -> HistoryEntry {
        self.store.history(&HistoryQuery::newest(1)).unwrap().pop().expect("a history line")
    }

    /// The work folder as text.
    pub fn here(&self) -> String {
        self.work.display().to_string()
    }

    /// The text of a folder inside the work folder.
    pub fn folder(&self, name: &str) -> String {
        self.work.join(name).display().to_string()
    }
}

/// The error of a call that must fail, with its code checked.
pub fn refused(result: ToolResult, code: ErrorCode) -> ToolError {
    let error = result.expect_err("the call must fail");
    assert_eq!(error.code, code, "{error}");
    error
}

/// One call handed over to another computer.
#[derive(Debug, Clone, PartialEq)]
pub struct Handed {
    pub host: String,
    pub caller: String,
    pub tool: String,
    pub input: Value,
}

/// Two computers: this one and `mb`, which answers every call handed to it
/// with `"from": "mb"` and, like the tool would, the session it made: `t9`
/// for a session tool, `t8` inside `session` for `new_project`. Its answer
/// to `new_branch` carries a session id that is no engine address.
pub struct Fleet {
    this: Arc<ThisComputer>,
    handed: Mutex<Vec<Handed>>,
}

impl Fleet {
    /// A dispatcher over `bench`'s computer and `mb`.
    pub fn over(bench: &Bench) -> (Arc<Fleet>, Dispatcher) {
        let fleet =
            Arc::new(Fleet { this: bench.context.this_computer().clone(), handed: Mutex::new(Vec::new()) });
        let context = bench.context.clone().with_computers(fleet.clone());
        let dispatcher = Dispatcher::new(context, tools_knowing(Some(&bench.home)));
        (fleet, dispatcher)
    }

    pub fn handed(&self) -> Vec<Handed> {
        self.handed.lock().unwrap().clone()
    }
}

impl Computers for Fleet {
    fn this_host(&self) -> &str {
        self.this.host()
    }

    fn hosts(&self) -> Vec<String> {
        vec![HOST.to_string(), "mb".to_string()]
    }

    fn sessions<'a>(
        &'a self,
        audience: Audience,
        host: Option<&'a str>,
    ) -> BoxFuture<'a, Vec<ComputerSessions>> {
        Box::pin(async move {
            if host.is_some_and(|host| host != HOST) {
                return Vec::new();
            }
            vec![ComputerSessions { host: HOST.to_string(), sessions: self.this.sessions(audience).await }]
        })
    }

    fn hidden(&self) -> BoxFuture<'_, ToolResult<HiddenSessions>> {
        Box::pin(async move {
            let mut hidden = HiddenSessions::new();
            hidden.add_now(HOST, self.this.hidden()?);
            Ok(hidden)
        })
    }

    fn run<'a>(
        &'a self,
        host: &'a str,
        caller: &'a Caller,
        tool: &'a str,
        input: Value,
    ) -> BoxFuture<'a, ToolResult> {
        Box::pin(async move {
            self.handed.lock().unwrap().push(Handed {
                host: host.to_string(),
                caller: caller.name().to_string(),
                tool: tool.to_string(),
                input,
            });
            Ok(match tool {
                "start_session" | "open_terminal" => json!({"from": "mb", "id": "t9", "host": "mb"}),
                "new_project" => {
                    json!({"from": "mb", "folder": "/on/mb/made", "session": {"id": "t8", "host": "mb"}})
                }
                // An answer whose session id is no engine address.
                "new_branch" => json!({"from": "mb", "session": {"id": "made up; not an id", "host": "mb"}}),
                _ => json!({"from": "mb"}),
            })
        })
    }
}

/// Run git in `folder` with a clean environment and return what it printed.
pub fn git(home: &Path, folder: &Path, args: &[&str]) -> String {
    let output = Command::new("git")
        .args(args)
        .current_dir(folder)
        .env_clear()
        .envs(clean_env(home))
        .env("GIT_AUTHOR_NAME", "Test")
        .env("GIT_AUTHOR_EMAIL", "test@example.invalid")
        .env("GIT_COMMITTER_NAME", "Test")
        .env("GIT_COMMITTER_EMAIL", "test@example.invalid")
        .stdin(Stdio::null())
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "git {args:?} in {}: {}",
        folder.display(),
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8_lossy(&output.stdout).trim().to_string()
}

/// A new git repository at `folder` with one commit on `main`.
pub fn git_repository(home: &Path, folder: &Path) {
    std::fs::create_dir_all(folder).unwrap();
    git(home, folder, &["init", "--quiet", "--initial-branch=main"]);
    std::fs::write(folder.join("README"), "a repository for a test\n").unwrap();
    git(home, folder, &["add", "README"]);
    git(home, folder, &["commit", "--quiet", "-m", "first"]);
}

/// The local branches of the repository at `folder`, sorted.
pub fn branches(home: &Path, folder: &Path) -> Vec<String> {
    let listed = git(home, folder, &["for-each-ref", "--format=%(refname:short)", "refs/heads"]);
    listed.lines().map(str::to_string).collect()
}

/// The work folders (worktrees) of the repository at `folder`, the main one first.
pub fn worktrees(home: &Path, folder: &Path) -> Vec<PathBuf> {
    git(home, folder, &["worktree", "list", "--porcelain"])
        .lines()
        .filter_map(|line| line.strip_prefix("worktree "))
        .map(PathBuf::from)
        .collect()
}

/// The names of what a folder holds, sorted.
pub fn entries(folder: &Path) -> Vec<String> {
    let mut names: Vec<String> = std::fs::read_dir(folder)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    names
}

/// The arguments the stand-in agent wrote into `folder`. `None` while they
/// are not there, or not all there: every argument is followed by a NUL,
/// so a file without one has not been written.
pub fn standin_args(folder: &Path) -> Option<Vec<String>> {
    let bytes = std::fs::read(folder.join(STANDIN_ARGS_FILE)).ok()?;
    if bytes.is_empty() {
        return None;
    }
    let mut parts: Vec<String> =
        bytes.split(|byte| *byte == 0).map(|part| String::from_utf8_lossy(part).into_owned()).collect();
    // Every argument is followed by a NUL: the last piece is empty.
    (parts.pop() == Some(String::new())).then_some(parts)
}

/// A JSON object without the keys in `without`.
pub fn object_without(value: &Value, without: &[&str]) -> Value {
    let fields: Map<String, Value> = value
        .as_object()
        .unwrap()
        .iter()
        .filter(|(key, _)| !without.contains(&key.as_str()))
        .map(|(key, value)| (key.clone(), value.clone()))
        .collect();
    Value::Object(fields)
}

fn base64(bytes: &[u8]) -> String {
    const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let group = [chunk[0], *chunk.get(1).unwrap_or(&0), *chunk.get(2).unwrap_or(&0)];
        let bits = (u32::from(group[0]) << 16) | (u32::from(group[1]) << 8) | u32::from(group[2]);
        for (index, shift) in [18u32, 12, 6, 0].into_iter().enumerate() {
            if index <= chunk.len() {
                out.push(char::from(ALPHABET[((bits >> shift) & 0x3f) as usize]));
            } else {
                out.push('=');
            }
        }
    }
    out
}
