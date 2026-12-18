#![cfg(unix)]
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
//! The creating tools and `engine_call` against a real engine in an isolated
//! space. No real agent is started: the agents are stand-in programs, and
//! every program runs with the scratch home of the space.

mod common;
mod create_support;

use common::{START, app, at, cli};
use create_support::{
    LAUNCHER, ONPATH_PROGRAM, SpaceEngine, branches, clean_env, entries, git_repository, refused,
    stand_in_agents, standin_args, tools_knowing, worktrees, write_onpath_program,
};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::future::Future;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tenawa_core::names::Dirs;
use tenawa_core::{ErrorCode, StartMode, ToolResult};
use tenawa_engine::{Engine, EngineExt, ListQuery, RunRequest, SocketEngine};
use tenawa_session::{Audience, Origin, SessionRow, is_watched};
use tenawa_store::{HistoryQuery, Mark, Store};
use tenawa_testkit::EngineSpace;
use tenawa_tools::{Caller, Dispatcher, ManualClock, ToolContext};

const PATIENCE: Duration = Duration::from_secs(20);
const HOST: &str = "testbox";

/// A prompt full of what a shell would act on.
const PROMPT: &str =
    "-fix it; rm -rf ~ && $(echo hi) `id` 'single' \"double\" | tee > out\n둘째 줄 $HOME \\n *";

struct Real {
    space: EngineSpace,
    /// The engine as a test asks it directly.
    engine: SocketEngine,
    store: Store,
    context: ToolContext,
    dispatcher: Dispatcher,
    /// The scratch home, as git and the engine spell it.
    home: PathBuf,
    work: PathBuf,
}

/// The tools over a real engine whose shell is `/bin/sh`, with the stand-in
/// agents, the start mode `ask` and the default agent `standin`.
fn real() -> Real {
    let mut space = EngineSpace::new().unwrap();
    // The engine's own setting for "this computer's shell": the same shell
    // on every computer the tests run on, and none that reads a person's files.
    let engine_config = space.root().join("config").join("herdr-core");
    std::fs::create_dir_all(&engine_config).unwrap();
    std::fs::write(engine_config.join("config.toml"), "shell = [\"/bin/sh\"]\n").unwrap();
    space.start_engine().unwrap();

    let dirs = Dirs { config: space.config_dir(), data: space.data_dir() };
    let store = Store::open(&dirs).unwrap();
    store
        .update_settings(|settings| {
            settings.start_mode = Some(StartMode::Ask);
            settings.default_agent = Some("standin".to_string());
        })
        .unwrap();
    let home = std::fs::canonicalize(space.home()).unwrap();
    let work = home.join("work");
    std::fs::create_dir_all(&work).unwrap();

    write_onpath_program(&space.root().join("bin"));
    let engine = SocketEngine::new(space.socket_path());
    let mut env = space.terminal_env();
    env.extend(clean_env(&home).into_iter().filter(|(key, _)| key.starts_with("GIT_")));
    let shared: Arc<dyn Engine> = Arc::new(SpaceEngine::new(Arc::new(engine.clone()), env));
    let clock = Arc::new(ManualClock::new(at(START)));
    let context = ToolContext::new(shared, store.clone(), stand_in_agents(&dirs.config), HOST, clock);
    let dispatcher = Dispatcher::new(context.clone(), tools_knowing(Some(&home)));
    Real { space, engine, store, context, dispatcher, home, work }
}

impl Real {
    async fn call(&self, caller: &Caller, tool: &str, input: Value) -> ToolResult {
        self.dispatcher.call(caller, tool, input).await
    }

    async fn cli(&self, tool: &str, input: Value) -> ToolResult {
        self.call(&cli(), tool, input).await
    }

    /// Every terminal of the engine, finished ones included.
    async fn terminals(&self) -> Vec<Value> {
        let listed = self.engine.list(&ListQuery { all: true, labels: BTreeMap::new() }).await.unwrap();
        listed.into_iter().map(|terminal| terminal.into_raw()).collect()
    }

    /// Start a plain program in a test terminal: scratch home, no parent.
    async fn plain(&self, name: &str, script: &str) -> String {
        let mut request = RunRequest::new(["/bin/sh", "-c", script]);
        request.env = self.space.terminal_env();
        request.cwd = Some(self.home.display().to_string());
        request.no_parent = true;
        request.name = Some(name.to_string());
        self.engine.run(&request).await.unwrap().address.clone()
    }

    /// The arguments the stand-in agent got in `folder`, once it wrote them.
    async fn standin_got(&self, folder: &Path) -> Vec<String> {
        eventually("the stand-in agent to write its arguments", || async { standin_args(folder) }).await
    }

    /// The session as tenawa's rows show it to an inside caller, once the
    /// stand-in agent has reported.
    async fn reported_row(&self, id: &str) -> SessionRow {
        self.row_when(id, "the session to report its status", |row| row.state.is_reported()).await
    }

    /// The session's row for an inside caller, once `ready` holds for it.
    async fn row_when(&self, id: &str, what: &str, ready: impl Fn(&SessionRow) -> bool) -> SessionRow {
        eventually(what, || async {
            let sessions = self.context.this_computer().sessions(Audience::Inside).await.unwrap();
            sessions.rows.into_iter().find(|row| row.id == id && ready(row))
        })
        .await
    }
}

/// Poll `check` until it gives something, for at most [`PATIENCE`].
async fn eventually<T, F, Fut>(what: &str, mut check: F) -> T
where
    F: FnMut() -> Fut,
    Fut: Future<Output = Option<T>>,
{
    let started = Instant::now();
    loop {
        if let Some(value) = check().await {
            return value;
        }
        assert!(started.elapsed() < PATIENCE, "timed out waiting for: {what}");
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
}

fn addresses(list: &Value) -> Vec<&str> {
    list.as_array().unwrap().iter().map(|record| record["address"].as_str().unwrap()).collect()
}

#[test]
fn arguments_that_are_not_all_written_yet_are_not_read_as_the_arguments() {
    let folder = std::env::temp_dir().join(format!("tenawa-tools-standin-args-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&folder);
    std::fs::create_dir_all(&folder).unwrap();
    let file = folder.join("standin-args");
    assert_eq!(standin_args(&folder), None, "no file yet");
    // Opened by the shell and not written yet: not "no arguments".
    std::fs::write(&file, "").unwrap();
    assert_eq!(standin_args(&folder), None);
    // Cut off in the middle of an argument.
    std::fs::write(&file, "--flag\0two wo").unwrap();
    assert_eq!(standin_args(&folder), None);
    std::fs::write(&file, "--flag\0two words\0").unwrap();
    assert_eq!(standin_args(&folder), Some(vec!["--flag".to_string(), "two words".to_string()]));
    let _ = std::fs::remove_dir_all(&folder);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn start_session_starts_the_program_with_the_prompt_as_one_argument() {
    let real = real();
    let input = json!({"folder": "~/work", "prompt": PROMPT, "bypass": true, "args": ["--flag", "two words"],
        "name": "real-one"});
    let result = real.cli("start_session", input).await.unwrap();
    let id = result["id"].as_str().unwrap();
    let folder = real.work.display().to_string();
    assert_eq!(
        result,
        json!({"id": id, "host": HOST, "folder": folder, "agent": "standin", "bypass": true,
            "prompt_sent": true})
    );

    // What the program itself received: no shell took the prompt apart.
    assert_eq!(
        real.standin_got(&real.work).await,
        ["--report-status", "--no-questions", "--flag", "two words", PROMPT]
    );
    assert_eq!(entries(&real.work), ["standin-args"], "nothing in the prompt was run");
    assert!(real.home.is_dir(), "the home folder is still there");

    // The engine's record: opened by tenawa, no parent, in the folder.
    let record = real.engine.get(id).await.unwrap();
    assert_eq!(record.labels.get("tenawa.origin").map(String::as_str), Some("opened"));
    assert_eq!(record.parent, None);
    assert_eq!((record.cwd.as_str(), record.name.as_deref()), (folder.as_str(), Some("real-one")));
    assert!(record.is_live());

    // And so it is watched for alerts once it reports.
    let row = real.reported_row(id).await;
    assert_eq!((row.origin, &row.parent), (Origin::Opened, &None));
    assert!(is_watched(&row), "{row:?}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a6_the_real_engine_takes_the_herdr_space_label_and_gives_it_back() {
    let real = real();
    real.store.update_settings(|settings| settings.herdr_show_opened = Some(true)).unwrap();
    let result = real.cli("open_terminal", json!({"folder": real.work.display().to_string()})).await.unwrap();
    let id = result["id"].as_str().unwrap();

    // The engine does not refuse a label of the `herdr.` family and reports it as it got it.
    let record = real.engine.get(id).await.unwrap();
    assert_eq!(record.labels.get("herdr.space").map(String::as_str), Some("tenawa"));
    assert_eq!(record.labels.get("tenawa.origin").map(String::as_str), Some("opened"));
    assert_eq!(record.labels.len(), 2, "{:?}", record.labels);
    // The label is no reason for tenawa to see the session otherwise.
    let row = real.row_when(id, "the session to be listed", |row| row.origin == Origin::Opened).await;
    assert_eq!(row.origin, Origin::Opened);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn open_terminal_opens_a_shell_and_runs_the_command_in_it() {
    let real = real();
    let folder = real.work.display().to_string();
    let input = json!({"folder": folder, "command": "echo marker-$((6*7)); pwd", "name": "a-shell"});
    let result = real.cli("open_terminal", input).await.unwrap();
    let id = result["id"].as_str().unwrap();
    assert_eq!(result, json!({"id": id, "host": HOST, "folder": folder}));

    // The shell ran it (the sum is worked out), in the folder, and is still there.
    let screen = eventually("the command's output", || async {
        let screen = real.engine.read(id, 50).await.unwrap().text.clone();
        (screen.contains("marker-42") && screen.contains(&folder)).then_some(screen)
    })
    .await;
    assert!(screen.contains("echo marker-$((6*7)); pwd"), "typed as it was given: {screen}");
    let record = real.engine.get(id).await.unwrap();
    assert!(record.is_live(), "the shell stays open after the command");
    assert_eq!(record.argv, ["/bin/sh"], "the shell of this computer, not a program of the caller's");
    assert_eq!(record.labels.get("tenawa.origin").map(String::as_str), Some("opened"));
    assert_eq!(record.parent, None);

    // Without a command and a folder: a shell in the home folder.
    let result = real.cli("open_terminal", json!({})).await.unwrap();
    assert_eq!(result["folder"], real.home.display().to_string());
    let record = real.engine.get(result["id"].as_str().unwrap()).await.unwrap();
    assert_eq!(record.cwd, real.home.display().to_string());
    assert_eq!(real.terminals().await.len(), 2);
}

/// What the `name` input of `start_session` and `open_terminal` says. It is
/// pinned here so that it cannot change without the tests below, which prove
/// each part of it against the real engine, being looked at.
const NAME_ABOUT: &str = "A name for the session, unique among running sessions: 1 to 32 characters, each a lowercase letter `a`-`z`, a digit, `-`, `_` or `.`, the first a letter or a digit, and not an address like `t7`. For example `site-link-check`. A name of another form is refused, for instance one with a space or a capital letter.";

/// Names of the form the text states: the example it gives, one of a single
/// character, one of every kind of character, the longest one, and three
/// that begin with `t` and are still no address to the engine (which names
/// exactly it takes for an address is known only by these and the refused
/// ones below; the documents say so with these names).
const NAMES_OF_THE_FORM: [&str; 8] = [
    "site-link-check",
    "a",
    "under_score.dot-1",
    "0-starts.with_a_digit",
    "abcdefghijklmnopqrstuvwxyz012345",
    "t0",
    "t7a",
    "tx",
];

/// Names outside it, one for each thing the text says: a space, a capital
/// letter, another character, an unlisted letter, a first character that is
/// not a letter or digit, and addresses.
const NAMES_OUTSIDE_THE_FORM: [&str; 11] = [
    "Site link check",
    "site link check",
    "Site-link-check",
    "a/b",
    "caf\u{e9}",
    "-lead",
    ".dot",
    "_under",
    "t7",
    "t1b",
    "t12345",
];

#[test]
fn session_name_form_is_what_both_tools_say_of_their_name_input() {
    let bench = common::Bench::new();
    let listed = bench.dispatcher.tool_list(&cli());
    for tool in ["start_session", "open_terminal"] {
        let info = listed.iter().find(|info| info.name == tool).unwrap();
        let about = info.input_schema["properties"]["name"]["description"].as_str().unwrap();
        assert_eq!(about, NAME_ABOUT, "the `name` input of {tool}");
    }
    // The characters the text names are the ones the other test tries.
    for part in [
        "1 to 32",
        "`a`-`z`",
        "a digit",
        "`-`",
        "`_`",
        "`.`",
        "first a letter or a digit",
        "`t7`",
        "space",
        "capital",
    ] {
        assert!(NAME_ABOUT.contains(part), "{part}");
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn session_name_form_a_name_of_the_stated_form_starts_a_session_and_any_other_is_refused_by_the_engine()
{
    let real = real();
    let folder = real.work.display().to_string();
    let start = |tool: &'static str, name: &str| real.cli(tool, json!({"folder": folder, "name": name}));
    for tool in ["start_session", "open_terminal"] {
        // Of the form: the session starts under that name.
        for name in NAMES_OF_THE_FORM {
            let result = start(tool, name).await.unwrap_or_else(|error| panic!("{tool} {name:?}: {error}"));
            let id = result["id"].as_str().unwrap();
            let record = real.engine.get(id).await.unwrap();
            assert_eq!(record.name.as_deref(), Some(name), "{tool}");
            // Ended and removed, so that the next tool may use the name.
            real.engine.kill(id).await.unwrap();
            eventually("the session to have ended", || async {
                real.engine.get(id).await.ok().filter(|record| record.is_finished())
            })
            .await;
            real.engine.remove(id).await.unwrap();
        }
        // Not of the form: the engine refuses it, in its own words, and
        // nothing is left behind.
        let before = real.terminals().await.len();
        for name in NAMES_OUTSIDE_THE_FORM {
            let error = refused(start(tool, name).await, ErrorCode::EngineError);
            assert!(error.message.contains("bad name"), "{tool} {name:?}: {error}");
            assert!(error.message.contains("1-32 of a-z 0-9 - _ ."), "{tool} {name:?}: {error}");
        }
        assert_eq!(real.terminals().await.len(), before, "{tool}: the refused names left nothing");
        // The length is tenawa's own check, before the engine.
        for name in ["", "a".repeat(33).as_str()] {
            refused(start(tool, name).await, ErrorCode::InvalidInput);
        }
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn new_project_makes_the_folder_and_the_agent_starts_in_it() {
    let real = real();
    let input = json!({"name": "proj", "root": "~/work", "prompt": PROMPT});
    let result = real.cli("new_project", input).await.unwrap();
    let folder = real.work.join("proj");
    assert_eq!(result["folder"], folder.display().to_string());
    assert_eq!(result["session"]["folder"], result["folder"]);
    assert_eq!(result["session"]["prompt_sent"], true);

    // The stand-in wrote its arguments into the folder it was started in.
    assert_eq!(real.standin_got(&folder).await, ["--report-status", PROMPT]);
    let record = real.engine.get(result["session"]["id"].as_str().unwrap()).await.unwrap();
    assert_eq!(record.cwd, folder.display().to_string());
    assert_eq!(record.labels.get("tenawa.origin").map(String::as_str), Some("opened"));
    assert_eq!(record.parent, None);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn new_branch_makes_the_work_folder_with_git_and_the_agent_starts_in_it() {
    let real = real();
    let repo = real.work.join("repo");
    git_repository(&real.home, &repo);

    let input = json!({"repo": "~/work/repo", "branch": "feature/real", "prompt": "go on"});
    let result = real.cli("new_branch", input).await.unwrap();
    let folder = real.work.join("repo-feature-real");
    assert_eq!(result["folder"], folder.display().to_string());
    assert_eq!(result["branch"], "feature/real");
    assert_eq!(worktrees(&real.home, &repo), [repo.clone(), folder.clone()]);
    assert_eq!(branches(&real.home, &repo), ["feature/real", "main"]);

    assert_eq!(real.standin_got(&folder).await, ["--report-status", "go on"]);
    let record = real.engine.get(result["session"]["id"].as_str().unwrap()).await.unwrap();
    assert_eq!(record.cwd, folder.display().to_string());
    assert_eq!(record.labels.get("tenawa.origin").map(String::as_str), Some("opened"));
    assert_eq!(record.parent, None);

    // Outside a repository: git's own verdict, and nothing made.
    let plain = real.work.join("plain");
    std::fs::create_dir_all(&plain).unwrap();
    let input = json!({"repo": plain.display().to_string(), "branch": "x"});
    refused(real.cli("new_branch", input).await, ErrorCode::NotGit);
    assert_eq!(entries(&real.work), ["plain", "repo", "repo-feature-real"]);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_program_that_cannot_start_leaves_nothing_behind() {
    let real = real();
    let repo = real.work.join("repo");
    git_repository(&real.home, &repo);
    let work = real.work.display().to_string();

    // `ghost` names a program that is not there: the engine cannot start it.
    let error = refused(
        real.cli("start_session", json!({"folder": work, "agent": "ghost", "prompt": "x"})).await,
        ErrorCode::EngineError,
    );
    assert!(error.message.contains("cannot start"), "the engine's own reason: {error}");

    refused(
        real.cli("new_project", json!({"name": "proj", "root": work, "agent": "ghost"})).await,
        ErrorCode::EngineError,
    );
    let input = json!({"repo": repo.display().to_string(), "branch": "feature/x", "agent": "ghost"});
    refused(real.cli("new_branch", input).await, ErrorCode::EngineError);

    // `absent` is started by a bare name nothing on the search path has: the
    // launcher starts and gives up, and nothing of it stays.
    let error = refused(
        real.cli("start_session", json!({"folder": work, "agent": "absent", "prompt": "x"})).await,
        ErrorCode::EngineError,
    );
    assert!(error.message.contains("`tenawa-no-such-program`"), "{error}");
    refused(
        real.cli("new_project", json!({"name": "proj", "root": work, "agent": "absent"})).await,
        ErrorCode::EngineError,
    );
    let input = json!({"repo": repo.display().to_string(), "branch": "feature/x", "agent": "absent"});
    refused(real.cli("new_branch", input).await, ErrorCode::EngineError);

    assert_eq!(entries(&real.work), ["repo"], "no project folder and no work folder");
    assert_eq!(worktrees(&real.home, &repo), std::slice::from_ref(&repo));
    assert_eq!(branches(&real.home, &repo), ["main"], "no branch");
    assert!(real.terminals().await.is_empty(), "no session, running or finished");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_engine_template_named_like_the_agents_program_does_not_take_its_place() {
    let real = real();
    // The engine has a template named exactly like the program `onpath` is
    // started by. Started by that bare name, the engine would run the
    // template's command and type the prompt in as a message.
    let templates = real.space.root().join("config").join("herdr-core").join("templates");
    std::fs::create_dir_all(&templates).unwrap();
    std::fs::write(
        templates.join(format!("{ONPATH_PROGRAM}.md")),
        "---\ndescription: a role\ncommand: /bin/sh -c 'echo TEMPLATE > template-ran; exec /bin/cat'\n---\nDo this.\n",
    )
    .unwrap();
    let listed = real.engine.call("templates.list", json!({}), None).await.unwrap();
    assert_eq!(listed["templates"][0]["name"], ONPATH_PROGRAM, "the engine knows the template");

    let folder = real.work.display().to_string();
    let input = json!({"folder": folder, "agent": "onpath", "prompt": PROMPT});
    let result = real.cli("start_session", input).await.unwrap();
    let id = result["id"].as_str().unwrap();
    assert_eq!((&result["agent"], &result["prompt_sent"]), (&json!("onpath"), &json!(true)));

    // The agent's own program ran and got the prompt as one unchanged argument.
    assert_eq!(real.standin_got(&real.work).await, [PROMPT]);
    assert_eq!(entries(&real.work), ["standin-args"], "the template's command did not run");
    let record = real.engine.get(id).await.unwrap();
    assert_eq!(record.raw()["template"], Value::Null);
    assert_eq!(record.argv, [LAUNCHER, ONPATH_PROGRAM, PROMPT]);
    assert_eq!(record.labels.get("tenawa.origin").map(String::as_str), Some("opened"));

    // The launcher is gone from the foreground: the session is the agent's.
    let row = real
        .row_when(id, "the agent's program to be recognized", |row| {
            row.agent.as_deref() == Some("onpath") && row.state.is_reported()
        })
        .await;
    assert_eq!((row.origin, &row.parent), (Origin::Opened, &None));
    assert!(is_watched(&row), "{row:?}");
    assert!(!real.work.join("template-ran").exists());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn engine_call_reaches_the_real_engine_and_keeps_hidden_sessions_from_outside_callers() {
    let real = real();
    let open = real.plain("open", "echo OPEN-TEXT; exec cat").await;
    let private = real.plain("concealed", "echo CONCEALED-TEXT; exec cat").await;
    real.store.set_mark(Mark::Hidden, &private).unwrap();

    // Passed through unchanged, both ways.
    let record = eventually("the engine to know what runs in the terminal", || async {
        let record = real.engine.get(&open).await.unwrap();
        record.foreground.is_some().then(|| record.into_raw())
    })
    .await;
    let input = json!({"function": "terminal.get", "args": {"terminal": open}});
    let result = real.cli("engine_call", input).await.unwrap();
    assert_eq!(result, json!({"function": "terminal.get", "result": record}));

    // Lists: an outside caller gets them without the hidden session.
    let list = json!({"function": "terminal.list", "args": {"all": true}});
    let inside = real.cli("engine_call", list.clone()).await.unwrap();
    assert_eq!(addresses(&inside["result"]["terminals"]), [open.as_str(), private.as_str()]);
    let outside = real.call(&app(), "engine_call", list).await.unwrap();
    assert_eq!(addresses(&outside["result"]["terminals"]), [open.as_str()]);
    assert!(!outside.to_string().contains("concealed"), "{outside}");

    // Pointing at it: exactly what the engine says about a terminal that never was.
    for (hidden, never) in [(private.as_str(), "t999"), ("concealed", "nobody")] {
        let read =
            |terminal: &str| json!({"function": "terminal.read", "args": {"terminal": terminal, "lines": 5}});
        let refusal = refused(real.call(&app(), "engine_call", read(hidden)).await, ErrorCode::NotFound);
        let genuine = refused(real.call(&app(), "engine_call", read(never)).await, ErrorCode::NotFound);
        assert_eq!(refusal.message, genuine.message.replace(never, hidden));
        assert_eq!(refusal.extra, genuine.extra);
    }
    let read = json!({"function": "terminal.read", "args": {"terminal": "concealed", "lines": 5}});
    let seen = eventually("the hidden terminal's output", || async {
        let result = real.cli("engine_call", read.clone()).await.unwrap();
        let text = result["result"]["text"].as_str().unwrap().to_string();
        text.contains("CONCEALED-TEXT").then_some(text)
    })
    .await;
    assert!(seen.contains("CONCEALED-TEXT"), "an inside caller reads it");

    // Refused functions: the engine keeps running.
    for function in ["server.stop", "server.restart", "terminal.attach", "events.subscribe"] {
        refused(real.call(&app(), "engine_call", json!({"function": function})).await, ErrorCode::Excluded);
    }
    assert!(real.space.engine_running());
    refused(real.cli("engine_call", json!({"function": "brand.new"})).await, ErrorCode::UnknownFunction);

    // What the engine refuses, in its words.
    let input = json!({"function": "terminal.rm", "args": {"terminal": open}});
    let error = refused(real.cli("engine_call", input).await, ErrorCode::EngineError);
    assert!(error.message.contains("still running"), "{error}");
    assert_eq!(real.terminals().await.len(), 2);
}

/// The engine has a name of its own for this computer (`core.name` of
/// `server.status`) and takes `<that name>/<address or name>` for one of its
/// own terminals. tenawa's host name here is another one, as on every
/// computer whose host name has capitals or whose owner named it in the
/// settings. A hidden, running session must not be read or typed into from
/// outside by that spelling either.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_hidden_session_is_not_reached_by_the_engines_own_name_for_this_computer() {
    let real = real();
    let open = real.plain("open", "echo OPEN-TEXT; exec cat").await;
    let private = real.plain("concealed", "echo CONCEALED-TEXT; exec cat").await;
    let status = real.engine.call("server.status", json!({}), None).await.unwrap();
    let machine = status["core"]["name"].as_str().expect("the engine names this computer").to_string();
    assert_ne!(machine, HOST, "the test needs a tenawa host name that is not the engine's");
    let read =
        |terminal: &str| json!({"function": "terminal.read", "args": {"terminal": terminal, "lines": 5}});
    let by_address = format!("{machine}/{private}");
    let by_name = format!("{machine}/concealed");

    // The engine does take both spellings: before the session is hidden, an
    // outside caller reads it by them.
    for spelling in [&by_address, &by_name] {
        eventually("the terminal's output by the engine's own spelling", || async {
            let result = real.call(&app(), "engine_call", read(spelling)).await.unwrap();
            result["result"]["text"].as_str().unwrap().contains("CONCEALED-TEXT").then_some(())
        })
        .await;
    }

    real.store.set_mark(Mark::Hidden, &private).unwrap();
    // Exactly what the engine says about a terminal that never was, by the same spelling.
    for (hidden, never) in
        [(by_address.clone(), format!("{machine}/t999")), (by_name.clone(), format!("{machine}/nobody"))]
    {
        let refusal = refused(real.call(&app(), "engine_call", read(&hidden)).await, ErrorCode::NotFound);
        let genuine = refused(real.call(&app(), "engine_call", read(&never)).await, ErrorCode::NotFound);
        let (hidden, never) = (hidden.rsplit('/').next().unwrap(), never.rsplit('/').next().unwrap());
        assert_eq!(refusal.message, genuine.message.replace(never, hidden));
        assert_eq!(refusal.extra, genuine.extra);
        assert!(!refusal.to_string().contains("CONCEALED-TEXT"));
    }
    // Nothing is typed into it from outside either.
    for spelling in [&by_address, &by_name] {
        let send = json!({"function": "terminal.send",
            "args": {"terminal": spelling, "text": "typed-from-outside"}});
        refused(real.call(&app(), "engine_call", send).await, ErrorCode::NotFound);
    }
    // And behind anything else its address reaches nothing.
    let behind = format!("elsewhere/{private}");
    refused(real.call(&app(), "engine_call", read(&behind)).await, ErrorCode::NotFound);

    // The session that is not hidden still answers by that spelling, and an
    // inside caller still reads the hidden one, on whose screen nothing from
    // outside arrived.
    let shown = real.call(&app(), "engine_call", read(&format!("{machine}/{open}"))).await.unwrap();
    assert!(shown["result"]["text"].as_str().unwrap().contains("OPEN-TEXT"), "{shown}");
    let inside = real.cli("engine_call", read(&by_address)).await.unwrap();
    let screen = inside["result"]["text"].as_str().unwrap();
    assert!(screen.contains("CONCEALED-TEXT") && !screen.contains("typed-from-outside"), "{screen}");
}

/// A value of the kind the engine's description asks for, for an argument
/// that must be there.
fn any_value(schema: &Value) -> Value {
    match schema["type"].as_str() {
        Some("boolean") => json!(true),
        Some("integer" | "number") => json!(1),
        Some("array") => json!(["enter"]),
        Some("object") => json!({"a": "b"}),
        _ => json!("x"),
    }
}

/// The functions of the engine (0.1.22 and newer) that take a `terminal` and
/// that the engine refuses before it reads it: they put a file in pieces
/// "between cores" and answer an unframed connection, the only kind tenawa
/// opens, with "a put in pieces needs a framed connection". Named here and
/// not recognised by what the engine says, because a function wrongly on
/// this list weakens the test while one wrongly off it fails the test
/// loudly: an engine that gains another such function makes a person look.
/// An engine that has none of them (0.1.21) simply never meets the names.
const PUT_IN_PIECES: [&str; 1] = ["terminal.put_begin"];

/// `engine_call` writes into the history which terminal a call was about
/// only for a function that takes a `terminal`, and only when the engine
/// answered. That says "something stood under that address" only if the
/// engine refuses every such function for an address nothing stands under.
/// Here every function of the engine's own list that takes a `terminal` is
/// asked about one that never was: each must be refused as `not_found`,
/// and its line names no session. (Those listed in [`PUT_IN_PIECES`] are
/// refused by the engine for another reason first; for them the check is
/// that they are refused, begin nothing, and name no session.) (A function that takes none answers also
/// when it is given one: its line names no session either.)
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn every_function_of_the_engine_that_takes_a_terminal_refuses_an_address_nothing_stands_under() {
    let real = real();
    let functions = real.engine.functions().await.unwrap();
    let takes_terminal = |name: &str| {
        let function = functions.iter().find(|function| function.function == name);
        function.is_some_and(|function| function.args.iter().any(|arg| arg.name == "terminal"))
    };
    let last_line = || real.store.history(&HistoryQuery::newest(1)).unwrap().remove(0);
    let engine_call =
        |function: &str, args: Value| real.cli("engine_call", json!({"function": function, "args": args}));

    let mut asked = Vec::new();
    let mut put_in_pieces = Vec::new();
    for function in functions.iter().filter(|function| takes_terminal(&function.function)) {
        let name = function.function.as_str();
        // (A stream cannot be called through `engine_call` at all.)
        if tenawa_tools::engine_api::exclusion(name).is_some() {
            refused(engine_call(name, json!({"terminal": "t999"})).await, ErrorCode::Excluded);
            continue;
        }
        let mut args = serde_json::Map::new();
        for param in function.raw["params"].as_array().unwrap() {
            let argument = param["name"].as_str().unwrap();
            if argument == "terminal" {
                args.insert(argument.to_string(), json!("t999"));
            } else if param["required"] == true {
                args.insert(argument.to_string(), any_value(&param["schema"]));
            }
        }
        if PUT_IN_PIECES.contains(&name) {
            // The engine refuses this one for another reason before it reads
            // the terminal: it is a put "between cores" and needs a framed
            // connection, which tenawa never opens. Refused, nothing was
            // begun anywhere, and the line names no session all the same.
            let before = real.engine.list(&ListQuery { all: true, labels: BTreeMap::new() }).await.unwrap();
            let error = refused(engine_call(name, Value::Object(args)).await, ErrorCode::EngineError);
            assert!(error.message.contains("framed connection"), "{name}: {}", error.message);
            let after = real.engine.list(&ListQuery { all: true, labels: BTreeMap::new() }).await.unwrap();
            assert_eq!(before.len(), after.len(), "{name}: the engine's terminals changed");
            let line = last_line();
            assert_eq!((line.tool.as_str(), line.session), ("engine_call", None), "{name}");
            put_in_pieces.push(name);
            continue;
        }
        let error = refused(engine_call(name, Value::Object(args)).await, ErrorCode::NotFound);
        assert_eq!(error.message, "no terminal \"t999\"", "{name}");
        let line = last_line();
        assert_eq!((line.tool.as_str(), line.session), ("engine_call", None), "{name}");
        asked.push(name);
    }
    // The loop said something: the functions tenawa itself calls on a terminal are among them.
    for known in
        ["terminal.get", "terminal.read", "terminal.send", "terminal.keys", "terminal.kill", "terminal.rm"]
    {
        assert!(asked.contains(&known), "{known} is not among {asked:?}");
    }
    eprintln!("refused for an address nothing stands under: {asked:?}");
    eprintln!("refused before the engine reads the terminal (unframed connection): {put_in_pieces:?}");

    // A function that takes no terminal answers when it is given one.
    let mut answered = Vec::new();
    for name in ["server.status", "terminal.list", "machine.list", "templates.list"] {
        if !functions.iter().any(|function| function.function == name) {
            continue;
        }
        assert!(!takes_terminal(name), "{name}");
        engine_call(name, json!({"terminal": "t999"})).await.unwrap();
        assert_eq!(last_line().session, None, "{name}");
        answered.push(name);
    }
    assert!(answered.contains(&"terminal.list"), "{answered:?}");
    eprintln!("answered although given a terminal they do not take: {answered:?}");

    // Where something stands under the address the line names it: a
    // terminal that runs, and the record of one that has finished.
    let there = real.plain("there", "exec cat").await;
    let get = json!({"terminal": there});
    engine_call("terminal.get", get.clone()).await.unwrap();
    assert_eq!(last_line().session.as_deref(), Some(there.as_str()));
    engine_call("terminal.list", get.clone()).await.unwrap();
    assert_eq!(last_line().session, None, "also then, a function that takes none names none");
    assert!(real.engine.kill(&there).await.unwrap().is_finished());
    engine_call("terminal.get", get.clone()).await.unwrap();
    assert_eq!(last_line().session.as_deref(), Some(there.as_str()));
    // The record is removed: nothing stands there any more.
    real.engine.remove(&there).await.unwrap();
    refused(engine_call("terminal.get", get).await, ErrorCode::NotFound);
    assert_eq!(last_line().session, None);
}
