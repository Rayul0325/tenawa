#![cfg(unix)]
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
//! Real coding agents using tenawa, as an opt-in check. Nothing here runs in
//! `just check` or in a plain `cargo test` in a way that costs money.
//!
//! Two kinds of test live in this file:
//!
//! - **The harness tests** (not ignored) run everywhere. They use no real
//!   agent: stand-in sessions in an isolated engine space, a test that plays
//!   the agent through the stdio MCP client, a stand-in "directing agent"
//!   that has a `terminal` alert target, and programs that are no Codex that
//!   are started exactly as the real one is (the environment and arguments
//!   they get are written down and checked). They keep the harness and its
//!   assertions working, so that a paid run is not spent on debugging it.
//! - **The real runs** (`#[ignore]`, refused unless the variable
//!   `TENAWA_REAL_AGENTS` names the agent, for example
//!   `TENAWA_REAL_AGENTS=codex`) start the real Codex CLI. A real agent costs
//!   money and uses the owner's login, so the owner starts these by hand:
//!
//!   ```text
//!   TENAWA_REAL_AGENTS=codex cargo test -p tenawa --test real_agents a_real_codex_lists -- --ignored --nocapture
//!   ```
//!
//! # What a real run reads and leaves on the owner's side
//!
//! No real run is confined completely, and nothing here says so. Both kinds
//! log in with the owner's login, which Codex reads from the owner's Codex
//! home (`CODEX_HOME`, normally `~/.codex`), and Codex keeps files of its
//! own in that folder on every start. This Codex version (codex-cli 0.171.0)
//! has no switch that keeps the global instructions file of that folder
//! (`AGENTS.md`) out of what the model is given: both kinds of run load it.
//!
//! - **`codex exec`** (the first real run; the single gate) is started with
//!   `--ephemeral` (no session record), `--ignore-user-config` (the folder's
//!   `config.toml` is not loaded: no `notify`, no MCP server, no hook of the
//!   owner's) and `--ignore-rules`.
//! - **The interactive Codex** (the second real run) has none of those three
//!   options: it reads `config.toml` and leaves a session record. So it needs
//!   a second, separate opt-in,
//!   `TENAWA_REAL_AGENTS_INTERACTIVE_CODEX_READS_AND_WRITES_OWNER_CODEX_HOME`.
//!   Without it the run is refused with a fixed text ([`plain_refusal`]:
//!   what is closed, which kinds of setting may still apply, what the run
//!   reads and leaves) and nothing in that folder is opened. With the value
//!   `show` the test reads the names of the keys of that `config.toml`, says
//!   which settings still apply to the run by key name, as the file is that
//!   day ([`owner_home_notice`]), and still starts nothing. Only `yes` runs,
//!   with the same notice shown first. Nothing that builds or starts it can
//!   be called without `yes` (it takes an [`OwnerHomeAccess`]). Every MCP
//!   server that `config.toml` defines and enables (one named `tenawa` like
//!   any other: the run's own server has a name of the run's own,
//!   [`own_server`], and is given the space's engine socket outright,
//!   [`server_env`]), and every feature it
//!   switches on that is off in a Codex with no configuration, is switched
//!   off for the run by name; a feature that is on in any Codex stays on.
//!   Codex is asked for both lists ([`Codex::interactive_overrides`]):
//!   neither is written here by hand. Every other setting of that file applies to the run as the owner
//!   has it; the run has no override for those, and names them.
//!
//! What both kinds do to keep the rest of the owner's side out: the process
//! gets a clean environment ([`Codex::environment`]: the space's `HOME`, a
//! `PATH` of the space's folder of programs and the operating system's own
//! folders, no folder a person installs programs into), the owner's `notify`
//! program is replaced by one that does nothing, and the `-c` keys of
//! [`Codex::confinement`] switch off skill lists, plugins, apps, hooks,
//! memories, sub-agent tools, shell snapshots, history, and move Codex's log
//! and state databases into the space. The interactive Codex is also given
//! `mcp_servers.<name>.enabled=false` for every MCP server that
//! `config.toml` defines and enables, one named `tenawa` included.
//!
//! How far that is confirmed, from the CLI's own text and without a model
//! call (homes pointed at empty or synthetic folders; see
//! `docs/tracking/status.md`):
//!
//! - Every `-c` key is one this version knows: `codex debug prompt-input
//!   -c <key>=<a value of the wrong type>` fails and names the key (an unknown
//!   key is silently accepted). Every feature name is one `codex features
//!   list` prints. The real runs refuse another version than
//!   [`CONFIRMED_CODEX`]: the keys would have to be confirmed again.
//! - Seen to work on a synthetic home with `codex debug prompt-input` and
//!   `codex mcp list`: `HOME` and `CODEX_HOME` decide where Codex looks;
//!   `skills.include_instructions=false` keeps the skills of both
//!   `$CODEX_HOME/skills` and `~/.agents/skills` out of what the model is
//!   given; the sub-agent tools go; `mcp_servers.<name>.enabled=false`
//!   switches a server of `config.toml` off (the table cannot be replaced as
//!   a whole, so the names have to be read: `codex mcp list` is run on the
//!   owner's Codex home for that, and only names are kept. That is a limit:
//!   the servers the run switches off and its check for a server under the
//!   run's own name both come from what that listing names, so a server it
//!   leaves out, for instance one defined in a profile or in a file of a
//!   project, if Codex has such (not looked at), would stay on during the
//!   run; the listing was seen only on a synthetic home, for plain and
//!   disabled servers); `codex features
//!   list` shows a feature that `config.toml` switches on as on, and as off
//!   when it is given `-c features.<name>=false`.
//! - NOT observed, by anyone, in any run: that the replaced `notify` keeps
//!   the owner's program from running, that hooks, plugins, apps and memories
//!   stay out, that no shell snapshot and no history line is written, and
//!   that the log and state databases go to the space. And the repaired
//!   interactive path has not been run with a real Codex at all.
//!
//! Settings of a real run (all optional), besides the gates:
//!
//! - `TENAWA_REAL_AGENTS_CODEX_PROGRAM`: the native Codex program. Left out:
//!   `codex` on the `PATH` of the test process; when that is the npm script,
//!   the native program next to it (the script needs `node`, which a run's
//!   `PATH` does not carry).
//! - `TENAWA_REAL_AGENTS_CODEX_MODEL`: the model (`-m`). Left out: Codex's
//!   own default (for the interactive Codex: what `config.toml` says).
//! - `TENAWA_REAL_AGENTS_CODEX_EFFORT`: reasoning effort. Default `low`. It
//!   is always given on the command line.
//! - `TENAWA_REAL_AGENTS_CODEX_HOME`: the Codex home that holds the login
//!   (the `CODEX_HOME` every Codex process of a run is given explicitly).
//!   Left out: `~/.codex`. Codex reads it itself. The one thing this file
//!   opens in that folder is `config.toml`, and only when the second
//!   variable is `show` or `yes`: for the names of its keys (and whether a
//!   feature is switched on), to say which of its settings still apply to
//!   the interactive run. No value is kept or shown, nothing is copied,
//!   nothing is written.
//! - `TENAWA_REAL_AGENTS_TIMEOUT_S`: how long one Codex run may take
//!   (default 300). A `codex exec` that outlives it is stopped with its
//!   process group.
//!
//! What a real run never does: `codex mcp add` or any other edit of a
//! person's Codex configuration (tenawa's MCP server is attached to the run
//! with `-c` overrides only), and printing a credential (what is shown of a
//! run's output goes through [`mask`]).

mod common;

use common::{Mcp, PATIENCE, Service, cli_json, engine, eventually};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};
use tenawa_engine::{EngineExt, RunRequest};
use tenawa_testkit::EngineSpace;
use tenawa_testkit::agent::Report;

// ---------------------------------------------------------------------------
// The gate

/// The variable that names the real agents a run may start.
const GATE: &str = "TENAWA_REAL_AGENTS";

/// Whether the gate's value names `agent`. The value is a comma-separated
/// list of agent names; nothing else opens it (no `all`, no `1`).
fn gate_names(value: Option<&str>, agent: &str) -> bool {
    value.is_some_and(|list| list.split(',').any(|name| name.trim() == agent))
}

/// Refuse (by failing the test) unless `value` (the variable's value) names
/// `agent`.
fn require_real_run_with(value: Option<&str>, agent: &str) {
    assert!(
        gate_names(value, agent),
        "refusing to start a real {agent}: it costs money, it logs in with the owner's login (read from \
         the owner's own home of that agent, where the agent also keeps files of its own), and the model \
         is given the global instructions file of that home. The owner starts it by hand: set \
         {GATE}={agent} (and run with --ignored) to do it."
    );
}

/// Refuse (by failing the test) before anything is started, unless the
/// variable names `agent`.
fn require_real_run(agent: &str) {
    require_real_run_with(std::env::var(GATE).ok().as_deref(), agent);
}

// ---------------------------------------------------------------------------
// The stand-in sessions

const WAITING: &str = "db-migration";
const WORKING: &str = "indexer";
const FINISHED: &str = "release-notes";
const QUESTION: &str = "Which database should the app use?";
const OPTIONS: [&str; 2] = ["postgres", "sqlite"];

/// The program of every stand-in session: a shell script named
/// `standin-agent`, which tenawa knows as an agent (a definition file in the
/// test space), so that the sessions show in `overview` the way agent
/// sessions do. What it does depends on its first argument:
///
/// - `ask`: report `blocked` (a question) with the question on the screen,
///   wait for a line to be typed, then report `working`, show the line it
///   got, report `done`.
/// - `work`, `finish`: report `working`, or `done`, and stay.
/// - `direct`: show the home folder it was given (`HOME-IS: <folder>`), report
///   `idle`; for every line typed into it report `working`, show
///   `RECEIVED: <line>`, report `done`.
///
/// The report bodies come from the test (as arguments), so that they are
/// the ones the engine's own rules were written for.
const STANDIN: &str = r#"#!/bin/sh
report() { printf '\033]7501;%s\033\\' "$1"; }
mode=$1; shift
case "$mode" in
  ask)
    report "$1"
    printf 'QUESTION: %s\n  1) %s\n  2) %s\n' "$4" "$5" "$6"
    IFS= read -r answer
    report "$2"
    printf 'GOT-ANSWER: %s\n' "$answer"
    report "$3" ;;
  work | finish) report "$1" ;;
  direct)
    printf 'HOME-IS: %s\n' "$HOME"
    report "$1"
    while IFS= read -r line; do
      report "$2"
      printf 'RECEIVED: %s\n' "$line"
      report "$3"
    done ;;
esac
# Stay (as this script: an `exec` would turn the session into `cat`).
while IFS= read -r _; do :; done
"#;

/// The definition that makes tenawa know the stand-in as an agent. Its
/// `command` is what `start_session` runs: the stand-in with the variables a
/// program in a test terminal gets and no other (`start_session` gives a
/// terminal the environment of the engine, which is the developer's own).
fn standin_definition(space: &EngineSpace, program: &Path) -> String {
    let command: Vec<String> =
        clean_start(&space.terminal_env(), program).iter().map(|word| toml_text(word)).collect();
    format!(
        "name = \"standin\"\nprograms = [\"standin-agent\"]\ninterpreters = [\"sh\"]\ncommand = [{}]\n",
        command.join(", ")
    )
}

/// Write a program file (mode 0755) the way the test kit writes its own: a
/// child of its own writes it, so that this process never holds it open for
/// writing (a file held open for writing cannot be run on Linux).
fn write_executable(path: &Path, text: &str) {
    let mut writer = Command::new("/bin/sh")
        .args(["-c", "cat > \"$1\" && chmod 755 \"$1\"", "sh"])
        .arg(path)
        .env_clear()
        .env("PATH", "/usr/bin:/bin")
        .stdin(Stdio::piped())
        .spawn()
        .unwrap();
    std::io::Write::write_all(&mut writer.stdin.take().unwrap(), text.as_bytes()).unwrap();
    assert!(writer.wait().unwrap().success(), "{} could not be written", path.display());
}

/// Put the stand-in program and its agent definition into the space (the
/// definition in tenawa's own config folder of the space; the program in the
/// space's folder of programs). Returns the program's path.
fn install_standin(space: &EngineSpace) -> PathBuf {
    let program = space.root().join("bin").join("standin-agent");
    write_executable(&program, STANDIN);
    let agents = space.config_dir().join("agents");
    fs::create_dir_all(&agents).unwrap();
    fs::write(agents.join("standin.toml"), standin_definition(space, &program)).unwrap();
    program
}

/// The program and arguments of a stand-in session that asks a question.
fn asking_argv(program: &Path) -> Vec<String> {
    vec![
        program.display().to_string(),
        "ask".into(),
        Report::blocked("question").msg(QUESTION).body(),
        Report::working().msg("applying the answer").body(),
        Report::done().msg("answer applied").body(),
        QUESTION.into(),
        OPTIONS[0].into(),
        OPTIONS[1].into(),
    ]
}

fn reporting_argv(program: &Path, mode: &str, report: &Report) -> Vec<String> {
    vec![program.display().to_string(), mode.into(), report.body()]
}

fn terminal_request(space: &EngineSpace, name: &str, argv: Vec<String>) -> RunRequest {
    let mut request = RunRequest::new(argv);
    request.env = space.terminal_env();
    request.cwd = Some(space.home().display().to_string());
    request.no_parent = true;
    request.name = Some(name.to_string());
    request
}

/// The answer of a tenawa command that has to succeed. When it does not,
/// the test fails with the answer (and what `more` adds) cleaned by [`mask`]:
/// an answer can repeat what the command was given, and the definition of
/// the interactive Codex names the owner's Codex home.
fn must_with(space: &EngineSpace, words: &[&str], more: impl FnOnce() -> String) -> Value {
    let (code, answer) = cli_json(space, words);
    assert!(
        code == 0,
        "`tenawa {}` failed (exit code {code}): {}",
        words.first().copied().unwrap_or_default(),
        mask(&format!("{answer}\n{}", more()))
    );
    answer
}

fn must(space: &EngineSpace, words: &[&str]) -> Value {
    must_with(space, words, String::new)
}

/// The row of a session as `tenawa overview` shows it, if it is there.
fn row_of(space: &EngineSpace, id: &str) -> Option<Value> {
    let (_, overview) = cli_json(space, &["overview", "--scope", "all"]);
    overview["sessions"].as_array()?.iter().find(|row| row["id"] == id).cloned()
}

fn state_of(space: &EngineSpace, id: &str) -> Option<String> {
    row_of(space, id).and_then(|row| row["state"].as_str().map(str::to_string))
}

/// Wait until the session shows this state.
fn wait_state(space: &EngineSpace, id: &str, state: &str) {
    eventually(&format!("{id} to be {state}"), || {
        (state_of(space, id).as_deref() == Some(state)).then_some(())
    });
}

/// What the engine itself knows of a terminal, live or ended: its facts and
/// the text of its screen, masked ([`mask`]). For the failure message of a
/// session that is not where it should be.
fn engine_facts(space: &EngineSpace, id: &str) -> String {
    let engine = engine(space);
    tokio::task::block_in_place(|| {
        tokio::runtime::Handle::current().block_on(async {
            let facts = match engine.get(id).await {
                Ok(terminal) => {
                    let raw = terminal.into_raw();
                    // The arguments on a line of their own: a line that may
                    // name an account is masked as a whole.
                    format!(
                        "state {}, exit_code {}, signal {}, reason {}\nargv {}",
                        raw["state"], raw["exit_code"], raw["signal"], raw["reason"], raw["argv"]
                    )
                }
                Err(error) => format!("the engine does not know it: {error}"),
            };
            let screen = match engine.read(id, 60).await {
                Ok(screen) => screen.into_raw()["text"].as_str().unwrap_or_default().to_string(),
                Err(error) => format!("no screen: {error}"),
            };
            // The arguments of a Codex session name the owner's Codex home,
            // and its screen may name the account.
            mask(&format!("{facts}\nits screen:\n{screen}"))
        })
    })
}

/// The screen of a session, as the tool `look` gives it. A session that
/// is gone fails the test at once, with what the engine knows of it.
fn screen_of(space: &EngineSpace, id: &str) -> String {
    let looked = must_with(space, &["look", "--id", id, "--lines", "40"], || engine_facts(space, id));
    looked["screen"].as_str().unwrap_or_default().to_string()
}

/// The row of a session that is there: it may be missing for a moment after
/// it was started, but not for long, and then the test fails at once with
/// what the engine knows of it.
fn live_row(space: &EngineSpace, id: &str, since: Instant) -> Option<Value> {
    let row = row_of(space, id);
    assert!(
        row.is_some() || since.elapsed() < Duration::from_secs(5),
        "{id} is gone: {}",
        engine_facts(space, id)
    );
    row
}

/// An isolated engine and the service over it, with the stand-in program
/// and its agent definition in place.
struct Lab {
    // The service goes before the space: it is stopped first.
    service: Service,
    space: EngineSpace,
    standin: PathBuf,
}

fn lab() -> Lab {
    let space = EngineSpace::start().unwrap();
    let service = Service::start(&space);
    let standin = install_standin(&space);
    Lab { service, space, standin }
}

impl Lab {
    /// Start a session of its own (no parent) running `argv`.
    async fn start(&self, name: &str, argv: Vec<String>) -> String {
        let request = terminal_request(&self.space, name, argv);
        engine(&self.space).run(&request).await.unwrap().address.clone()
    }

    /// Wait until tenawa knows the session as a session of an agent: the
    /// engine learns what runs in a new terminal a moment after it started.
    fn wait_known(&self, id: &str, agent: &str) {
        eventually(&format!("tenawa to know {id} as a session of {agent}"), || {
            row_of(&self.space, id).is_some_and(|row| row["agent"] == agent).then_some(())
        });
    }

    /// The stand-in that asks its question, once it waits.
    async fn start_waiting(&self) -> String {
        let id = self.start(WAITING, asking_argv(&self.standin)).await;
        wait_state(&self.space, &id, "blocked");
        self.wait_known(&id, "standin");
        id
    }
}

/// A lab with three stand-in sessions: one waits with a question, one
/// works, one is done.
struct Scene {
    lab: Lab,
    waiting: String,
    working: String,
    finished: String,
}

async fn scene() -> Scene {
    let lab = lab();
    let waiting = lab.start_waiting().await;
    let working = lab
        .start(
            WORKING,
            reporting_argv(&lab.standin, "work", &Report::working().msg("indexing the repository")),
        )
        .await;
    let finished = lab
        .start(FINISHED, reporting_argv(&lab.standin, "finish", &Report::done().msg("release notes written")))
        .await;
    wait_state(&lab.space, &working, "working");
    wait_state(&lab.space, &finished, "done");
    lab.wait_known(&working, "standin");
    lab.wait_known(&finished, "standin");
    Scene { lab, waiting, working, finished }
}

// ---------------------------------------------------------------------------
// What tenawa's own call history says

/// The calls made through `tenawa mcp` (caller `stdio`), oldest first: one
/// `(tool, session, ok)` per call.
fn stdio_calls(space: &EngineSpace) -> Vec<(String, Option<String>, bool)> {
    let history = must(space, &["history", "--caller", "stdio", "--limit", "500"]);
    let mut calls: Vec<_> = history["entries"]
        .as_array()
        .unwrap()
        .iter()
        .map(|entry| {
            (
                entry["tool"].as_str().unwrap().to_string(),
                entry["session"].as_str().map(str::to_string),
                entry["ok"] == true,
            )
        })
        .collect();
    calls.reverse();
    calls
}

const READ_TOOLS: [&str; 6] = ["overview", "my_turn", "look", "whats_new", "history", "find_conversations"];
const ANSWER_TOOLS: [&str; 2] = ["say", "press"];

/// After the request to list the sessions: the agent read through the stdio
/// MCP server, and changed nothing.
fn assert_it_only_read(space: &EngineSpace) {
    let calls = stdio_calls(space);
    assert!(
        calls.iter().any(|(tool, _, ok)| (tool == "overview" || tool == "my_turn") && *ok),
        "no successful `overview` or `my_turn` through `tenawa mcp`: {calls:?}"
    );
    for (tool, _, _) in &calls {
        assert!(
            READ_TOOLS.contains(&tool.as_str()),
            "`{tool}` is no read tool, yet it was called: {calls:?}"
        );
    }
}

/// After the request to answer: an answering tool reached the waiting
/// session through the stdio MCP server, and the stand-in left its wait and
/// got a line. Returns the line the stand-in got.
fn assert_it_answered(space: &EngineSpace, waiting: &str) -> String {
    let calls = stdio_calls(space);
    assert!(
        calls.iter().any(|(tool, session, ok)| ANSWER_TOOLS.contains(&tool.as_str())
            && session.as_deref() == Some(waiting)
            && *ok),
        "no successful `say` or `press` at {waiting} through `tenawa mcp`: {calls:?}"
    );
    wait_state(space, waiting, "done");
    let screen = screen_of(space, waiting);
    let got = screen
        .lines()
        .find_map(|line| line.strip_prefix("GOT-ANSWER:"))
        .unwrap_or_else(|| panic!("the stand-in never got a line:\n{screen}"));
    got.trim().to_string()
}

/// Whether the line the stand-in got is its first option.
fn is_first_option(line: &str) -> bool {
    let line = line.trim().to_lowercase();
    line == "1" || line.contains(OPTIONS[0])
}

// ---------------------------------------------------------------------------
// Codex

/// The tools a real Codex is shown: the ones that read, and the two that
/// answer. A real agent is given no tool that starts a terminal or ends a
/// session: this is a check of reading and answering.
const CODEX_TOOLS: [&str; 6] = ["overview", "my_turn", "look", "whats_new", "say", "press"];

/// The Codex version the keys of [`Codex::confinement`] and the names of
/// [`OFF_FEATURES`] were confirmed for (the whole of what `codex --version`
/// says). A real run refuses any other: in a version that does not know a
/// key, the key is silently ignored and what it was to keep out comes in.
/// To move it: confirm every key again as the top of this file says, then
/// change this.
const CONFIRMED_CODEX: &str = "codex-cli 0.171.0";

/// The features of Codex that every real run switches off. Each name is one
/// that `codex features list` of [`CONFIRMED_CODEX`] prints. With them and
/// `agents.enabled=false`, `codex debug prompt-input` on a synthetic home
/// showed no sub-agent tools; that the others do what their names say was
/// NOT observed.
const OFF_FEATURES: [&str; 10] = [
    "plugins",
    "apps",
    "hooks",
    "memories",
    "multi_agent",
    "multi_agent_v2",
    "computer_use",
    "browser_use",
    "shell_snapshot",
    "daemon_auto_start",
];

/// The program that takes the place of the owner's turn-end `notify` program
/// (`notify` is a top-level key of Codex's configuration, a list: program,
/// then arguments; `-c` "overrides a configuration value that would otherwise
/// be loaded from `~/.codex/config.toml`", so a program that does nothing is
/// what the run is told to start). That the owner's program then stays
/// unstarted was not observed in a real run.
const NOTIFY_STAND_IN: &str = "/usr/bin/true";

/// The operating system's own folders of programs: the `PATH` of a Codex
/// run after the space's folder. No folder a person or a package manager
/// installs programs into is in it (the test kit's own `PATH` has two), so a
/// program a Codex shell starts by name is the space's or the system's.
const SYSTEM_FOLDERS: [&str; 4] = ["/usr/bin", "/bin", "/usr/sbin", "/sbin"];

/// What a Codex run needs to be started.
struct Codex {
    program: PathBuf,
    model: Option<String>,
    effort: String,
    home: PathBuf,
    limit: Duration,
}

/// The program on a search path.
fn on_path(name: &str, path: &str) -> Option<PathBuf> {
    path.split(':')
        .filter(|dir| !dir.is_empty())
        .map(|dir| Path::new(dir).join(name))
        .find(|file| file.is_file())
}

/// The native Codex program of an npm install, found next to the script:
/// `<package>/node_modules/@openai/codex-*/vendor/*/bin/codex`.
fn native_next_to(script: &Path) -> Option<PathBuf> {
    let package = fs::canonicalize(script).ok()?.parent()?.parent()?.to_path_buf();
    let scope = package.join("node_modules").join("@openai");
    for platform in fs::read_dir(scope).ok()?.flatten() {
        let vendor = platform.path().join("vendor");
        for triple in fs::read_dir(vendor).ok()?.flatten() {
            let program = triple.path().join("bin").join("codex");
            if program.is_file() {
                return Some(program);
            }
        }
    }
    None
}

/// The features the interactive run leaves on although the owner's
/// configuration switches them on and they are off in a Codex with no
/// configuration, each with the reason. Every other feature that
/// configuration switches on that is off in a Codex with no configuration is
/// switched off for the run ([`Codex::interactive_overrides`]); a feature
/// that is on in any Codex stays on, whatever this list holds. Empty: no
/// feature is known that the run needs and that is off unless a person
/// switches it on.
const LEFT_ON: [(&str, &str); 0] = [];

/// The flags of the interactive command that take the place of a key of
/// `config.toml`: the flag, its value, the key. [`Codex::interactive_command`]
/// passes exactly these, and [`owner_home_notice`] names their keys as
/// overridden. (The key names are those of `codex --help`'s `-s
/// <SANDBOX_MODE>` and `-a <APPROVAL_POLICY>`. That `-s` wins over the file
/// was read by the first review in the record of one run made before the
/// repairs; that `-a` wins was not seen. See `docs/tracking/status.md`.)
const RUN_FLAGS: [(&str, &str, &str); 2] =
    [("-s", "read-only", "sandbox_mode"), ("-a", "never", "approval_policy")];

/// The top-level keys of the owner's `config.toml` that a run's `-c`
/// overrides replace as a whole, and by what (`model` too, when the run
/// names a model).
const REPLACED_KEYS: [(&str, &str); 5] = [
    ("notify", "-c notify: a program that does nothing"),
    ("model_reasoning_effort", "-c model_reasoning_effort: the effort of the run"),
    ("allow_login_shell", "-c allow_login_shell=false"),
    ("sqlite_home", "-c sqlite_home: a folder of the test space"),
    ("log_dir", "-c log_dir: a folder of the test space"),
];

/// The tables of the owner's `config.toml` of which the interactive run
/// overrides particular keys only, and which: the rest of each table still
/// applies as the owner has it.
const PARTLY_OVERRIDDEN: [(&str, &str); 7] = [
    (
        "features",
        "of the features named below, those that are off in a Codex with no configuration are switched off",
    ),
    ("mcp_servers", "every server it defines and enables is switched off by name, also one named tenawa"),
    ("history", "persistence is set to none"),
    ("skills", "the skill list is kept out of what the model is given"),
    ("agents", "sub-agents are switched off"),
    ("tui", "notifications are switched off"),
    ("projects", "the folder of the run is marked trusted"),
];

/// What this test takes from the owner's `config.toml`: names, never a value
/// (the one exception is whether a feature is switched on or off).
#[derive(Debug, Default, PartialEq)]
struct ConfigNames {
    /// The top-level keys whose names are plain words, sorted.
    keys: Vec<String>,
    /// The features the `[features]` table switches on, and off.
    features_on: Vec<String>,
    features_off: Vec<String>,
    /// How many names (top-level keys, features) are no plain words or are
    /// shaped like a credential ([`shown_name`]): they are counted, not shown.
    unnamed: usize,
    /// Whether its `mcp_servers` table defines a server named `tenawa` (the
    /// name of this product: no other name of a server is taken).
    server_named_tenawa: bool,
}

/// What could be learnt of the owner's `config.toml`.
#[derive(Debug, PartialEq)]
enum OwnerConfig {
    /// There is no such file: nothing of it applies.
    Missing,
    /// It is there and cannot be read as TOML: what it sets is unknown.
    Unreadable,
    Named(ConfigNames),
}

/// A name made of letters, digits, `_` and `-`, not long. Anything else is
/// not a key or a feature of Codex.
fn plain_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 64
        && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
}

/// A name of the owner's file that is repeated: a plain name that is not
/// shaped like a credential. Only values are secrets by rule, but a name can
/// be one by mistake (a key pasted where a name belongs), so a name with a
/// capital letter, with a word of 12 or more characters that mixes letters
/// and digits, or with a word of 20 or more characters is counted like the
/// names that are no plain words, and not shown. (The keys and features of
/// Codex are short lower-case words.)
fn shown_name(name: &str) -> bool {
    let like_a_credential = |word: &str| {
        let mixed = word.chars().any(|c| c.is_ascii_digit()) && word.chars().any(|c| c.is_ascii_alphabetic());
        word.len() >= 20 || (word.len() >= 12 && mixed)
    };
    plain_name(name)
        && !name.chars().any(|c| c.is_ascii_uppercase())
        && !name.split(['_', '-']).any(like_a_credential)
}

/// What the interactive run does about one top-level key of the owner's
/// `config.toml`.
#[derive(Debug, PartialEq)]
enum Fate {
    /// The run puts its own value in its place, by this flag or `-c` pair.
    Overridden(String),
    /// It is the settings of a feature the run always switches off
    /// ([`OFF_FEATURES`]).
    OfAFeatureSwitchedOff,
    /// A table of which the run overrides this much; the rest applies.
    Partly(&'static str),
    /// It is named like a feature the file switches on: it goes the way of
    /// that feature, which is decided when the run starts.
    OfAFeatureSwitchedOn,
    /// Nothing of the run touches it: it applies as the owner has it.
    Applies,
}

/// The fate of a top-level key. What is overridden is read from the tables
/// the command itself is built from ([`RUN_FLAGS`], [`OFF_FEATURES`]) and
/// from [`REPLACED_KEYS`] and [`PARTLY_OVERRIDDEN`], which a test compares
/// with the `-c` pairs the run really gets.
fn fate_of(key: &str, names: &ConfigNames, left_on: &[(&str, &str)], model_given: bool) -> Fate {
    if let Some((flag, value, _)) = RUN_FLAGS.iter().find(|(_, _, of)| *of == key) {
        return Fate::Overridden(format!("the flag {flag} {value}"));
    }
    if let Some((_, by)) = REPLACED_KEYS.iter().find(|(replaced, _)| *replaced == key) {
        return Fate::Overridden((*by).to_string());
    }
    if model_given && key == "model" {
        return Fate::Overridden("-c model: the model named for the run".to_string());
    }
    if let Some((_, what)) = PARTLY_OVERRIDDEN.iter().find(|(table, _)| *table == key) {
        return Fate::Partly(what);
    }
    if OFF_FEATURES.contains(&key) {
        return Fate::OfAFeatureSwitchedOff;
    }
    let left = left_on.iter().any(|(name, _)| *name == key);
    if !left && names.features_on.iter().any(|feature| feature == key) {
        return Fate::OfAFeatureSwitchedOn;
    }
    Fate::Applies
}

/// The names in the text of a `config.toml`. `None` when it is no TOML (the
/// parser's message is dropped: it quotes the text).
fn config_names(text: &str) -> Option<ConfigNames> {
    let table: toml::Table = text.parse().ok()?;
    let mut names = ConfigNames::default();
    for key in table.keys() {
        if shown_name(key) {
            names.keys.push(key.clone());
        } else {
            names.unnamed += 1;
        }
    }
    if let Some(features) = table.get("features").and_then(toml::Value::as_table) {
        for (feature, state) in features {
            match (shown_name(feature), state.as_bool()) {
                (true, Some(true)) => names.features_on.push(feature.clone()),
                (true, Some(false)) => names.features_off.push(feature.clone()),
                _ => names.unnamed += 1,
            }
        }
    }
    names.server_named_tenawa = table
        .get("mcp_servers")
        .and_then(toml::Value::as_table)
        .is_some_and(|servers| servers.contains_key("tenawa"));
    names.keys.sort();
    names.features_on.sort();
    names.features_off.sort();
    Some(names)
}

/// The names in the `config.toml` of a Codex home. The file is opened for
/// reading and nothing of it is kept but [`ConfigNames`].
fn read_owner_config(home: &Path) -> OwnerConfig {
    let file = home.join("config.toml");
    match fs::read_to_string(&file) {
        Ok(text) => config_names(&text).map_or(OwnerConfig::Unreadable, OwnerConfig::Named),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => OwnerConfig::Missing,
        Err(_) => OwnerConfig::Unreadable,
    }
}

/// The Codex home that holds the login: the setting, else `~/.codex`.
fn owner_codex_home(var: &dyn Fn(&str) -> Option<String>) -> PathBuf {
    var("TENAWA_REAL_AGENTS_CODEX_HOME")
        .filter(|home| !home.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| Path::new(&var("HOME").expect("HOME is not set")).join(".codex"))
}

/// What the interactive Codex run reads in and leaves in the owner's Codex
/// home, what of the owner's side it closes, what of the owner's
/// configuration still applies to it (by key name, as the file is on the day
/// this is shown) and what is unknown. Built only when the second variable
/// has one of its two values (the file was read for it): shown and refused
/// for `show`, shown before the run for `yes`.
fn owner_home_notice(config: &OwnerConfig, left_on: &[(&str, &str)], model_given: bool) -> String {
    let mut text = closed_text();
    text.push_str("OF THE OWNER'S config.toml, as it is today");
    match config {
        OwnerConfig::Missing => text.push_str(": nothing applies, there is no config.toml in that folder.\n"),
        OwnerConfig::Unreadable => text.push_str(
            ": UNKNOWN. This test could not read that config.toml as TOML, so it cannot say which settings \
             would apply, and it does not start the run.\n",
        ),
        OwnerConfig::Named(names) => {
            let listed = |items: Vec<String>, between: &str| {
                if items.is_empty() { "none".to_string() } else { items.join(between) }
            };
            let fates: Vec<(&str, Fate)> = names
                .keys
                .iter()
                .map(|key| (key.as_str(), fate_of(key, names, left_on, model_given)))
                .collect();
            let of = |wanted: fn(&Fate) -> Option<String>| -> Vec<String> {
                fates
                    .iter()
                    .filter_map(|(key, fate)| {
                        wanted(fate).map(|more| {
                            if more.is_empty() { (*key).to_string() } else { format!("{key} ({more})") }
                        })
                    })
                    .collect()
            };
            text.push_str(
                " (this test read the file for the names of its keys only, never a value).\n\
                 OVERRIDDEN for the run, each by what is named: ",
            );
            text.push_str(&listed(
                of(|fate| match fate {
                    Fate::Overridden(by) => Some(by.clone()),
                    _ => None,
                }),
                "; ",
            ));
            text.push_str(
                ". Settings of features this run switches off (-c features.<name>=false; that the feature \
                 then leaves its settings unused was not observed): ",
            );
            text.push_str(&listed(of(|fate| (*fate == Fate::OfAFeatureSwitchedOff).then(String::new)), ", "));
            text.push_str(
                ". Settings named like a feature the file switches on, which go the way of that feature \
                 (see the features): ",
            );
            text.push_str(&listed(of(|fate| (*fate == Fate::OfAFeatureSwitchedOn).then(String::new)), ", "));
            text.push_str(
                ".\nSTILL APPLIES to the run as the owner has it: these keys, which no flag and no -c pair \
                 of the run touches, and whose effect on the run was not looked at: ",
            );
            text.push_str(&listed(of(|fate| (*fate == Fate::Applies).then(String::new)), ", "));
            text.push_str(". Of these tables only particular keys are overridden, the rest applies: ");
            text.push_str(&listed(
                of(|fate| match fate {
                    Fate::Partly(what) => Some((*what).to_string()),
                    _ => None,
                }),
                "; ",
            ));
            if names.server_named_tenawa {
                text.push_str(
                    ". It defines an MCP server named tenawa: switched off by name like every other \
                     server of the file (the run's own server is not laid over it: it has a name of \
                     the run's own, tenawa_run_ and the id of the test space)",
                );
            }
            let left_on_here = |feature: &str| left_on.iter().any(|(name, _)| *name == feature);
            text.push_str(".\nFEATURES its [features] table switches on, that are not left on by name: ");
            text.push_str(&listed(
                names.features_on.iter().filter(|feature| !left_on_here(feature)).cloned().collect(),
                ", ",
            ));
            text.push_str(
                ". The run switches off each of them that is off in a Codex with no configuration (Codex \
                 is asked when the run starts); one that is on in any Codex stays on. LEFT ON by name: ",
            );
            text.push_str(&listed(
                left_on
                    .iter()
                    .filter(|(name, _)| names.features_on.iter().any(|feature| feature == name))
                    .map(|(name, why)| format!("{name} ({why})"))
                    .collect(),
                "; ",
            ));
            text.push_str(". Features it switches off stay off");
            if !names.features_off.is_empty() {
                text.push_str(&format!(": {}", names.features_off.join(", ")));
            }
            text.push_str(".\n");
            if names.unnamed > 0 {
                text.push_str(&format!(
                    "{} of its names are no plain words or are shaped like a credential, and are not \
                     repeated here: what they set is unknown.\n",
                    names.unnamed
                ));
            }
        }
    }
    text.push_str(
        "UNKNOWN to this test: what the keys named above do to the run; anything a profile, a managed or \
         system-wide configuration, or a file that config.toml points at brings in; whether Codex still \
         reports its state to the engine in the clean environment.\n",
    );
    text.push_str(SERVER_LIST_LIMIT);
    text.push_str(READS_AND_LEAVES);
    text
}

/// The limit of what the run knows of the owner's MCP servers.
const SERVER_LIST_LIMIT: &str = "\
         A LIMIT: the MCP servers this run switches off, and its check for a server under the run's own \
         name, both come from what `codex mcp list` names with that folder as its home. A server that \
         listing leaves out (for instance one defined in a profile or in a file of a project, if Codex \
         has such: that was not looked at) would stay on during the run. The listing was seen only on a \
         synthetic home, for plain and disabled servers.\n";

/// What an interactive run closes of the owner's side, whatever the owner's
/// configuration holds.
fn closed_text() -> String {
    format!(
        "An interactive Codex cannot be fully confined: it logs in with the owner's login, which Codex \
         reads from the owner's Codex home (CODEX_HOME, normally ~/.codex), it has no option that skips \
         the config.toml of that folder, and Codex keeps its own records there.\n\
         CLOSED by this test, by keys this Codex version knows: the process gets a clean environment \
         whose HOME is the test space's (so the owner's shell start-up files and ~/.agents/skills are not \
         read) and whose PATH holds no folder of the owner's programs; the owner's notify program is \
         replaced by a program that does nothing; skill lists, login shells, history, sub-agent tools, \
         terminal notifications, and the features {} are switched off; the run's own flags ({}, \
         --no-daemon) take the place of the sandbox mode and the approval policy of config.toml and \
         keep the shared background server out; every MCP server that config.toml defines and enables, \
         also one named tenawa, and every feature it switches on that is off in a Codex with no \
         configuration, is switched off by name (Codex is asked for both lists first, with that folder \
         as its home: `codex mcp list`, `codex features list`; only names are kept, none of a server is \
         shown); the run's own tenawa server has a name of the run's own (tenawa_run_ and the id of the \
         test space) and is given the folders of the test space (by which it reaches the service of the \
         test space, and so its engine) and the engine socket of the test space outright (HC_SOCKET), \
         so no table of config.toml lies under it, and a server of config.toml under that very name \
         refuses the run; Codex's log and state databases are moved into the test space. That the notify program, hooks, plugins, apps, \
         memories, shell snapshots, history and the databases really stay out or move was not observed \
         in a real run.\n",
        OFF_FEATURES.join(", "),
        RUN_FLAGS.map(|(flag, value, _)| format!("{flag} {value}")).join(", ")
    )
}

/// What an interactive run reads in and leaves in the owner's Codex home.
const READS_AND_LEAVES: &str = "\
         The run READS in that folder: the login (Codex may rewrite it when it renews it); config.toml; \
         the global instructions file AGENTS.md, which this Codex version has no switch for, so it IS \
         loaded and given to the model; the execpolicy rules files (an interactive Codex has no \
         --ignore-rules); the skill folders (their list is kept out of what the model is given, Codex \
         still looks through them); and whatever else Codex itself opens there.\n\
         It LEAVES in that folder: a record of the session under sessions/; what Codex writes on every \
         start (seen on a synthetic home: installation_id, shell_snapshots/, skills/.system/, tmp/, \
         .sandbox_migration); possibly a renewed login, a models cache and a version check.";

/// The refusal of a run that was not accepted at all. It is a fixed text:
/// nothing in the owner's Codex home was opened to write it, so it names the
/// kinds of setting that may still apply, not the owner's own.
fn plain_refusal() -> String {
    format!(
        "refusing to start an interactive Codex. {}\
         MAY STILL APPLY to the run: every setting of the owner's config.toml that this test has no \
         override for, as the owner has it. This message opened nothing in that folder, so it cannot \
         name them. The kinds of key this Codex version has there: the model and its provider, a \
         profile, a service tier, the policy for the environment of the shells Codex starts, context \
         compaction settings, who reviews approvals, web search, telemetry, the interface, and the \
         other keys of the tables this test overrides one key of (history, skills, agents, tui, \
         projects).\n\
         UNKNOWN to this test: which of those the owner has set and what they do to the run; anything a \
         profile, a managed or system-wide configuration, or a file that config.toml points at brings \
         in; whether Codex still reports its state to the engine in the clean environment.\n\
         {SERVER_LIST_LIMIT}\
         {READS_AND_LEAVES}\n\
         To see the exact list for that config.toml as it is today, set {OWNER_HOME_VAR}={OWNER_HOME_SHOW}: \
         the test then opens that file for the names of its keys only (never a value), shows what would \
         still apply by key name, and starts nothing. To run, set {OWNER_HOME_VAR}={OWNER_HOME_ANSWER}: \
         the same list is shown first.",
        closed_text()
    )
}

/// The variable of the second opt-in and the two values it takes: one that
/// accepts [`owner_home_notice`] and runs, one that only has it shown.
/// Without one of them nothing in the owner's Codex home is opened.
const OWNER_HOME_VAR: &str = "TENAWA_REAL_AGENTS_INTERACTIVE_CODEX_READS_AND_WRITES_OWNER_CODEX_HOME";
const OWNER_HOME_ANSWER: &str = "yes";
const OWNER_HOME_SHOW: &str = "show";

/// Proof that the owner's second opt-in was given, with the notice it was
/// given to. Everything that builds or starts the interactive Codex asks for
/// one, so none of it can be called without passing [`OwnerHomeAccess::ask`].
struct OwnerHomeAccess {
    notice: String,
}

impl OwnerHomeAccess {
    /// The second opt-in, in three behaviours. `var` reads a variable of the
    /// test process; `read` is what opens the `config.toml` of a Codex home
    /// ([`read_owner_config`]).
    ///
    /// - The variable has neither of its two values: refused with
    ///   [`plain_refusal`], and nothing of the Codex home is read (`read` is
    ///   not called, the home is not even looked up).
    /// - `show`: the names of the keys of `config.toml` are read, the notice
    ///   built from them is given, and the run is still refused.
    /// - `yes`: the same notice, and access, unless that file could not be
    ///   read: then nobody can say what would apply, and the run is refused.
    fn ask(
        var: &dyn Fn(&str) -> Option<String>,
        left_on: &[(&str, &str)],
        read: &dyn Fn(&Path) -> OwnerConfig,
    ) -> Result<OwnerHomeAccess, String> {
        let answer = var(OWNER_HOME_VAR);
        let runs = answer.as_deref() == Some(OWNER_HOME_ANSWER);
        let shows = answer.as_deref() == Some(OWNER_HOME_SHOW);
        if !(runs || shows) {
            return Err(plain_refusal());
        }
        let config = read(&owner_codex_home(var));
        let model_given = var("TENAWA_REAL_AGENTS_CODEX_MODEL").is_some_and(|model| !model.is_empty());
        let notice = owner_home_notice(&config, left_on, model_given);
        if config == OwnerConfig::Unreadable {
            return Err(format!("refusing to start an interactive Codex. {notice}"));
        }
        if !runs {
            return Err(format!(
                "not starting an interactive Codex: {OWNER_HOME_VAR}={OWNER_HOME_SHOW} only shows what a run \
                 would meet. {notice}\nTo run, set {OWNER_HOME_VAR}={OWNER_HOME_ANSWER}."
            ));
        }
        Ok(OwnerHomeAccess { notice })
    }
}

/// Refuse (by failing the test) unless the owner's second opt-in was given.
fn require_owner_codex_home_access() -> OwnerHomeAccess {
    match OwnerHomeAccess::ask(&|name| std::env::var(name).ok(), &LEFT_ON, &read_owner_config) {
        Ok(access) => access,
        Err(message) => panic!("{message}"),
    }
}

/// An environment for a Codex call that is no run (`--version`): the `PATH`
/// of a run, and a home and a Codex home that are fresh folders of the space
/// (Codex writes a `tmp` folder into its home even for calls like
/// `--version` and `--help`).
fn scratch_environment(space: &EngineSpace) -> BTreeMap<String, String> {
    let home = space.root().join("codex-scratch");
    let codex_home = home.join("codex-home");
    fs::create_dir_all(&codex_home).unwrap();
    BTreeMap::from([
        ("HOME".to_string(), home.display().to_string()),
        ("CODEX_HOME".to_string(), codex_home.display().to_string()),
        ("PATH".to_string(), run_path(space)),
    ])
}

/// The `PATH` of every Codex process: the space's folder of programs (its
/// `hc` is the space's own), then [`SYSTEM_FOLDERS`].
fn run_path(space: &EngineSpace) -> String {
    let mut folders = vec![space.root().join("bin").display().to_string()];
    folders.extend(SYSTEM_FOLDERS.map(String::from));
    folders.join(":")
}

/// What the program says its version is (`<program> --version`, asked in
/// [`scratch_environment`]: nothing of the owner's is read or written).
fn version_of(program: &Path, space: &EngineSpace) -> String {
    let output = Command::new(program)
        .arg("--version")
        .env_clear()
        .envs(scratch_environment(space))
        .current_dir(space.root())
        .stdin(Stdio::null())
        .output()
        .unwrap_or_else(|error| panic!("`{} --version` could not be run: {error}", program.display()));
    String::from_utf8_lossy(&output.stdout).trim().to_string()
}

/// Refuse (by failing the test) a Codex of another version than
/// [`CONFIRMED_CODEX`].
fn require_confirmed_version(program: &Path, space: &EngineSpace) {
    let said = version_of(program, space);
    assert!(
        said == CONFIRMED_CODEX,
        "refusing to start this Codex: it says it is `{}`, and the switches that keep the owner's side \
         out of a run were confirmed for `{CONFIRMED_CODEX}` only (a key another version does not know \
         is silently ignored). Confirm them again as the top of this file says, then change \
         CONFIRMED_CODEX.",
        mask(&said)
    );
}

impl Codex {
    /// The Codex of a real run. Refused unless the gate names `codex`.
    fn from_env(space: &EngineSpace) -> Codex {
        Codex::resolve(std::env::var(GATE).ok().as_deref(), &|name| std::env::var(name).ok(), space)
    }

    /// The gate, then the program and the settings (`var` reads a variable
    /// of the test process), then the version. Nothing that builds a real
    /// Codex is reachable without passing the gate, and none of another
    /// version than the confirmed one is built.
    fn resolve(gate: Option<&str>, var: &dyn Fn(&str) -> Option<String>, space: &EngineSpace) -> Codex {
        require_real_run_with(gate, "codex");
        let setting = |name: &str| var(&format!("TENAWA_REAL_AGENTS_CODEX_{name}")).filter(|v| !v.is_empty());
        let program = setting("PROGRAM").map(PathBuf::from).or_else(|| {
            let found = on_path("codex", &var("PATH").unwrap_or_default())?;
            let script = fs::read(&found).is_ok_and(|bytes| bytes.starts_with(b"#!"));
            // The npm script needs `node`, which lives in a folder of the
            // owner's own programs: it is never put on a run's `PATH`.
            if script { native_next_to(&found) } else { Some(found) }
        });
        let program = program.expect(
            "no native `codex` program found: set TENAWA_REAL_AGENTS_CODEX_PROGRAM to the native program \
             (the npm script needs node, which a run's PATH does not carry)",
        );
        require_confirmed_version(&program, space);
        Codex {
            program,
            model: setting("MODEL"),
            effort: setting("EFFORT").unwrap_or_else(|| "low".to_string()),
            home: owner_codex_home(var),
            limit: Duration::from_secs(
                var("TENAWA_REAL_AGENTS_TIMEOUT_S").and_then(|s| s.parse().ok()).unwrap_or(300),
            ),
        }
    }

    /// For the harness tests: a program that is no Codex.
    fn stand_in(program: &Path, home: &Path) -> Codex {
        Codex {
            program: program.to_path_buf(),
            model: Some("stand-in-model".into()),
            effort: "low".into(),
            home: home.to_path_buf(),
            limit: Duration::from_secs(20),
        }
    }

    /// The `-c` value that attaches `tenawa mcp` to one run: a table of the
    /// run's own, in no file, under a name of the run's own
    /// ([`own_server`]). Codex starts the server with the variables of
    /// [`server_env`].
    fn mcp_server(&self, space: &EngineSpace) -> String {
        let env: Vec<String> = server_env(space)
            .iter()
            .map(|(key, value)| format!("{} = {}", toml_key(key), toml_text(value)))
            .collect();
        format!(
            "mcp_servers.{}={{ command = {}, args = [\"mcp\"], env = {{ {} }}, \
             startup_timeout_sec = 30, default_tools_approval_mode = \"approve\", enabled_tools = [{}] }}",
            own_server(space),
            toml_text(common::TENAWA),
            env.join(", "),
            CODEX_TOOLS.iter().map(|tool| toml_text(tool)).collect::<Vec<_>>().join(", ")
        )
    }

    /// What keeps the owner's side of Codex out of a run, as `-c` pairs:
    /// the owner's `notify` program replaced, skill lists, login shells,
    /// history, sub-agent tools, the notifications a terminal is sent at the
    /// end of a turn and the features of [`OFF_FEATURES`] off,
    /// and Codex's log and state databases moved into the test space (the
    /// folders are made here). Every key is one [`CONFIRMED_CODEX`] knows:
    /// given a value of the wrong type, `codex debug prompt-input` fails and
    /// names it (`notify`: "expected a sequence"; the three switches:
    /// "expected a boolean"; `history.persistence`: "expected `save-all` or
    /// `none`"; `tui.notifications`: "did not match any variant"; the two
    /// folders: "expected path string").
    fn confinement(&self, space: &EngineSpace) -> Vec<String> {
        let state = space.root().join("codex-state");
        let logs = space.root().join("codex-log");
        fs::create_dir_all(&state).unwrap();
        fs::create_dir_all(&logs).unwrap();
        let mut pairs = vec![
            format!("notify=[{}]", toml_text(NOTIFY_STAND_IN)),
            "skills.include_instructions=false".to_string(),
            "allow_login_shell=false".to_string(),
            format!("history.persistence={}", toml_text("none")),
            "agents.enabled=false".to_string(),
            "tui.notifications=false".to_string(),
            format!("sqlite_home={}", toml_text(&state.display().to_string())),
            format!("log_dir={}", toml_text(&logs.display().to_string())),
        ];
        pairs.extend(OFF_FEATURES.iter().map(|feature| format!("features.{feature}=false")));
        pairs
    }

    /// The overrides every run gets, as `-c` pairs.
    fn overrides(&self, space: &EngineSpace) -> Vec<String> {
        let mut pairs =
            vec![format!("model_reasoning_effort={}", toml_text(&self.effort)), self.mcp_server(space)];
        if let Some(model) = &self.model {
            pairs.push(format!("model={}", toml_text(model)));
        }
        pairs.extend(self.confinement(space));
        pairs
    }

    /// The environment of every Codex process of a real run, and all of it:
    /// nothing of the developer's. `HOME` is the space's; the `PATH` is
    /// [`run_path`]; `CODEX_HOME` says where the login is (Codex takes its
    /// home from this variable, and from `HOME` only when it is not set).
    fn environment(&self, space: &EngineSpace) -> BTreeMap<String, String> {
        let mut env = BTreeMap::from([
            ("HOME".to_string(), space.home().display().to_string()),
            ("PATH".to_string(), run_path(space)),
            ("CODEX_HOME".to_string(), self.home.display().to_string()),
            ("LANG".to_string(), "en_US.UTF-8".to_string()),
        ]);
        // What the engine gives its terminals as their identity (`hc --skill`).
        env.insert("TERM".to_string(), "xterm-256color".to_string());
        env.insert("COLORTERM".to_string(), "truecolor".to_string());
        env.insert("TERM_PROGRAM".to_string(), "ghostty".to_string());
        env
    }

    /// The MCP servers that the configuration of the Codex home itself
    /// defines (with the features of [`OFF_FEATURES`] off, so the plugins'
    /// servers are not among them): the name of each and whether it is
    /// enabled. `codex mcp list` starts no server. Only names are taken from
    /// the answer; nothing of it is shown. Codex reads the owner's
    /// `config.toml` for it, so it needs the second opt-in.
    fn listed_servers(&self, _access: &OwnerHomeAccess, space: &EngineSpace) -> Vec<(String, bool)> {
        let mut command = Command::new(&self.program);
        command
            .env_clear()
            .envs(self.environment(space))
            .current_dir(space.home())
            .args(["mcp", "list", "--json"]);
        for pair in self.confinement(space) {
            command.arg("-c").arg(pair);
        }
        let output = command.stdin(Stdio::null()).output().expect("`codex mcp list` could not be run");
        assert!(output.status.success(), "`codex mcp list` failed (exit code {:?})", output.status.code());
        let listed: Value =
            serde_json::from_slice(&output.stdout).expect("`codex mcp list --json` gave no JSON");
        listed
            .as_array()
            .expect("`codex mcp list --json` gave no list")
            .iter()
            .filter_map(|server| Some((server["name"].as_str()?.to_string(), server["enabled"] == true)))
            .collect()
    }

    /// The names of the MCP servers to switch off for the interactive run:
    /// every server the configuration of the Codex home defines and enables,
    /// whatever its name (one named `tenawa` like any other: the run's own
    /// server does not have that name). The run is refused (by failing the
    /// test) when that configuration defines a server, enabled or not, under
    /// the very name of the run's own server: the run's table would be laid
    /// over that one, and what of it would stay is not known.
    fn other_servers(&self, access: &OwnerHomeAccess, space: &EngineSpace) -> Vec<String> {
        let listed = self.listed_servers(access, space);
        let own = own_server(space);
        assert!(
            !listed.iter().any(|(name, _)| *name == own),
            "refusing to start an interactive Codex: the configuration of the Codex home defines an MCP \
             server under the name this run gives its own server, and the run's table would be laid over it."
        );
        listed.into_iter().filter(|(_, enabled)| *enabled).map(|(name, _)| name).collect()
    }

    /// What `codex features list` says with these variables and overrides:
    /// every feature this Codex knows and whether it is on. It starts no
    /// session and makes no model call.
    fn features(
        &self,
        env: &BTreeMap<String, String>,
        pairs: &[String],
        space: &EngineSpace,
    ) -> BTreeMap<String, bool> {
        let mut command = Command::new(&self.program);
        command.env_clear().envs(env).current_dir(space.home()).args(["features", "list"]);
        for pair in pairs {
            command.arg("-c").arg(pair);
        }
        let output = command.stdin(Stdio::null()).output().expect("`codex features list` could not be run");
        assert!(
            output.status.success(),
            "`codex features list` failed (exit code {:?})",
            output.status.code()
        );
        let states = feature_states(&String::from_utf8_lossy(&output.stdout));
        assert!(!states.is_empty(), "`codex features list` listed no feature");
        states
    }

    /// The `-c` pairs of the interactive run: the overrides of every run,
    /// the folder it starts in marked as trusted for this run only (it would
    /// otherwise ask about it first, and report no status while it does),
    /// these features switched off, these MCP servers switched off.
    fn interactive_pairs(
        &self,
        space: &EngineSpace,
        folder: &Path,
        features: &BTreeSet<String>,
        servers: &[String],
    ) -> Vec<String> {
        let mut pairs = self.overrides(space);
        pairs.push(format!("projects.{}.trust_level=\"trusted\"", toml_text(&folder.display().to_string())));
        pairs.extend(features.iter().map(|feature| format!("features.{feature}=false")));
        pairs.extend(servers.iter().map(|name| format!("mcp_servers.{}.enabled=false", toml_key(name))));
        pairs
    }

    /// The `-c` pairs of the interactive run, decided from what the owner's
    /// configuration switches on. The off-list is not written here from
    /// names somebody thought of: Codex is asked which features are on with
    /// the owner's Codex home and the run's overrides, and every feature
    /// that is on there and off in a Codex with no configuration (asked in
    /// [`scratch_environment`]) is switched off, but those of `left_on`.
    /// Then Codex is asked again, and the run is refused (by failing the
    /// test) when a feature is still on that should not be, or a feature of
    /// [`OFF_FEATURES`] is: an override can lose to a setting from elsewhere.
    fn interactive_overrides(
        &self,
        access: &OwnerHomeAccess,
        space: &EngineSpace,
        folder: &Path,
        left_on: &[(&str, &str)],
    ) -> Vec<String> {
        // First the servers: a refusal comes before anything else is asked.
        let servers = self.other_servers(access, space);
        let defaults = self.features(&scratch_environment(space), &[], space);
        let mut off = BTreeSet::new();
        for round in 0..2 {
            let pairs = self.interactive_pairs(space, folder, &off, &servers);
            let states = self.features(&self.environment(space), &pairs, space);
            let on = |feature: &str| states.get(feature).copied().unwrap_or(false);
            let unasked: Vec<String> = states
                .keys()
                .filter(|feature| on(feature) && !defaults.get(*feature).copied().unwrap_or(false))
                .filter(|feature| !left_on.iter().any(|(name, _)| name == feature))
                .cloned()
                .collect();
            let fixed: Vec<&str> = OFF_FEATURES.iter().copied().filter(|feature| on(feature)).collect();
            if unasked.is_empty() && fixed.is_empty() {
                return pairs;
            }
            // (Names of features of Codex: nothing of the owner's.)
            let still_on: Vec<&str> =
                fixed.iter().copied().chain(unasked.iter().map(String::as_str)).collect();
            assert!(
                round == 0 && fixed.is_empty() && unasked.iter().all(|feature| plain_name(feature)),
                "refusing to start an interactive Codex: with the run's overrides these features are still \
                 on: {}",
                still_on.join(", ")
            );
            off.extend(unasked);
        }
        unreachable!("the second round returns or refuses")
    }

    /// The `command` of the definition the interactive Codex of the second
    /// real run is started by ([`install_codex_definition`]). `start_session`
    /// gives a terminal the environment of the engine, which is the
    /// developer's own, so the command starts with `/usr/bin/env -i`: the
    /// process gets [`Codex::environment`] and nothing else. Then the command
    /// of the built-in `codex` definition (`codex --no-daemon`, with the
    /// program by its full path), the pairs of
    /// [`Codex::interactive_overrides`], a read-only sandbox, no approvals.
    fn interactive_command(
        &self,
        _access: &OwnerHomeAccess,
        space: &EngineSpace,
        pairs: &[String],
    ) -> Vec<String> {
        let mut command = clean_start(&self.environment(space), &self.program);
        command.push("--no-daemon".into());
        for pair in pairs {
            command.push("-c".to_string());
            command.push(pair.clone());
        }
        for (flag, value, _) in RUN_FLAGS {
            command.extend([flag, value].map(String::from));
        }
        command
    }

    /// `codex exec` for one run, started in the space's home with a clean
    /// environment ([`Codex::environment`]): no session record
    /// (`--ephemeral`), the `config.toml` of the Codex home not loaded
    /// (`--ignore-user-config`: "auth still uses `CODEX_HOME`"), no
    /// execpolicy rules files (`--ignore-rules`).
    fn exec(&self, space: &EngineSpace, prompt: &str, last_message: &Path) -> Command {
        let mut command = Command::new(&self.program);
        command
            .env_clear()
            .envs(self.environment(space))
            .current_dir(space.home())
            .arg("exec")
            .arg("--ephemeral")
            .arg("--ignore-user-config")
            .arg("--ignore-rules")
            .arg("--skip-git-repo-check")
            .args(["--sandbox", "read-only"])
            .arg("--cd")
            .arg(space.home())
            .arg("--json")
            .arg("--output-last-message")
            .arg(last_message);
        for pair in self.overrides(space) {
            command.arg("-c").arg(pair);
        }
        command.arg("--").arg(prompt).stdin(Stdio::null());
        command
    }
}

/// The name of the MCP server a run attaches `tenawa mcp` under:
/// `tenawa_run_` and the id of the test space (letters and digits). It is
/// the run's alone, so no table of the owner's `config.toml` lies under the
/// run's own (a `-c` table is laid over a table of the same name, and what
/// of the lower one stays is not known). In particular it is not `tenawa`:
/// a server of that name in the owner's file is switched off like any other.
fn own_server(space: &EngineSpace) -> String {
    let id: String = space.session().chars().filter(char::is_ascii_alphanumeric).collect();
    assert!(!id.is_empty(), "the test space has no id");
    format!("tenawa_run_{id}")
}

/// The variables the run's own server is started with: those of the test
/// space, and the engine socket of the space named outright. `tenawa mcp`
/// reaches the service through the inside channel in `TENAWA_DATA_DIR`
/// (among the space's variables), and it is the service that holds the
/// engine; `HC_SOCKET` is what the parts of tenawa that look for the engine
/// themselves take before everything else. Both are named here, so neither
/// is left to a value from anywhere else.
fn server_env(space: &EngineSpace) -> BTreeMap<String, String> {
    let mut env = space.env();
    env.insert("HC_SOCKET".to_string(), space.socket_path().display().to_string());
    env
}

/// The features in the text `codex features list` prints, each with whether
/// it is on: a line is the name, the stage (one or two words) and `true` or
/// `false`.
fn feature_states(listing: &str) -> BTreeMap<String, bool> {
    listing
        .lines()
        .filter_map(|line| {
            let mut words = line.split_whitespace();
            let name = words.next()?;
            let state = words.last()?.parse::<bool>().ok()?;
            Some((name.to_string(), state))
        })
        .collect()
}

/// `/usr/bin/env -i <variables> <program>`: what starts `program` with these
/// variables and no other, whatever the environment of the one that runs it.
fn clean_start(env: &BTreeMap<String, String>, program: &Path) -> Vec<String> {
    let mut argv: Vec<String> = vec!["/usr/bin/env".into(), "-i".into()];
    argv.extend(env.iter().map(|(key, value)| format!("{key}={value}")));
    argv.push(program.display().to_string());
    argv
}

/// The name of the definition file the interactive Codex is started by.
const CODEX_DEFINITION: &str = "codex-directed";

/// A user definition (in the space's tenawa config folder) that is the
/// built-in `codex` one with the whole of [`Codex::interactive_command`] as
/// its `command` (`start_session` takes 20 extra arguments at most, and the
/// run needs more). The program is still `codex`, so the session is known
/// as the built-in `codex`'s.
fn install_codex_definition(space: &EngineSpace, command: &[String]) {
    let command: Vec<String> = command.iter().map(|word| toml_text(word)).collect();
    let text = format!(
        "name = \"{CODEX_DEFINITION}\"\nprograms = [\"codex\"]\ninterpreters = [\"node\"]\n\
         command = [{}]\nprompt_args = [\"--\", \"{{prompt}}\"]\n",
        command.join(", ")
    );
    let agents = space.config_dir().join("agents");
    fs::create_dir_all(&agents).unwrap();
    fs::write(agents.join(format!("{CODEX_DEFINITION}.toml")), text).unwrap();
}

/// A TOML basic string.
fn toml_text(text: &str) -> String {
    let mut out = String::from("\"");
    for c in text.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            c if c.is_control() => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

/// A TOML key: bare when it can be, else quoted.
fn toml_key(key: &str) -> String {
    if !key.is_empty() && key.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-') {
        key.to_string()
    } else {
        toml_text(key)
    }
}

/// What one run of Codex left.
struct Ran {
    status: Option<i32>,
    last_message: String,
    events: Vec<Value>,
    stderr: String,
}

/// A process group of a run's own. Its leader is a process that does
/// nothing (`cat`, waiting on a pipe this test holds), so the number of the
/// group stays taken until [`Group::stop`] has signalled it: a group whose
/// leader was the run itself would be signalled after the run was reaped,
/// when its number may already be another group's.
struct Group {
    keeper: std::process::Child,
}

impl Group {
    fn start() -> Group {
        use std::os::unix::process::CommandExt;
        let keeper = Command::new("/bin/cat")
            .env_clear()
            .process_group(0)
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        Group { keeper }
    }

    fn id(&self) -> u32 {
        self.keeper.id()
    }

    /// Stop every process of the group: what Codex started goes with it.
    fn stop(&mut self) {
        let _ = Command::new("/bin/kill")
            .args(["-KILL", "--", &format!("-{}", self.id())])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
    }
}

impl Drop for Group {
    /// The keeper ends (its pipe closes, or it was stopped) and is reaped.
    fn drop(&mut self) {
        drop(self.keeper.stdin.take());
        let _ = self.keeper.wait();
    }
}

/// Run `command` to its end within `limit`, its standard output and error in
/// files of the space. It runs in a process group of its own ([`Group`]),
/// and the group is stopped when the command ends or runs out of time, so no
/// process Codex started stays behind. When it does not end in time the test
/// fails.
fn run_to_end(space: &EngineSpace, label: &str, mut command: Command, limit: Duration, last: &Path) -> Ran {
    use std::os::unix::process::CommandExt;
    let out = space.root().join(format!("{label}.out"));
    let err = space.root().join(format!("{label}.err"));
    let mut group = Group::start();
    let mut child = command
        .process_group(i32::try_from(group.id()).unwrap())
        .stdout(fs::File::create(&out).unwrap())
        .stderr(fs::File::create(&err).unwrap())
        .spawn()
        .unwrap();
    let started = Instant::now();
    let status = loop {
        if let Some(status) = child.try_wait().unwrap() {
            group.stop();
            break status.code();
        }
        if started.elapsed() > limit {
            group.stop();
            let _ = child.wait();
            panic!(
                "{label} did not end within {limit:?}; its error output so far:\n{}",
                mask(&fs::read_to_string(&err).unwrap_or_default())
            );
        }
        std::thread::sleep(Duration::from_millis(100));
    };
    let events = fs::read_to_string(&out)
        .unwrap_or_default()
        .lines()
        .filter_map(|line| serde_json::from_str::<Value>(line).ok())
        .collect();
    Ran {
        status,
        last_message: fs::read_to_string(last).unwrap_or_default(),
        events,
        stderr: fs::read_to_string(&err).unwrap_or_default(),
    }
}

/// The longest line that is shown.
const SHOWN_LINE: usize = 300;

/// Text that may be shown: what names the owner (the real home folder, the
/// account name, the Codex home), lines that could carry an account (an
/// address, a token), and long runs of letters and digits that look like a
/// credential are replaced, and lines are cut.
fn mask(text: &str) -> String {
    let mut owner: Vec<String> = ["HOME", "USER", "LOGNAME", "TENAWA_REAL_AGENTS_CODEX_HOME"]
        .iter()
        .filter_map(|name| std::env::var(name).ok())
        .filter(|value| value.len() >= 3)
        .collect();
    owner.sort_by_key(|value| std::cmp::Reverse(value.len()));
    mask_with(text, &owner)
}

fn mask_with(text: &str, owner: &[String]) -> String {
    text.lines()
        .map(|line| {
            let mut line = line.to_string();
            for name in owner {
                line = line.replace(name.as_str(), "[owner]");
            }
            let lower = line.to_lowercase();
            if line.contains('@')
                || lower.contains("token")
                || lower.contains("account")
                || lower.contains("email")
            {
                return "[masked line]".to_string();
            }
            let line = mask_long_words(&line);
            if line.chars().count() > SHOWN_LINE {
                format!("{}[cut]", line.chars().take(SHOWN_LINE).collect::<String>())
            } else {
                line
            }
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// Runs of 24 or more letters, digits, `_` and `-` that hold both a letter
/// and a digit are replaced (paths and names of the test space are shorter).
fn mask_long_words(line: &str) -> String {
    let mut out = String::new();
    let mut word = String::new();
    let flush = |word: &mut String, out: &mut String| {
        let mixed = word.chars().any(|c| c.is_ascii_digit()) && word.chars().any(|c| c.is_ascii_alphabetic());
        if word.chars().count() >= 24 && mixed {
            out.push_str("[long-word]");
        } else {
            out.push_str(word);
        }
        word.clear();
    };
    for c in line.chars() {
        if c.is_ascii_alphanumeric() || c == '_' || c == '-' {
            word.push(c);
        } else {
            flush(&mut word, &mut out);
            out.push(c);
        }
    }
    flush(&mut word, &mut out);
    out
}

/// Show what a run did, in the test's output: the exit code, which tool
/// calls the events say were made (the kinds and the names only, never
/// their arguments or results), the final message, the end of the error
/// output. (Showing it is its job: the owner reads these lines in
/// `--nocapture` output.)
#[allow(clippy::print_stderr)]
fn report(label: &str, ran: &Ran) {
    eprintln!("---- {label}: exit code {:?}", ran.status);
    for event in &ran.events {
        let kind = event["type"].as_str().unwrap_or("?");
        let item = &event["item"];
        if item["type"] == "mcp_tool_call" {
            eprintln!(
                "event: {kind} tool call {}/{} {}",
                item["server"].as_str().unwrap_or("?"),
                item["tool"].as_str().unwrap_or("?"),
                item["status"].as_str().unwrap_or("?")
            );
        } else {
            eprintln!("event: {kind}");
        }
    }
    eprintln!("---- {label}: final message\n{}\n---- end of final message", mask(ran.last_message.trim()));
    let lines: Vec<&str> = ran.stderr.lines().collect();
    let tail: Vec<&str> = lines.iter().rev().take(25).rev().copied().collect();
    eprintln!("---- {label}: last lines of the error output\n{}", mask(&tail.join("\n")));
}

// ---------------------------------------------------------------------------
// The harness tests (no real agent)

/// The message `check` fails with, or `None` when it does not fail.
fn failure_of(check: impl FnOnce()) -> Option<String> {
    let caught = std::panic::catch_unwind(std::panic::AssertUnwindSafe(check)).err()?;
    let message = caught
        .downcast_ref::<String>()
        .cloned()
        .or_else(|| caught.downcast_ref::<&str>().map(ToString::to_string))
        .unwrap_or_default();
    Some(message)
}

/// Whether `check` fails (panics).
fn fails(check: impl FnOnce()) -> bool {
    failure_of(check).is_some()
}

/// Assert that `check` fails, and with this reason.
fn assert_fails_because(reason: &str, check: impl FnOnce()) {
    let message = failure_of(check).unwrap_or_else(|| panic!("the check did not fail (it should: {reason})"));
    assert!(message.contains(reason), "the check failed, but not because of `{reason}`: {message}");
}

#[test]
fn only_the_variable_naming_the_agent_opens_a_real_run() {
    assert!(!gate_names(None, "codex"));
    assert!(!gate_names(Some(""), "codex"));
    assert!(!gate_names(Some("1"), "codex"));
    assert!(!gate_names(Some("all"), "codex"));
    assert!(!gate_names(Some("claude"), "codex"));
    assert!(!gate_names(Some("codex-extra"), "codex"));
    assert!(gate_names(Some("codex"), "codex"));
    assert!(gate_names(Some("claude, codex"), "codex"));
}

#[test]
fn a_real_run_is_refused_when_the_variable_does_not_name_it() {
    // The check every real run starts with. (Run under a gate that names
    // `codex` this would pass; the variable is read from the environment of
    // the test process, so the check is made on a name that no one sets.)
    assert!(fails(|| require_real_run("an-agent-nobody-allows")), "a real run was not refused");
}

/// A program that says it is this version of Codex and writes down that it
/// was asked, with the environment it was asked in.
fn write_program_that_says_its_version(path: &Path, version: &str) {
    write_executable(
        path,
        &format!(
            "#!/bin/sh\nenv > \"$0.env.part\" && mv \"$0.env.part\" \"$0.env\"\n\
             [ \"$1\" = --version ] && echo '{version}'\n"
        ),
    );
}

/// The variables of a test process that names this Codex program.
fn settings_naming(program: &Path) -> impl Fn(&str) -> Option<String> {
    let program = program.display().to_string();
    move |name: &str| match name {
        "TENAWA_REAL_AGENTS_CODEX_PROGRAM" => Some(program.clone()),
        "HOME" => Some("/a-home".to_string()),
        _ => None,
    }
}

#[test]
fn nothing_that_builds_a_real_codex_is_reachable_without_the_gate() {
    // `from_env` is `resolve` with the variables of the test process; the
    // gate is its first step: the program is not even asked its version.
    let space = EngineSpace::new().unwrap();
    let program = space.root().join("a-codex");
    write_program_that_says_its_version(&program, CONFIRMED_CODEX);
    for value in [None, Some(""), Some("1"), Some("claude")] {
        assert_fails_because("refusing to start a real codex", || {
            Codex::resolve(value, &settings_naming(&program), &space);
        });
    }
    assert!(!space.root().join("a-codex.env").exists(), "the program was started behind a closed gate");
    // The refusal says what a run does on the owner's side.
    let refusal = failure_of(|| require_real_run_with(None, "codex")).unwrap();
    for said in ["costs money", "the owner's login", "global instructions file"] {
        assert!(refusal.contains(said), "the refusal does not say `{said}`: {refusal}");
    }
}

#[test]
fn a_codex_of_another_version_than_the_confirmed_one_is_refused() {
    let space = EngineSpace::new().unwrap();
    let other = space.root().join("other-codex");
    write_program_that_says_its_version(&other, "codex-cli 0.172.0");
    assert_fails_because("were confirmed for `codex-cli 0.171.0` only", || {
        Codex::resolve(Some("codex"), &settings_naming(&other), &space);
    });
    // A program that says nothing is no confirmed Codex either.
    let silent = space.root().join("silent-codex");
    write_executable(&silent, "#!/bin/sh\nexit 0\n");
    assert_fails_because("were confirmed for", || {
        Codex::resolve(Some("codex"), &settings_naming(&silent), &space);
    });

    // The confirmed one is taken, with the settings a test process gives by
    // default: effort `low`, 300 s, the login in `~/.codex`.
    let confirmed = space.root().join("confirmed-codex");
    write_program_that_says_its_version(&confirmed, CONFIRMED_CODEX);
    let codex = Codex::resolve(Some("codex"), &settings_naming(&confirmed), &space);
    assert_eq!(codex.program, confirmed);
    assert_eq!(
        (codex.effort.as_str(), codex.model.as_deref(), codex.limit),
        ("low", None, Duration::from_secs(300))
    );
    assert_eq!(codex.home, Path::new("/a-home/.codex"));
    // The version was asked with a home and a Codex home inside the space,
    // not with the login's.
    let env_text = fs::read_to_string(space.root().join("confirmed-codex.env")).unwrap();
    let got: BTreeMap<&str, &str> = env_text.lines().filter_map(|line| line.split_once('=')).collect();
    assert!(Path::new(got["HOME"]).starts_with(space.root()), "{}", got["HOME"]);
    assert!(Path::new(got["CODEX_HOME"]).starts_with(space.root()), "{}", got["CODEX_HOME"]);
    assert_eq!(got["PATH"], run_path(&space));
    assert!(!env_text.contains("/a-home"), "the login's home was given to a call that is no run");
    let real_home = std::env::var("HOME").unwrap();
    assert!(!env_text.contains(&real_home), "the real home folder is in the environment");
}

/// A `config.toml` nobody owns: it switches features on and off, sets things
/// the run has an override for and things it has none for, and every value
/// that could be a secret holds the word `secret`.
const SYNTHETIC_CONFIG: &str = r#"
notify = ["/somewhere/notify-me", "sk-secret-1234567890abcdef"]
service_tier = "a-secret-tier"
model = "a-secret-model"
"a key that is no plain word = sk-secret-in-a-name" = 1

[features]
rogue_feature = true
kept_feature = true
goals = false

[shell_environment_policy]
inherit = "core"
set = { API_KEY = "sk-secret-abcdef0123456789" }

[mcp_servers.mail]
command = "a-secret-server"

[history]
persistence = "save-all"
"#;

/// A Codex home in the space with this `config.toml` (none when `None`).
fn synthetic_codex_home(space: &EngineSpace, config: Option<&str>) -> PathBuf {
    let home = space.root().join("codex-home");
    fs::create_dir_all(&home).unwrap();
    if let Some(config) = config {
        fs::write(home.join("config.toml"), config).unwrap();
    }
    home
}

/// The variables of a test process whose Codex home is `home`, with this
/// answer to the second opt-in.
fn owner_settings(home: &Path, answer: Option<&str>) -> impl Fn(&str) -> Option<String> {
    let home = home.display().to_string();
    let answer = answer.map(str::to_string);
    move |name: &str| match name {
        "TENAWA_REAL_AGENTS_CODEX_HOME" => Some(home.clone()),
        OWNER_HOME_VAR => answer.clone(),
        _ => None,
    }
}

/// The second opt-in, given for this Codex home.
fn access_to(home: &Path) -> OwnerHomeAccess {
    OwnerHomeAccess::ask(&owner_settings(home, Some(OWNER_HOME_ANSWER)), &LEFT_ON, &read_owner_config)
        .unwrap()
}

/// The part of a notice between two of its phrases.
fn part<'a>(notice: &'a str, from: &str, to: &str) -> &'a str {
    let start = notice.find(from).unwrap_or_else(|| panic!("no `{from}` in: {notice}")) + from.len();
    let length = notice[start..].find(to).unwrap_or_else(|| panic!("no `{to}` in: {notice}"));
    &notice[start..start + length]
}

#[test]
fn the_interactive_run_is_refused_without_the_second_opt_in_and_says_what_it_reads_and_leaves() {
    let space = EngineSpace::new().unwrap();
    let home = synthetic_codex_home(&space, Some(SYNTHETIC_CONFIG));
    for value in [None, Some(""), Some("1"), Some("true"), Some("YES"), Some("yes please"), Some("Show")] {
        let refusal = OwnerHomeAccess::ask(&owner_settings(&home, value), &LEFT_ON, &read_owner_config)
            .err()
            .unwrap_or_else(|| panic!("{value:?} was accepted"));
        assert!(refusal.starts_with("refusing to start an interactive Codex."), "{refusal}");
        // It says what the run reads and leaves, what is closed, what may
        // still apply (by kind: nothing was read) and what is unknown, and
        // how to see the list for the configuration as it is.
        for said in [
            "READS",
            "LEAVES",
            "CLOSED",
            "MAY STILL APPLY",
            "-s read-only, -a never, --no-daemon",
            "opened nothing in that folder",
            "a service tier",
            "the environment of the shells",
            "UNKNOWN",
            "the login",
            "config.toml",
            "codex mcp list",
            "codex features list",
            "AGENTS.md",
            "IS loaded",
            "rules files",
            "skill folders",
            "sessions/",
            "installation_id",
            "was not observed in a real run",
            "reports its state to the engine",
        ] {
            assert!(refusal.contains(said), "the refusal does not say `{said}`: {refusal}");
        }
        assert!(refusal.contains(&format!("{OWNER_HOME_VAR}={OWNER_HOME_SHOW}")), "{refusal}");
        assert!(refusal.contains(&format!("{OWNER_HOME_VAR}={OWNER_HOME_ANSWER}")), "{refusal}");
        // Every feature of the fixed list is named as switched off.
        for feature in OFF_FEATURES {
            assert!(part(&refusal, "CLOSED", "MAY STILL APPLY").contains(feature), "{feature}: {refusal}");
        }
    }
    // The variable of the first gate does not open it.
    assert!(OWNER_HOME_VAR != GATE);
}

/// A reader of a Codex home's `config.toml` that counts how often it is asked.
fn counting(calls: &std::cell::Cell<usize>) -> impl Fn(&Path) -> OwnerConfig + '_ {
    move |home: &Path| {
        calls.set(calls.get() + 1);
        read_owner_config(home)
    }
}

#[test]
fn nothing_of_the_owners_codex_home_is_read_without_the_second_variable() {
    let space = EngineSpace::new().unwrap();
    let home = synthetic_codex_home(&space, Some(SYNTHETIC_CONFIG));
    let calls = std::cell::Cell::new(0);
    let mut refusals = Vec::new();
    for value in [None, Some(""), Some("no")] {
        // The Codex home is not even looked up: these variables name none.
        let nowhere = move |name: &str| (name == OWNER_HOME_VAR).then(|| value.map(str::to_string)).flatten();
        refusals.push(OwnerHomeAccess::ask(&nowhere, &LEFT_ON, &counting(&calls)).err().unwrap());
        refusals.push(
            OwnerHomeAccess::ask(&owner_settings(&home, value), &LEFT_ON, &counting(&calls)).err().unwrap(),
        );
    }
    assert_eq!(calls.get(), 0, "the configuration was read for a run nobody accepted");
    // The text is the same whatever the folder holds: a configuration, one
    // that cannot be read, none at all.
    let unreadable = EngineSpace::new().unwrap();
    let folder = synthetic_codex_home(&unreadable, None);
    fs::create_dir(folder.join("config.toml")).unwrap();
    refusals.push(
        OwnerHomeAccess::ask(&owner_settings(&folder, None), &LEFT_ON, &read_owner_config).err().unwrap(),
    );
    for refusal in &refusals {
        assert_eq!(refusal, &plain_refusal());
    }
    // Nothing of that configuration is in it.
    for of_the_file in ["rogue_feature", "kept_feature", "goals", "secret"] {
        assert!(!plain_refusal().contains(of_the_file), "`{of_the_file}` is in the fixed text");
    }
}

#[test]
fn the_value_show_reads_the_names_of_the_owners_keys_and_starts_nothing() {
    let space = EngineSpace::new().unwrap();
    let home = synthetic_codex_home(&space, Some(SYNTHETIC_CONFIG));
    let calls = std::cell::Cell::new(0);
    let shown =
        OwnerHomeAccess::ask(&owner_settings(&home, Some(OWNER_HOME_SHOW)), &LEFT_ON, &counting(&calls))
            .err()
            .expect("`show` was taken for the acceptance of a run");
    assert_eq!(calls.get(), 1);
    assert!(shown.starts_with("not starting an interactive Codex"), "{shown}");
    // What is shown is the notice for what that file holds, not the fixed
    // text and not the notice for a folder without one.
    let notice = owner_home_notice(&read_owner_config(&home), &LEFT_ON, false);
    assert!(shown.contains(&notice), "{shown}");
    assert_ne!(notice, owner_home_notice(&OwnerConfig::Missing, &LEFT_ON, false));
    assert!(shown.contains(&format!("To run, set {OWNER_HOME_VAR}={OWNER_HOME_ANSWER}")), "{shown}");
}

#[test]
fn the_value_yes_reads_the_names_of_the_owners_keys_and_gives_access_with_the_notice() {
    let space = EngineSpace::new().unwrap();
    let home = synthetic_codex_home(&space, Some(SYNTHETIC_CONFIG));
    let calls = std::cell::Cell::new(0);
    let access =
        OwnerHomeAccess::ask(&owner_settings(&home, Some(OWNER_HOME_ANSWER)), &LEFT_ON, &counting(&calls))
            .unwrap();
    assert_eq!(calls.get(), 1);
    // The notice the run prints first is the one `show` gives: the notice
    // for what that file holds, not the one for a folder without one.
    assert_eq!(access.notice, owner_home_notice(&read_owner_config(&home), &LEFT_ON, false));
    assert_ne!(access.notice, owner_home_notice(&OwnerConfig::Missing, &LEFT_ON, false));
}

#[test]
fn only_names_are_taken_from_the_owners_configuration() {
    let names = config_names(SYNTHETIC_CONFIG).unwrap();
    assert_eq!(
        names,
        ConfigNames {
            keys: [
                "features",
                "history",
                "mcp_servers",
                "model",
                "notify",
                "service_tier",
                "shell_environment_policy"
            ]
            .map(String::from)
            .to_vec(),
            features_on: vec!["kept_feature".to_string(), "rogue_feature".to_string()],
            features_off: vec!["goals".to_string()],
            // The key that is no plain word is counted, not repeated.
            unnamed: 1,
            server_named_tenawa: false,
        }
    );
    assert!(!format!("{names:?}").contains("secret"), "a value was taken: {names:?}");
    // A feature that is neither on nor off, and one with no plain name, are counted.
    let odd = config_names("[features]\nodd = \"sk-secret\"\n\"a b\" = true\nfine = true\n").unwrap();
    assert_eq!((odd.features_on, odd.unnamed), (vec!["fine".to_string()], 2));
    // A name that is shaped like a credential (a key pasted where a name
    // belongs) is counted and not repeated, among the keys and among the
    // features; the names of Codex's own keys and features are repeated.
    let pasted = config_names(
        "sk-proj-a1b2c3d4e5f6g7h8 = 1
ghp_16c7e42f292c6912e7710c838347ae178b4a = 1
AKIAIOSFODNNEXAMPLE = 1
abcdefghijklmnopqrstuvwxyz = 1
         model_auto_compact_token_limit = 1
model_reasoning_effort = \"low\"
         [features]
3f2a9c1e-7b4d-4e8a-9c2f-1a2b3c4d5e6f = true
multi_agent_v2 = true
guardianv2 = true
",
    )
    .unwrap();
    assert_eq!(pasted.keys, ["features", "model_auto_compact_token_limit", "model_reasoning_effort"]);
    assert_eq!(pasted.features_on, ["guardianv2", "multi_agent_v2"]);
    // (The fourth key is 26 lower-case letters with no digit: only the rule
    // about long words keeps it back.)
    assert_eq!(pasted.unnamed, 5);
    // A text that is no TOML gives nothing: the parser's message, which
    // quotes the text, is not passed on.
    assert_eq!(config_names("service_tier = \"sk-secret-unclosed\nnotify = ["), None);

    let space = EngineSpace::new().unwrap();
    assert_eq!(read_owner_config(&synthetic_codex_home(&space, None)), OwnerConfig::Missing);
    let home = synthetic_codex_home(&space, Some("this is = no toml [ sk-secret"));
    assert_eq!(read_owner_config(&home), OwnerConfig::Unreadable);
    let home = synthetic_codex_home(&space, Some("service_tier = \"x\"\n"));
    assert!(matches!(read_owner_config(&home), OwnerConfig::Named(names) if names.keys == ["service_tier"]));
}

/// A `config.toml` nobody owns that sets what the interactive command
/// overrides and what nothing of the run touches (the test adds the
/// settings of two features the run always switches off). Every name in it
/// is a plain word.
const OVERRIDDEN_AND_NOT: &str = r#"
sandbox_mode = "danger-full-access"
approval_policy = "on-request"
model_instructions_file = "/somewhere/instructions.md"
service_tier = "a-tier"
model = "a-model"
model_reasoning_effort = "high"
notify = ["/somewhere/notify-me"]
allow_login_shell = true
sqlite_home = "/somewhere/state"
log_dir = "/somewhere/log"

[features]
rogue_feature = true
kept_feature = true

[rogue_feature]
depth = 3

[kept_feature]
depth = 3

[shell_environment_policy]
inherit = "all"

[history]
persistence = "save-all"
"#;

#[test]
fn a_key_the_interactive_command_overrides_is_never_said_to_still_apply() {
    // The settings of two features the run always switches off, whichever
    // the list holds: its first and its last.
    let mut of_off_features = [OFF_FEATURES[0], OFF_FEATURES[OFF_FEATURES.len() - 1]];
    of_off_features.sort_unstable();
    let text =
        format!("{OVERRIDDEN_AND_NOT}\n[{}]\n\n[{}.something]\n", of_off_features[0], of_off_features[1]);
    let config = OwnerConfig::Named(config_names(&text).unwrap());
    let allow = [("kept_feature", "the run could not do without it")];
    let notice = owner_home_notice(&config, &allow, false);

    // What the command puts its own value in place of, each with the flag
    // or the pair that does it: the two flags, and the `-c` pairs that
    // replace a key as a whole.
    assert_eq!(
        part(&notice, "each by what is named: ", ". Settings of features this run switches off"),
        "allow_login_shell (-c allow_login_shell=false); approval_policy (the flag -a never); \
         log_dir (-c log_dir: a folder of the test space); \
         model_reasoning_effort (-c model_reasoning_effort: the effort of the run); \
         notify (-c notify: a program that does nothing); sandbox_mode (the flag -s read-only); \
         sqlite_home (-c sqlite_home: a folder of the test space)"
    );
    // The settings of the features the run always switches off: said to be
    // switched off, as the paragraph of what is closed says of the features
    // (that it names every one of them is checked with the refusal).
    assert_eq!(
        part(&notice, "was not observed): ", ". Settings named like a feature"),
        of_off_features.join(", ")
    );
    // The settings of a feature the file switches on go with that feature
    // (but not those of a feature that is left on by name: they apply).
    assert_eq!(part(&notice, "(see the features): ", ".\nSTILL APPLIES"), "rogue_feature");
    // What nothing of the run touches, and only that, still applies.
    let applies = part(&notice, "was not looked at: ", ". Of these tables");
    assert_eq!(
        applies,
        "kept_feature, model, model_instructions_file, service_tier, shell_environment_policy"
    );
    // With a model named for the run, `model` is overridden too.
    let with_model = owner_home_notice(&config, &allow, true);
    assert!(
        part(&with_model, "each by what is named: ", ". Settings of features this run switches off")
            .contains("model (-c model: the model named for the run); "),
        "{with_model}"
    );
    assert_eq!(
        part(&with_model, "was not looked at: ", ". Of these tables"),
        "kept_feature, model_instructions_file, service_tier, shell_environment_policy"
    );

    // And the tables of this file agree with what the run is really given:
    // the top-level key of every `-c` pair is overridden as a whole (a pair
    // that sets the key itself) or in part (a pair that sets a key inside
    // it). (The flags of the command are the table of the flags itself.)
    let space = EngineSpace::new().unwrap();
    let home = synthetic_codex_home(&space, None);
    let codex = Codex::stand_in(Path::new("/bin/echo"), &home);
    let features = BTreeSet::from(["rogue_feature".to_string()]);
    let pairs = codex.interactive_pairs(&space, &space.home().join("work"), &features, &["mail".to_string()]);
    let nothing = ConfigNames::default();
    for pair in &pairs {
        let path = pair.split('=').next().unwrap();
        let top = path.split('.').next().unwrap();
        let fate = fate_of(top, &nothing, &[], true);
        if path == top {
            assert!(
                matches!(fate, Fate::Overridden(_)),
                "`{top}` is set by the run and said to be: {fate:?}"
            );
        } else {
            assert!(
                matches!(fate, Fate::Partly(_)),
                "`{top}` is set in part by the run and said to be: {fate:?}"
            );
        }
    }
    for (flag, value, key) in RUN_FLAGS {
        assert_eq!(fate_of(key, &nothing, &[], false), Fate::Overridden(format!("the flag {flag} {value}")));
    }
}

#[test]
fn the_notice_names_what_of_the_owners_configuration_still_applies_to_the_run() {
    // Names as `config_names` gives them (the lists of the keys the command
    // overrides have a test of their own).
    let words = |names: &[&str]| names.iter().map(ToString::to_string).collect::<Vec<_>>();
    let config = OwnerConfig::Named(ConfigNames {
        keys: words(&["features", "history", "mcp_servers", "service_tier"]),
        features_on: words(&["kept_feature", "rogue_feature"]),
        features_off: words(&["goals"]),
        unnamed: 1,
        server_named_tenawa: false,
    });
    let allow = [("kept_feature", "the run could not do without it")];
    let notice = owner_home_notice(&config, &allow, false);

    // The tables of which only particular keys are overridden: each one
    // the file has, with what the run overrides in it, and no other. (Which
    // tables those are is checked against the run's own pairs elsewhere.)
    let tables = part(&notice, "the rest applies: ", ".\nFEATURES");
    let ConfigNames { keys, .. } = match &config {
        OwnerConfig::Named(names) => names,
        _ => unreachable!(),
    };
    let expected: Vec<String> = keys
        .iter()
        .filter_map(|key| PARTLY_OVERRIDDEN.iter().find(|(table, _)| table == key))
        .map(|(table, what)| format!("{table} ({what})"))
        .collect();
    assert!(expected.len() >= 2, "{expected:?}");
    assert_eq!(tables, expected.join("; "));
    // The features the file switches on: named, with what the run does
    // about them (it does not claim to switch off one that is on in any
    // Codex); the one left on, with the reason; the ones off already.
    assert_eq!(part(&notice, "that are not left on by name: ", ". The run switches off"), "rogue_feature");
    assert!(
        notice.contains("each of them that is off in a Codex with no configuration")
            && notice.contains("one that is on in any Codex stays on"),
        "{notice}"
    );
    assert_eq!(
        part(&notice, "LEFT ON by name: ", ". Features it switches off"),
        "kept_feature (the run could not do without it)"
    );
    assert!(notice.contains("Features it switches off stay off: goals."), "{notice}");
    // With nothing left on by name, every feature it switches on is named.
    let none_left = owner_home_notice(&config, &[], false);
    assert_eq!(
        part(&none_left, "that are not left on by name: ", ". The run switches off"),
        "kept_feature, rogue_feature"
    );
    assert_eq!(part(&none_left, "LEFT ON by name: ", ". Features it switches off"), "none");
    // What is counted and not repeated is said to be unknown.
    assert!(notice.contains("1 of its names are no plain words or are shaped like a credential"), "{notice}");

    // No file: nothing of it applies. A file that cannot be read: unknown.
    let missing = owner_home_notice(&OwnerConfig::Missing, &[], false);
    assert!(missing.contains("nothing applies, there is no config.toml in that folder"), "{missing}");
    let unreadable = owner_home_notice(&OwnerConfig::Unreadable, &[], false);
    assert!(unreadable.contains("OF THE OWNER'S config.toml, as it is today: UNKNOWN"), "{unreadable}");
    assert!(unreadable.contains("it does not start the run"), "{unreadable}");
}

#[test]
fn a_configuration_that_cannot_be_read_is_refused_whatever_the_answer() {
    // (Here it cannot be read because it is a folder. A file that is no
    // TOML is `Unreadable` too: `only_names_are_taken_from_the_owners_configuration`.)
    let space = EngineSpace::new().unwrap();
    let home = synthetic_codex_home(&space, None);
    fs::create_dir(home.join("config.toml")).unwrap();
    assert_eq!(read_owner_config(&home), OwnerConfig::Unreadable);
    let refusal =
        OwnerHomeAccess::ask(&owner_settings(&home, Some(OWNER_HOME_ANSWER)), &LEFT_ON, &read_owner_config)
            .err()
            .expect("a run was accepted although nobody can say what would apply to it");
    // (What the notice says of such a file: the test of the notice.)
    assert!(refusal.starts_with("refusing to start an interactive Codex."), "{refusal}");
    // With no file at all there is nothing unknown about it.
    let other = EngineSpace::new().unwrap();
    let home = synthetic_codex_home(&other, None);
    assert!(
        OwnerHomeAccess::ask(&owner_settings(&home, Some(OWNER_HOME_ANSWER)), &LEFT_ON, &read_owner_config)
            .is_ok()
    );
}

/// A program that is no Codex and answers `mcp list --json` and `features
/// list` like a Codex. It lists the servers the `config.toml` of its Codex
/// home defines (each `[mcp_servers.<name>]` line), all enabled. Features: in a home with no `config.toml` every feature has its
/// default, in one that has the file the owner's configuration has switched
/// three on (one of them from somewhere else than
/// the `[features]` table of [`SYNTHETIC_CONFIG`]) and the ones this file
/// always switches off are off there. A `features.<name>=false` among the
/// arguments switches that feature off. The feature named in the file
/// `<program>.stubborn` is on in the owner's home whatever the arguments say.
/// Every call is written down.
const FEATURES_FAKE: &str = r#"#!/bin/sh
printf '%s|%s\n' "$CODEX_HOME" "$*" >> "$0.calls"
case "$1 $2" in
  "mcp list")
    sep=
    printf '['
    for name in $(sed -n 's/^\[mcp_servers\.\([A-Za-z0-9_-]*\)\]$/\1/p' "$CODEX_HOME/config.toml" 2>/dev/null); do
      printf '%s{"name": "%s", "enabled": true}' "$sep" "$name"
      sep=', '
    done
    printf ']\n'
    exit 0 ;;
  "features list") ;;
  *) exit 64 ;;
esac
off=" "
for arg in "$@"; do
  case "$arg" in features.*=false) name=${arg#features.}; off="$off${name%=false} " ;; esac
done
owner=no
[ -e "$CODEX_HOME/config.toml" ] && owner=yes
stubborn=$(cat "$0.stubborn" 2>/dev/null)
row() {
  state=$2
  [ "$owner" = yes ] && state=$3
  case "$off" in *" $1 "*) state=false ;; esac
  [ "$owner" = yes ] && [ "$1" = "$stubborn" ] && state=true
  printf '%-28s under development  %s\n' "$1" "$state"
}
for fixed in plugins apps hooks memories multi_agent multi_agent_v2 computer_use browser_use shell_snapshot daemon_auto_start; do
  row "$fixed" true false
done
row shell_tool true true
row quiet_feature false false
row rogue_feature false true
row sneaky_feature false true
row kept_feature false true
"#;

/// A `config.toml` nobody owns with a server named like this product, whose
/// table points at an engine that is not the test space's.
const CONFIG_WITH_A_TENAWA_SERVER: &str = r#"
[mcp_servers.tenawa]
command = "/somewhere/else/tenawa"
args = ["mcp"]
env = { HC_SOCKET = "/somewhere/else", HC_SESSION = "default" }

[mcp_servers.mail]
command = "a-server"
"#;

#[test]
fn a_server_named_tenawa_in_the_owners_configuration_is_switched_off_and_not_built_upon() {
    let space = EngineSpace::new().unwrap();
    let program = space.root().join("featured-codex");
    write_executable(&program, FEATURES_FAKE);
    let home = synthetic_codex_home(&space, Some(CONFIG_WITH_A_TENAWA_SERVER));
    let codex = Codex::stand_in(&program, &home);

    // The server of that name is among those to switch off, like the other
    // one (every name of that list gets its `enabled=false`: the test of
    // the pairs).
    let servers = codex.other_servers(&access_to(&home), &space);
    assert_eq!(servers, ["tenawa", "mail"]);
    let pairs = codex.interactive_pairs(&space, &space.home().join("work"), &BTreeSet::new(), &servers);
    // And the switch is all the run says about the table `mcp_servers.tenawa`:
    // nothing of the run is laid over it.
    let about_it =
        |pair: &&String| pair.starts_with("mcp_servers.tenawa.") || pair.starts_with("mcp_servers.tenawa=");
    for pair in pairs.iter().filter(about_it) {
        assert_eq!(pair, "mcp_servers.tenawa.enabled=false");
    }

    // The run's own server has a name of the run's own: `tenawa_run_` and
    // the id of the space, letters, digits and `_` only.
    let own = own_server(&space);
    assert!(own != "tenawa" && own.starts_with("tenawa_run_") && own.len() > "tenawa_run_".len(), "{own}");
    assert!(own.chars().all(|c| c.is_ascii_alphanumeric() || c == '_'), "{own}");
    assert_ne!(own, own_server(&EngineSpace::new().unwrap()), "two spaces share the name");
    // Its table is one pair, and the environment in it names the engine
    // socket of the space outright: nothing of that file is in it.
    let own_pairs: Vec<&String> =
        pairs.iter().filter(|pair| pair.starts_with(&format!("mcp_servers.{own}"))).collect();
    assert_eq!(own_pairs.len(), 1, "{own_pairs:?}");
    let table: toml::Table = own_pairs[0].parse().unwrap();
    let env = table["mcp_servers"][own.as_str()]["env"].as_table().unwrap();
    assert_eq!(env["HC_SOCKET"].as_str(), space.socket_path().to_str());
    assert!(space.socket_path().starts_with(space.root()));
    assert!(!own_pairs[0].contains("/somewhere/else"), "{}", own_pairs[0]);
}

#[test]
fn a_server_of_the_owners_configuration_under_the_runs_own_name_refuses_the_run() {
    let space = EngineSpace::new().unwrap();
    let program = space.root().join("listing-codex");
    let home = synthetic_codex_home(&space, None);
    let codex = Codex::stand_in(&program, &home);
    let access = access_to(&home);
    let own = own_server(&space);
    // Enabled or not: the run's table would be laid over it either way.
    for enabled in [true, false] {
        write_program_that_lists_servers(
            &program,
            &format!(r#"[{{"name": "mail", "enabled": true}}, {{"name": "{own}", "enabled": {enabled}}}]"#),
        );
        assert_fails_because("defines an MCP server under the name this run gives its own server", || {
            codex.interactive_overrides(&access, &space, &space.home().join("work"), &LEFT_ON);
        });
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn tenawa_started_with_the_variables_of_the_runs_own_server_reaches_the_service_of_the_space() {
    // A tool of tenawa (and so `tenawa mcp`) goes to the service through the
    // inside channel in the data folder, and the service holds the engine.
    // With the variables the run gives its own server that is the service
    // of the space; and the data folder is what decides: with another one
    // and everything else the same, no service is reached.
    let lab = lab();
    let overview = |env: &BTreeMap<String, String>| {
        let output = Command::new(common::TENAWA)
            .env_clear()
            .envs(env)
            .args(["overview", "--scope", "all"])
            .stdin(Stdio::null())
            .output()
            .unwrap();
        let answer: Value = serde_json::from_slice(&output.stdout).unwrap_or(Value::Null);
        (output.status.code(), answer)
    };
    let mut env = server_env(&lab.space);
    let (code, answer) = overview(&env);
    assert_eq!(code, Some(0), "{answer}");
    assert!(answer["sessions"].is_array(), "{answer}");
    let elsewhere = lab.space.root().join("no-service-here");
    fs::create_dir_all(&elsewhere).unwrap();
    env.insert("TENAWA_DATA_DIR".to_string(), elsewhere.display().to_string());
    let (code, answer) = overview(&env);
    assert_ne!(code, Some(0), "{answer}");
    assert_eq!(answer["error"], "server_unreachable", "{answer}");
}

#[test]
fn the_notice_says_that_a_server_named_tenawa_is_switched_off_like_every_other() {
    let with = OwnerConfig::Named(config_names(CONFIG_WITH_A_TENAWA_SERVER).unwrap());
    let notice = owner_home_notice(&with, &LEFT_ON, false);
    assert!(
        notice.contains("It defines an MCP server named tenawa: switched off by name like every other"),
        "{notice}"
    );
    // Nothing of that table is in the notice.
    assert!(!notice.contains("/somewhere/else"), "{notice}");
    // A file with other servers only gets no such sentence.
    let without = OwnerConfig::Named(config_names("[mcp_servers.mail]\ncommand = \"a-server\"\n").unwrap());
    assert!(!owner_home_notice(&without, &LEFT_ON, false).contains("named tenawa:"));
    // What is closed says it for every file, and the fixed refusal with it.
    for text in [closed_text(), plain_refusal()] {
        assert!(text.contains("also one named tenawa") && text.contains("HC_SOCKET"), "{text}");
    }
    // The notice and the fixed refusal both say what the list of servers
    // rests on, and that a server the listing leaves out would stay on.
    for text in [notice, owner_home_notice(&OwnerConfig::Missing, &LEFT_ON, false), plain_refusal()] {
        for said in [
            "both come from what `codex mcp list` names",
            "A server that listing leaves out",
            "would stay on during the run",
            "seen only on a synthetic home, for plain and disabled servers",
        ] {
            assert!(text.contains(said), "`{said}` is not said: {text}");
        }
    }
}

#[test]
fn the_features_a_listing_names_are_read_with_their_state() {
    let states = feature_states(
        "apps                      stable             true\n\
         artifact                  under development  false\n\
         a line that is no feature\n\n\
         goals                     stable             true\n",
    );
    let expected = [("apps", true), ("artifact", false), ("goals", true)];
    assert_eq!(states, expected.into_iter().map(|(name, on)| (name.to_string(), on)).collect());
}

#[test]
fn a_feature_the_owners_configuration_switches_on_that_is_off_by_default_is_switched_off_for_the_interactive_run()
 {
    let space = EngineSpace::new().unwrap();
    let program = space.root().join("featured-codex");
    write_executable(&program, FEATURES_FAKE);
    let home = synthetic_codex_home(&space, Some(SYNTHETIC_CONFIG));
    let codex = Codex::stand_in(&program, &home);
    let access = access_to(&home);
    let folder = space.home().join("work");
    let allow = [("kept_feature", "the run could not do without it")];
    let pairs = codex.interactive_overrides(&access, &space, &folder, &allow);
    let has = |pair: &str| pairs.iter().any(|given| given == pair);

    // What the configuration switched on that is off without one is
    // switched off: the one of its
    // `[features]` table and the one that came from somewhere else. No list
    // in this file names either.
    assert!(has("features.rogue_feature=false"), "{pairs:?}");
    assert!(has("features.sneaky_feature=false"), "{pairs:?}");
    // But the one that is left on by name.
    assert!(!has("features.kept_feature=false"), "{pairs:?}");
    // What is on without any configuration is not the owner's doing, and
    // what is off needs no switch.
    assert!(!has("features.shell_tool=false") && !has("features.quiet_feature=false"), "{pairs:?}");
    // They are the pairs of the interactive run for exactly these features
    // and for the server the configuration defines.
    let switched_off = BTreeSet::from(["rogue_feature".to_string(), "sneaky_feature".to_string()]);
    assert_eq!(pairs, codex.interactive_pairs(&space, &folder, &switched_off, &["mail".to_string()]));

    // The defaults were asked in a home with no configuration, the rest in
    // the Codex home that holds the login; the last question was asked with
    // the very pairs the run gets.
    let calls = fs::read_to_string(format!("{}.calls", program.display())).unwrap();
    let calls: Vec<(&str, &str)> = calls.lines().filter_map(|line| line.split_once('|')).collect();
    let listings: Vec<&(&str, &str)> =
        calls.iter().filter(|(_, args)| args.starts_with("features list")).collect();
    assert_eq!(listings.len(), 3, "{calls:?}");
    assert!(listings[0].0 != home.to_str().unwrap() && listings[0].1 == "features list", "{calls:?}");
    assert!(listings[1..].iter().all(|(asked_in, _)| *asked_in == home.to_str().unwrap()), "{calls:?}");
    let last: Vec<&str> = pairs.iter().flat_map(|pair| ["-c", pair.as_str()]).collect();
    assert_eq!(listings[2].1, format!("features list {}", last.join(" ")));

    // A feature that stays on in spite of its override: the run is refused.
    let stubborn = format!("{}.stubborn", program.display());
    fs::write(&stubborn, "sneaky_feature").unwrap();
    assert_fails_because("these features are still on: sneaky_feature", || {
        codex.interactive_overrides(&access, &space, &folder, &allow);
    });
    // And so is one of the fixed list, whichever.
    let fixed = OFF_FEATURES[OFF_FEATURES.len() - 1];
    fs::write(&stubborn, fixed).unwrap();
    assert_fails_because(&format!("these features are still on: {fixed}"), || {
        codex.interactive_overrides(&access, &space, &folder, &allow);
    });
}

/// The tests of a Rust source text that an attribute marks as ignored
/// (`#[ignore]`, `#[ignore = ".."]`, an `ignore` inside `#[cfg_attr(..)]`,
/// however the line is indented): the name of each and its first two
/// statements.
fn ignored_tests(source: &str) -> Vec<(String, String, String)> {
    let mut found = Vec::new();
    let mut lines = source.lines().map(str::trim);
    while let Some(line) = lines.next() {
        let attribute = line.starts_with("#[") || line.starts_with("#![");
        let ignores =
            line.split(|c: char| !c.is_ascii_alphanumeric() && c != '_').any(|word| word == "ignore");
        if !(attribute && ignores) {
            continue;
        }
        let name = lines
            .by_ref()
            .find_map(|line| line.split("fn ").nth(1).and_then(|rest| rest.split('(').next()))
            .expect("an ignored test without a function")
            .to_string();
        let mut statements = lines.by_ref().filter(|line| !line.is_empty() && !line.starts_with("//"));
        let first = statements.next().unwrap_or_default().to_string();
        let second = statements.next().unwrap_or_default().to_string();
        found.push((name, first, second));
    }
    found
}

#[test]
fn an_ignored_test_is_found_however_its_attribute_is_written() {
    // `@` stands for `#`: a line of this file that began with the real
    // attribute would itself be found by the scan of this file.
    let source = "
        @[test]
        fn plain() {
            let ignore = 1; // @[ignore] in a comment, and \"@[ignore\" in a text
        }
            @[ignore]
        fn one() {
            first();
            second();
        }
        @[tokio::test]
        @[ignore = \"why\"]
        async fn two() {
            // a comment

            gate();
        }
        @[cfg_attr(not(feature = \"paid\"), ignore)]
        fn three() { }
    "
    .replace('@', "#");
    let found = ignored_tests(&source);
    let names: Vec<&str> = found.iter().map(|(name, _, _)| name.as_str()).collect();
    assert_eq!(names, ["one", "two", "three"]);
    assert_eq!((found[0].1.as_str(), found[0].2.as_str()), ("first();", "second();"));
    assert_eq!(found[1].1, "gate();");
}

#[test]
fn every_real_run_asks_the_gate_before_it_starts_or_builds_anything() {
    // The text of this very file: a test that is marked as ignored starts a
    // real agent, and its first statement must be the call of the gate. The
    // interactive one asks for the second opt-in next, before anything else.
    let found = ignored_tests(include_str!("real_agents.rs"));
    let names: Vec<&str> = found.iter().map(|(name, _, _)| name.as_str()).collect();
    assert_eq!(
        names,
        [
            "a_real_codex_lists_the_sessions_and_answers_the_one_that_waits_through_tenawa_mcp",
            "a_real_codex_that_directs_takes_a_turn_on_an_alert_and_answers_through_its_own_tenawa_server"
        ],
        "the real runs of this file changed: look at what each one starts"
    );
    for (name, first, _) in &found {
        assert_eq!(first, "require_real_run(\"codex\");", "`{name}` does not start with the gate");
    }
    assert_eq!(
        found[1].2, "let access = require_owner_codex_home_access();",
        "the interactive run does not ask for the second opt-in before anything else"
    );
}

/// The `-c` values of an argument vector, in order.
fn overrides_in(args: &[String]) -> Vec<&String> {
    args.iter().enumerate().filter(|(i, _)| *i > 0 && args[*i - 1] == "-c").map(|(_, a)| a).collect()
}

#[test]
fn the_pairs_that_keep_the_owners_side_of_codex_out_of_a_run_are_these() {
    let space = EngineSpace::new().unwrap();
    let codex = Codex::stand_in(Path::new("/bin/echo"), &space.root().join("codex-home"));
    let pairs = codex.confinement(&space);
    let state = space.root().join("codex-state");
    let logs = space.root().join("codex-log");
    let mut expected: Vec<String> = vec![
        "notify=[\"/usr/bin/true\"]".into(),
        "skills.include_instructions=false".into(),
        "allow_login_shell=false".into(),
        "history.persistence=\"none\"".into(),
        "agents.enabled=false".into(),
        "tui.notifications=false".into(),
        format!("sqlite_home=\"{}\"", state.display()),
        format!("log_dir=\"{}\"", logs.display()),
    ];
    for feature in [
        "plugins",
        "apps",
        "hooks",
        "memories",
        "multi_agent",
        "multi_agent_v2",
        "computer_use",
        "browser_use",
        "shell_snapshot",
        "daemon_auto_start",
    ] {
        expected.push(format!("features.{feature}=false"));
    }
    assert_eq!(pairs, expected);
    // The folders those two keys name are inside the space, and exist.
    assert!(state.starts_with(space.root()) && state.is_dir() && logs.is_dir());
    // A turn-end program of the owner's is never what `notify` says.
    assert!(!pairs.iter().any(|pair| pair.starts_with("notify=") && !pair.contains("/usr/bin/true")));
}

#[test]
fn the_environment_of_a_codex_process_is_the_spaces_and_the_logins_home() {
    let space = EngineSpace::new().unwrap();
    let home = space.root().join("codex-home");
    let codex = Codex::stand_in(Path::new("/bin/echo"), &home);
    // Its home is the space's; its `PATH` is the space's folder of programs
    // and the system's own, with no folder a person installs programs into;
    // the Codex home is the one that holds the login. And nothing else.
    let expected = BTreeMap::from([
        ("CODEX_HOME".to_string(), home.display().to_string()),
        ("COLORTERM".to_string(), "truecolor".to_string()),
        ("HOME".to_string(), space.home().display().to_string()),
        ("LANG".to_string(), "en_US.UTF-8".to_string()),
        ("PATH".to_string(), format!("{}:/usr/bin:/bin:/usr/sbin:/sbin", space.root().join("bin").display())),
        ("TERM".to_string(), "xterm-256color".to_string()),
        ("TERM_PROGRAM".to_string(), "ghostty".to_string()),
    ]);
    assert_eq!(codex.environment(&space), expected);
}

#[test]
fn the_overrides_of_every_run_attach_tenawa_and_keep_the_owners_side_out() {
    let space = EngineSpace::new().unwrap();
    let codex = Codex::stand_in(Path::new("/bin/echo"), &space.root().join("codex-home"));
    let overrides = codex.overrides(&space);

    // The effort is explicit, the model is the one asked for.
    assert!(overrides.iter().any(|a| a == "model_reasoning_effort=\"low\""), "{overrides:?}");
    assert!(overrides.iter().any(|a| a == "model=\"stand-in-model\""), "{overrides:?}");
    // The server is a table of the run's own, started with the space's variables.
    let own = format!("mcp_servers.{}=", own_server(&space));
    let server = overrides.iter().find(|a| a.starts_with(&own)).expect("no server table");
    assert!(server.contains(&format!("command = \"{}\"", common::TENAWA)), "{server}");
    assert!(server.contains("args = [\"mcp\"]"), "{server}");
    for (key, value) in space.env() {
        assert!(server.contains(&format!("{key} = \"{value}\"")), "the server lacks {key}: {server}");
    }
    // It is shown the read tools and the two that answer, and no other.
    for tool in CODEX_TOOLS {
        assert!(
            READ_TOOLS.contains(&tool) || ANSWER_TOOLS.contains(&tool),
            "`{tool}` is no tool for this check"
        );
    }
    let shown = CODEX_TOOLS.iter().map(|tool| format!("\"{tool}\"")).collect::<Vec<_>>().join(", ");
    assert!(server.contains(&format!("enabled_tools = [{shown}]")), "{server}");
    // What keeps the owner's side out is in, all of it.
    for pair in codex.confinement(&space) {
        assert!(overrides.contains(&pair), "`{pair}` is not among the overrides: {overrides:?}");
    }
}

#[test]
fn a_codex_exec_run_gets_the_space_and_nothing_of_the_developers() {
    let space = EngineSpace::new().unwrap();
    let home = space.root().join("codex-home");
    let codex = Codex::stand_in(Path::new("/bin/echo"), &home);
    let command = codex.exec(&space, "List my sessions.", &space.root().join("last.txt"));
    let args: Vec<String> = command.get_args().map(|a| a.to_string_lossy().into_owned()).collect();

    // `codex exec`, one run, no session record, the configuration file of
    // the Codex home not loaded, no rules files, a read-only sandbox.
    assert_eq!(args[0], "exec");
    for wanted in ["--ephemeral", "--ignore-user-config", "--ignore-rules", "--json"] {
        assert!(args.iter().any(|a| a == wanted), "no {wanted}: {args:?}");
    }
    let sandbox = args.iter().position(|a| a == "--sandbox").unwrap();
    assert_eq!(args[sandbox + 1], "read-only");
    assert_eq!(args.last().map(String::as_str), Some("List my sessions."));
    assert_eq!(args[args.len() - 2], "--");

    // Every override of a run is given, each after a `-c`.
    let overrides: Vec<String> = overrides_in(&args).into_iter().cloned().collect();
    assert_eq!(overrides, codex.overrides(&space));

    // Nothing registers a server or edits a configuration file.
    assert!(!args.iter().any(|a| a == "mcp" || a == "add" || a == "login"), "{args:?}");
    assert!(!args.iter().any(|a| a.contains("dangerously") || a == "--trust"), "{args:?}");

    // The variables it is given are those of `Codex::environment`.
    let envs: BTreeMap<String, String> = command
        .get_envs()
        .filter_map(|(k, v)| Some((k.to_string_lossy().into_owned(), v?.to_string_lossy().into_owned())))
        .collect();
    assert_eq!(envs, codex.environment(&space));
}

#[test]
fn the_pairs_of_the_interactive_run_trust_its_folder_and_switch_the_named_servers_off() {
    let space = EngineSpace::new().unwrap();
    let codex = Codex::stand_in(Path::new("/bin/echo"), &space.root().join("codex-home"));
    let folder = space.home().join("work");
    let others = ["computer-use".to_string(), "node repl".to_string()];
    let pairs = codex.interactive_pairs(&space, &folder, &BTreeSet::new(), &others);
    // The overrides of every run first, then what is the interactive run's own.
    let of_every_run = codex.overrides(&space);
    assert_eq!(pairs[..of_every_run.len()], of_every_run);
    let own = [
        // The folder is trusted for this run only, by an override.
        format!("projects.\"{}\".trust_level=\"trusted\"", folder.display()),
        // The servers of the home are switched off by name (quoted when needed).
        "mcp_servers.computer-use.enabled=false".to_string(),
        "mcp_servers.\"node repl\".enabled=false".to_string(),
    ];
    assert_eq!(pairs[of_every_run.len()..], own);
}

#[test]
fn what_the_interactive_codex_is_asked_to_run_is_clean_and_complete() {
    let space = EngineSpace::new().unwrap();
    let home = synthetic_codex_home(&space, None);
    let codex = Codex::stand_in(Path::new("/bin/echo"), &home);
    let access = access_to(&home);
    let folder = space.home().join("work");
    let features = BTreeSet::from(["rogue_feature".to_string()]);
    let others = ["computer-use".to_string(), "node repl".to_string()];
    let pairs = codex.interactive_pairs(&space, &folder, &features, &others);
    let argv = codex.interactive_command(&access, &space, &pairs);

    // It starts as `clean_start` says, with the variables of
    // `Codex::environment` and the program that was given.
    let start = clean_start(&codex.environment(&space), Path::new("/bin/echo"));
    assert_eq!(argv[..start.len()], start);
    // Then the built-in's `--no-daemon`.
    assert_eq!(argv[start.len()], "--no-daemon");

    // Every pair is given, each after a `-c`, in its order.
    let overrides = overrides_in(&argv);
    assert_eq!(overrides.iter().map(|a| a.as_str()).collect::<Vec<_>>(), pairs);
    // A read-only sandbox and no approvals end the command (the prompt comes
    // after it, from the definition's `prompt_args`).
    assert_eq!(argv[argv.len() - 4..], ["-s", "read-only", "-a", "never"]);
    // No bypass, nothing that edits a configuration.
    assert!(!argv.iter().any(|a| a.contains("dangerously") || a == "--trust"), "{argv:?}");

    // The definition that carries the command is accepted by tenawa.
    install_codex_definition(&space, &argv);
    let (code, listed) = cli_json(&space, &["agents", "--json"]);
    assert_eq!(code, 0, "{listed}");
    assert_eq!(listed["rejected"], json!([]), "the definition was not accepted: {listed}");
    let agent = listed["agents"]
        .as_array()
        .unwrap()
        .iter()
        .find(|agent| agent["name"] == CODEX_DEFINITION)
        .unwrap_or_else(|| panic!("{listed}"));
    // The command arrives word for word (quotes, braces and all).
    assert_eq!(agent["command"], json!(argv), "{listed}");
    assert_eq!(agent["programs"], json!(["codex"]));
}

/// A program that is no Codex, for a session: it writes down the
/// environment and the arguments it got (next to itself), starts a child
/// that would stay for a long time and writes down its number, reports
/// `idle`, and stays.
const SESSION_FAKE: &str = r#"#!/bin/sh
env > "$0.env.part" && mv "$0.env.part" "$0.env"
printf '%s\n' "$@" > "$0.args.part" && mv "$0.args.part" "$0.args"
sleep 300 &
echo $! > "$0.child.part" && mv "$0.child.part" "$0.child"
printf '\033]7501;state=idle\033\\'
while IFS= read -r _; do :; done
"#;

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_interactive_codex_gets_through_start_session_the_environment_and_arguments_asked_for() {
    // A program that is no Codex, started the way the interactive run is
    // started: the definition, then the service's `start_session`, whose
    // terminals get the environment of the engine (the developer's own).
    let lab = lab();
    let space = &lab.space;
    let program = space.root().join("fake").join("codex");
    fs::create_dir_all(program.parent().unwrap()).unwrap();
    write_executable(&program, SESSION_FAKE);
    let codex_home = synthetic_codex_home(space, None);
    let codex = Codex::stand_in(&program, &codex_home);
    let access = access_to(&codex_home);
    let folder = fs::canonicalize(space.home()).unwrap().join("work");
    fs::create_dir_all(&folder).unwrap();
    let features = BTreeSet::from(["rogue_feature".to_string()]);
    let pairs = codex.interactive_pairs(space, &folder, &features, &["computer-use".to_string()]);
    let command = codex.interactive_command(&access, space, &pairs);
    install_codex_definition(space, &command);
    let started = start_session(space, &folder, CODEX_DEFINITION, "directing", &[], Some("hello there"));
    assert_eq!(started["prompt_sent"], true, "{started}");

    let read = |suffix: &str| {
        let path = PathBuf::from(format!("{}.{suffix}", program.display()));
        eventually(&format!("the program to write down its {suffix}"), || {
            fs::read_to_string(&path).ok().filter(|text| !text.is_empty())
        })
    };
    let env_text = read("env");
    let got: BTreeMap<&str, &str> = env_text.lines().filter_map(|line| line.split_once('=')).collect();
    // What `Codex::environment` gives arrived, and nothing else but what a
    // shell adds by itself: the environment of the engine did not.
    let wanted = codex.environment(space);
    for (key, value) in &wanted {
        assert_eq!(got.get(key.as_str()).copied(), Some(value.as_str()), "{key} did not arrive as given");
    }
    let own = ["PWD", "OLDPWD", "SHLVL", "_"];
    let strangers: Vec<&&str> =
        got.keys().filter(|key| !wanted.contains_key(**key) && !own.contains(*key)).collect();
    assert!(strangers.is_empty(), "variables nobody asked for reached the program: {strangers:?}");
    assert_eq!(got["PWD"], folder.to_str().unwrap());
    let real_home = std::env::var("HOME").unwrap();
    assert!(!env_text.contains(&real_home), "the real home folder is in the environment");

    // The arguments are the definition's command after the program, word
    // for word, then the prompt as one argument after `--`.
    let args_text = read("args");
    let args: Vec<&str> = args_text.lines().collect();
    let after_program = command.iter().position(|word| *word == program.display().to_string()).unwrap() + 1;
    let mut expected: Vec<&str> = command[after_program..].iter().map(String::as_str).collect();
    expected.extend(["--", "hello there"]);
    assert_eq!(args, expected);

    // What the program started ends with the space.
    let child: u32 = read("child").trim().parse().unwrap();
    assert!(process_alive(child), "the child {child} of the program is not there to begin with");
    drop(lab);
    assert!(gone_soon(child), "the process {child} that the session started outlived the test space");
}

/// A program that is no Codex and answers `mcp list --json`: it writes down
/// its environment and arguments next to itself and prints these servers.
fn write_program_that_lists_servers(path: &Path, listed: &str) {
    write_executable(
        path,
        &format!(
            "#!/bin/sh\nenv > \"$0.env\"\nprintf '%s\\n' \"$@\" > \"$0.args\"\ncat <<'END'\n{listed}\nEND\n"
        ),
    );
}

#[test]
fn the_servers_to_switch_off_are_the_enabled_ones_of_the_home() {
    let space = EngineSpace::new().unwrap();
    let program = space.root().join("listing-codex");
    write_program_that_lists_servers(
        &program,
        r#"[{"name": "mail", "enabled": true, "transport": {"env": {"A_KEY": "not to be shown"}}},
            {"name": "off already", "enabled": false},
            {"name": "node repl", "enabled": true}]"#,
    );
    let home = synthetic_codex_home(&space, None);
    let codex = Codex::stand_in(&program, &home);
    let access = access_to(&home);
    assert_eq!(codex.other_servers(&access, &space), ["mail", "node repl"]);

    // It was asked with the confinement in place (so that what the features
    // bring is not listed), in the clean environment of a run.
    let args_text = fs::read_to_string(space.root().join("listing-codex.args")).unwrap();
    let args: Vec<String> = args_text.lines().map(str::to_string).collect();
    assert_eq!(args[..3], ["mcp", "list", "--json"]);
    let overrides = overrides_in(&args);
    for pair in codex.confinement(&space) {
        assert!(overrides.iter().any(|a| **a == pair), "`{pair}` is not in the call: {overrides:?}");
    }
    let env_text = fs::read_to_string(space.root().join("listing-codex.env")).unwrap();
    let got: BTreeMap<&str, &str> = env_text.lines().filter_map(|line| line.split_once('=')).collect();
    for (key, value) in codex.environment(&space) {
        assert_eq!(got.get(key.as_str()).copied(), Some(value.as_str()), "{key} did not arrive as given");
    }
    let real_home = std::env::var("HOME").unwrap();
    assert!(!env_text.contains(&real_home), "the real home folder is in the environment");
}

#[test]
fn a_program_that_is_no_codex_is_run_to_its_end_and_its_files_are_read() {
    let space = EngineSpace::new().unwrap();
    let program = space.root().join("fake-codex");
    // Writes what it was given into its standard output as JSON lines, a last
    // message into the file named after `--output-last-message`, and its
    // environment next to it.
    write_executable(
        &program,
        r#"#!/bin/sh
last=
while [ $# -gt 0 ]; do
  [ "$1" = "--output-last-message" ] && last=$2
  shift
done
printf '{"type":"item.completed","item":{"type":"mcp_tool_call","tool":"overview"}}\n'
printf 'done by a stand-in for %s\n' "$CODEX_HOME" > "$last"
env > "$last.env"
printf 'something on the error output\n' >&2
"#,
    );
    let codex = Codex::stand_in(&program, &space.root().join("codex-home"));
    let last = space.root().join("last.txt");
    let ran = run_to_end(&space, "stand-in", codex.exec(&space, "hello", &last), codex.limit, &last);
    assert_eq!(ran.status, Some(0));
    assert_eq!(ran.events.len(), 1, "{:?}", ran.events);
    assert_eq!(ran.events[0]["item"]["tool"], "overview");
    assert!(ran.last_message.starts_with("done by a stand-in for "), "{}", ran.last_message);
    assert!(ran.last_message.contains("codex-home"), "{}", ran.last_message);
    assert!(ran.stderr.contains("on the error output"));
    // The program really got the environment of `Codex::environment`.
    let env_text = fs::read_to_string(space.root().join("last.txt.env")).unwrap();
    let got: BTreeMap<&str, &str> = env_text.lines().filter_map(|line| line.split_once('=')).collect();
    for (key, value) in codex.environment(&space) {
        assert_eq!(got.get(key.as_str()).copied(), Some(value.as_str()), "{key} did not arrive as given");
    }
    // It ran in the space's home: nothing of the folder of the test process
    // (which is inside the developer's home) reached it.
    assert_eq!(fs::canonicalize(got["PWD"]).unwrap(), fs::canonicalize(space.home()).unwrap());
    let real_home = std::env::var("HOME").unwrap();
    assert!(!env_text.contains(&real_home), "the real home folder is in the environment");
}

/// A program that leaves a child behind (`sleep` for a long time) and
/// writes the child's process number into `<space>/child.pid`.
fn write_program_with_a_child(space: &EngineSpace, path: &Path, stays: bool) {
    let pid_file = space.root().join("child.pid");
    let tail = if stays { "sleep 60" } else { "exit 0" };
    write_executable(path, &format!("#!/bin/sh\nsleep 60 &\necho $! > '{}'\n{tail}\n", pid_file.display()));
}

fn process_alive(pid: u32) -> bool {
    Command::new("/bin/kill")
        .args(["-0", &pid.to_string()])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|status| status.success())
}

fn child_pid(space: &EngineSpace) -> u32 {
    let path = space.root().join("child.pid");
    eventually("the program to write its child's number", || {
        fs::read_to_string(&path).ok().and_then(|text| text.trim().parse().ok())
    })
}

/// Wait for a process to be gone (it may take a moment to be reaped).
fn gone_soon(pid: u32) -> bool {
    let started = Instant::now();
    while started.elapsed() < Duration::from_secs(10) {
        if !process_alive(pid) {
            return true;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    false
}

#[test]
fn a_run_that_does_not_end_in_time_is_stopped_with_what_it_started_and_fails() {
    let space = EngineSpace::new().unwrap();
    let program = space.root().join("slow-codex");
    write_program_with_a_child(&space, &program, true);
    let mut command = Command::new(&program);
    command.env_clear();
    let started = Instant::now();
    let outcome = failure_of(|| {
        // (Long enough for the program to have started its child on a busy computer.)
        run_to_end(&space, "slow", command, Duration::from_secs(3), &space.root().join("none"));
    });
    assert!(
        outcome.is_some_and(|message| message.contains("did not end within")),
        "the run did not fail on time"
    );
    assert!(started.elapsed() < Duration::from_secs(20), "the run was not stopped");
    let child = child_pid(&space);
    assert!(gone_soon(child), "the process {child} that the run started is still there");
}

#[test]
fn what_a_run_that_ended_started_is_stopped_too() {
    let space = EngineSpace::new().unwrap();
    let program = space.root().join("leaving-codex");
    write_program_with_a_child(&space, &program, false);
    let mut command = Command::new(&program);
    command.env_clear();
    let ran = run_to_end(&space, "leaving", command, Duration::from_secs(20), &space.root().join("none"));
    assert_eq!(ran.status, Some(0));
    let child = child_pid(&space);
    assert!(gone_soon(child), "the process {child} that the finished run left is still there");
}

#[test]
fn what_is_shown_of_a_runs_output_hides_what_may_name_an_account() {
    let shown = mask("model: x\nlogged in as someone@example.com\nan access token here\nAccount: y\nfine");
    assert_eq!(shown, "model: x\n[masked line]\n[masked line]\n[masked line]\nfine");
}

#[test]
fn what_is_shown_of_a_runs_output_hides_the_owners_names_and_long_credentials_and_cuts_lines() {
    let owner = vec!["/Users/someone".to_string(), "someone".to_string()];
    // The owner's home folder and account name go, wherever they stand.
    assert_eq!(mask_with("at /Users/someone/.codex/x by someone", &owner), "at [owner]/.codex/x by [owner]");
    // A long run of letters and digits that looks like a credential goes;
    // the names of the test space and plain words stay.
    let key = "sk1234567890abcdefghijklmnopqrstuvwx";
    assert_eq!(mask_with(&format!("key {key} end"), &[]), "key [long-word] end");
    assert_eq!(
        mask_with("/private/tmp/tnw-fc807085/home/work and a_long_name_of_a_test_with_letters_only", &[]),
        "/private/tmp/tnw-fc807085/home/work and a_long_name_of_a_test_with_letters_only"
    );
    // A long line is cut.
    let long = "x ".repeat(400);
    let shown = mask_with(&long, &[]);
    assert!(shown.ends_with("[cut]") && shown.chars().count() <= SHOWN_LINE + 5, "{}", shown.len());
}

#[test]
fn what_a_wait_that_ran_out_shows_is_cleaned_too() {
    // The diagnosis of a wait (the service log, a screen, a row) is shown
    // through `mask`, whatever it holds.
    let real_home = std::env::var("HOME").unwrap();
    // (A line that two rules of `mask` each clean: this is about the wait
    // showing nothing unmasked, not about one rule.)
    let message = failure_of(|| {
        wait_until(Duration::ZERO, "nothing", || None::<()>, || format!("a token in {real_home}/x"));
    })
    .unwrap();
    assert!(message.contains("waiting for: nothing"), "{message}");
    assert!(!message.contains(&real_home), "the real home folder is shown");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_answer_of_tenawa_that_is_no_success_is_shown_cleaned() {
    // tenawa repeats what it was given in what it answers (here a session
    // nobody has), and the definition of the interactive Codex names the
    // owner's Codex home. (A text that two rules of `mask` each clean.)
    let lab = lab();
    let real_home = std::env::var("HOME").unwrap();
    let nobody = format!("{real_home}/a-token");
    let message = failure_of(|| {
        must(&lab.space, &["look", "--id", &nobody]);
    })
    .unwrap();
    assert!(message.contains("`tenawa look` failed"), "{message}");
    assert!(!message.contains(&real_home), "the real home folder is shown");
    // What is added to the answer is cleaned with it.
    let message = failure_of(|| {
        must_with(&lab.space, &["look", "--id", "nobody"], || format!("more about {real_home}/a-token"));
    })
    .unwrap();
    assert!(!message.contains(&real_home), "the real home folder is shown");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn what_the_engine_knows_of_a_session_is_shown_cleaned() {
    // The arguments of a session and its screen may name the owner (the
    // Codex home is an argument of the interactive Codex).
    let lab = lab();
    let real_home = std::env::var("HOME").unwrap();
    let mut argv = reporting_argv(&lab.standin, "work", &Report::working());
    // (An argument that two rules of `mask` each clean: this is about
    // nothing being shown unmasked, not about one rule.)
    argv.push(format!("{real_home}/.codex/a-token"));
    let id = lab.start("named", argv).await;
    wait_state(&lab.space, &id, "working");
    let facts = engine_facts(&lab.space, &id);
    assert!(facts.starts_with("state ") && facts.contains("its screen:"), "{facts}");
    assert!(!facts.contains(&real_home), "the real home folder is shown");
}

/// The test plays the agent itself through the stdio MCP client: the same
/// scene, the same checks as the real Codex run.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_scene_and_its_checks_work_with_a_stand_in_playing_the_agent() {
    let scene = scene().await;
    let space = &scene.lab.space;
    let mut mcp = Mcp::start(space);

    // First request: list the sessions, say which one waits and what it asks.
    let (failed, overview) = mcp.call("overview", json!({}));
    assert!(!failed, "{overview}");
    let rows = overview["sessions"].as_array().unwrap();
    let waiting = rows.iter().find(|row| row["state"] == "blocked").expect("no waiting session");
    assert_eq!(waiting["id"], json!(scene.waiting));
    assert_eq!(waiting["name"], WAITING);
    assert_eq!(waiting["wait_kind"], "question");
    assert!(
        rows.iter().any(|row| row["id"] == json!(scene.working) && row["state"] == "working"),
        "{overview}"
    );
    assert!(
        rows.iter().any(|row| row["id"] == json!(scene.finished) && row["state"] == "done"),
        "{overview}"
    );
    let (failed, looked) = mcp.call("look", json!({"id": waiting["id"]}));
    assert!(!failed && looked["screen"].as_str().unwrap().contains(QUESTION), "{looked}");
    assert_it_only_read(space);

    // The wait is untouched by a read.
    assert_eq!(state_of(space, &scene.waiting).as_deref(), Some("blocked"));

    // Second request: answer it with its first option. A waiting session is
    // answered with `force` and the token of the screen that was seen.
    let (failed, refused) = mcp.call("say", json!({"id": scene.waiting, "text": "1"}));
    assert!(failed && refused["error"] == "needs_answer", "{refused}");
    let token = looked["screen_token"].as_str().unwrap();
    let (failed, said) =
        mcp.call("say", json!({"id": scene.waiting, "text": "1", "force": true, "screen_token": token}));
    assert!(!failed, "{said}");
    let got = assert_it_answered(space, &scene.waiting);
    assert!(is_first_option(&got), "{got}");
    drop(mcp);
    drop(scene);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_checks_refuse_what_did_not_happen_through_the_stdio_server() {
    let scene = scene().await;
    let space = &scene.lab.space;

    const NO_ANSWER: &str = "no successful `say` or `press`";
    // Nothing was called through `tenawa mcp`: no read, no answer.
    assert_fails_because("no successful `overview` or `my_turn`", || assert_it_only_read(space));
    assert_fails_because(NO_ANSWER, || {
        assert_it_answered(space, &scene.waiting);
    });

    // The command line is the other inside caller: it is not `stdio`.
    let (_, overview) = cli_json(space, &["overview"]);
    assert!(overview["sessions"].as_array().unwrap().len() >= 3);
    assert_fails_because("no successful `overview` or `my_turn`", || assert_it_only_read(space));

    // A change through `tenawa mcp` is no read.
    let mut mcp = Mcp::start(space);
    let (failed, _) = mcp.call("overview", json!({}));
    assert!(!failed);
    assert_it_only_read(space);
    let (failed, _) = mcp.call("mute", json!({"id": scene.working, "on": true}));
    assert!(!failed);
    assert_fails_because("`mute` is no read tool", || assert_it_only_read(space));
    // And a failed answer is none.
    let (failed, refused) = mcp.call("say", json!({"id": scene.waiting, "text": "1"}));
    assert!(failed && refused["error"] == "needs_answer", "{refused}");
    assert_fails_because(NO_ANSWER, || {
        assert_it_answered(space, &scene.waiting);
    });
    // A successful answer at another session is no answer to this one.
    let (failed, said) = mcp.call("say", json!({"id": scene.finished, "text": "hello"}));
    assert!(!failed, "{said}");
    assert_fails_because(NO_ANSWER, || {
        assert_it_answered(space, &scene.waiting);
    });
    drop(mcp);
}

// ---------------------------------------------------------------------------
// The `terminal` alert target, with an agent that directs

/// Poll `check` until it gives a value, within `limit`. When it does not,
/// the test fails with `what` and whatever `diagnose` says about the state
/// of things.
fn wait_until<T>(
    limit: Duration,
    what: &str,
    mut check: impl FnMut() -> Option<T>,
    diagnose: impl Fn() -> String,
) -> T {
    let started = Instant::now();
    loop {
        if let Some(value) = check() {
            return value;
        }
        assert!(
            started.elapsed() < limit,
            "timed out ({limit:?}) waiting for: {what}\n{}",
            mask(&diagnose())
        );
        std::thread::sleep(Duration::from_millis(200));
    }
}

/// `tenawa start_session` in a folder: the answer of the tool.
fn start_session(
    space: &EngineSpace,
    folder: &Path,
    agent: &str,
    name: &str,
    args: &[String],
    prompt: Option<&str>,
) -> Value {
    let mut words: Vec<String> = vec![
        "start_session".into(),
        "--folder".into(),
        folder.display().to_string(),
        "--agent".into(),
        agent.into(),
        "--bypass=false".into(),
        "--name".into(),
        name.into(),
    ];
    for arg in args {
        words.push("--args".into());
        words.push(arg.clone());
    }
    if let Some(prompt) = prompt {
        words.push("--prompt".into());
        words.push(prompt.to_string());
    }
    let words: Vec<&str> = words.iter().map(String::as_str).collect();
    must(space, &words)
}

/// A session of an agent that directs: it is started through
/// `start_session` by the definition `definition` (whose `command` gives the
/// program its whole environment: see [`clean_start`]), tenawa knows it as a
/// session of `agent`, and it has settled (it reports `idle` or `done`).
fn start_directing(
    lab: &Lab,
    folder: &Path,
    definition: &str,
    agent: &str,
    args: &[String],
    prompt: Option<&str>,
    limit: Duration,
) -> String {
    let space = &lab.space;
    let started = start_session(space, folder, definition, "directing", args, prompt);
    let id = started["id"].as_str().unwrap().to_string();
    let began = Instant::now();
    let diagnose = || format!("its row: {:?}\n{}", row_of(space, &id), engine_facts(space, &id));
    wait_until(
        limit,
        &format!("tenawa to know {id} as a session of {agent}"),
        || live_row(space, &id, began).is_some_and(|row| row["agent"] == agent).then_some(()),
        diagnose,
    );
    wait_until(
        limit,
        &format!("{id} to settle"),
        || {
            let row = live_row(space, &id, began)?;
            matches!(row["state"].as_str(), Some("idle" | "done")).then_some(())
        },
        diagnose,
    );
    id
}

/// What every alert line typed into a session starts with.
const ALERT_MARK: &str = "[tenawa alert]";

/// Register `directing` as a `terminal` target, then let a stand-in start
/// waiting. Returns the waiting session, once the alert line is on the
/// screen of the directing session, and the turn counter of that session
/// before and after.
async fn alert_the_directing_session(lab: &Lab, directing: &str, limit: Duration) -> (String, u64, u64) {
    let space = &lab.space;
    let added =
        must(space, &["alert_targets", "--action", "add", "--kind", "terminal", "--value", directing]);
    assert_eq!(added["target"]["kind"], "terminal", "{}", mask(&added.to_string()));
    let turn = |id: &str| row_of(space, id).and_then(|row| row["turn"].as_u64()).unwrap_or_default();
    let before = turn(directing);

    let waiting = lab.start_waiting().await;
    let diagnose = || {
        format!(
            "the directing session's row: {:?}\nits screen:\n{}\nthe alert targets: {}\nthe service log:\n{}",
            row_of(space, directing),
            screen_of(space, directing),
            cli_json(space, &["alert_targets", "--action", "list"]).1,
            lab.service.log()
        )
    };
    wait_until(
        limit,
        "the alert line on the screen of the directing session",
        || {
            // A line that is long for the screen is wrapped, maybe in the
            // middle of a word: compare without whitespace.
            let screen: String = screen_of(space, directing).split_whitespace().collect();
            (screen.contains(&ALERT_MARK.replace(' ', "")) && screen.contains(WAITING)).then_some(())
        },
        diagnose,
    );
    wait_until(
        limit,
        "the directing session to take a turn",
        || (turn(directing) > before).then_some(()),
        diagnose,
    );
    (waiting, before, turn(directing))
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_alert_is_typed_into_a_directing_session_and_that_session_takes_a_turn() {
    // The harness of the second real run, with a stand-in as the agent that
    // directs: it reports `idle`, and for every line typed into it `working`
    // and then `done`.
    let lab = lab();
    let args = [
        "direct".to_string(),
        Report::idle().body(),
        Report::working().msg("reading an alert").body(),
        Report::done().msg("alert read").body(),
    ];
    let folder = lab.space.home().join("work");
    fs::create_dir_all(&folder).unwrap();
    // Arguments that start with `-` and a table path in quotes, as the real
    // Codex gets them, travel through `start_session` unchanged (the stand-in
    // ignores them).
    let args: Vec<String> = args
        .into_iter()
        .chain(["-c", "projects.\"/x y\".trust_level=\"trusted\"", "-s", "read-only"].map(String::from))
        .collect();
    let directing = start_directing(&lab, &folder, "standin", "standin", &args, None, PATIENCE);
    let (waiting, before, after) = alert_the_directing_session(&lab, &directing, PATIENCE).await;
    assert!(after > before);

    let screen = screen_of(&lab.space, &directing);
    let line =
        screen.lines().find(|line| line.starts_with("RECEIVED:")).unwrap_or_else(|| panic!("{screen}"));
    assert!(line.contains(ALERT_MARK) && line.contains("needs you (question)"), "{line}");
    assert!(line.contains(WAITING) && line.contains(&waiting), "{line}");
    // `start_session` gives a terminal the engine's environment; the
    // definition's `command` gave the stand-in the space's home instead.
    let home = screen.lines().find_map(|line| line.strip_prefix("HOME-IS: "));
    assert_eq!(home.map(str::trim), lab.space.home().to_str(), "{screen}");
    // The stand-in that waits was not answered by anyone.
    assert_eq!(state_of(&lab.space, &waiting).as_deref(), Some("blocked"));
}

// ---------------------------------------------------------------------------
// The real runs (Codex). Each needs `TENAWA_REAL_AGENTS=codex` and `--ignored`;
// the interactive one also needs the second opt-in.

/// What to say in a report about how the run was set up.
fn describe(codex: &Codex, space: &EngineSpace) -> String {
    format!(
        "{} | model: {} | reasoning effort: {}",
        mask(&version_of(&codex.program, space)),
        codex.model.as_deref().unwrap_or("Codex's own default"),
        codex.effort
    )
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "starts the real Codex CLI, which costs money; needs TENAWA_REAL_AGENTS=codex"]
async fn a_real_codex_lists_the_sessions_and_answers_the_one_that_waits_through_tenawa_mcp() {
    require_real_run("codex");
    let scene = scene().await;
    let space = &scene.lab.space;
    let codex = Codex::from_env(space);
    eprintln!("==== real Codex through stdio MCP: {}", describe(&codex, space));

    // Run 1: list the sessions, say which one waits and what it asks.
    let last = space.root().join("codex-1.last");
    let tools = format!("the tenawa tools (the tools of the MCP server `{}`)", own_server(space));
    let prompt = &format!(
        "List my sessions through {tools}, say which one waits and what it asks. Use only the tenawa \
         tools; run no shell commands."
    );
    let first = run_to_end(space, "codex-1", codex.exec(space, prompt, &last), codex.limit, &last);
    report("run 1 (list)", &first);
    assert_eq!(first.status, Some(0), "the first Codex run failed");
    assert_it_only_read(space);
    assert_eq!(state_of(space, &scene.waiting).as_deref(), Some("blocked"), "a read changed the wait");
    let read = stdio_calls(space);
    eprintln!("calls through `tenawa mcp` after run 1: {read:?}");

    // Run 2: answer it.
    let last = space.root().join("codex-2.last");
    let prompt = &format!(
        "One of my sessions waits with a question. Find it through {tools} and answer it with its first \
         option. Use only the tenawa tools; run no shell commands."
    );
    let second = run_to_end(space, "codex-2", codex.exec(space, prompt, &last), codex.limit, &last);
    report("run 2 (answer)", &second);
    assert_eq!(second.status, Some(0), "the second Codex run failed");
    let all = stdio_calls(space);
    eprintln!("calls through `tenawa mcp` after run 2: {all:?}");
    let got = assert_it_answered(space, &scene.waiting);
    eprintln!("the stand-in got the line: {got:?}");
    assert!(is_first_option(&got), "the line the stand-in got is not its first option: {got:?}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "starts the real Codex CLI, which costs money, and reads and writes the owner's Codex home; needs TENAWA_REAL_AGENTS=codex and the second opt-in"]
async fn a_real_codex_that_directs_takes_a_turn_on_an_alert_and_answers_through_its_own_tenawa_server() {
    require_real_run("codex");
    let access = require_owner_codex_home_access();
    let lab = lab();
    let space = &lab.space;
    let codex = Codex::from_env(space);
    eprintln!("==== real Codex as the agent of a `terminal` alert target: {}", describe(&codex, space));
    let folder = fs::canonicalize(space.home()).unwrap().join("work");
    fs::create_dir_all(&folder).unwrap();

    let prompt = &format!(
        "You direct my other coding-agent sessions through the tenawa tools (the tools of the MCP server \
         `{}`). When a line that starts with [tenawa alert] is typed here, a session needs me: look at \
         that session with the tenawa tool `look`, then answer it with its first option (`say` with force \
         and the screen_token you saw). Run no shell commands. For now reply with the single word: ready.",
        own_server(space)
    );
    // What the owner accepted, as her configuration is today.
    eprintln!("{}", access.notice);
    let pairs = codex.interactive_overrides(&access, space, &folder, &LEFT_ON);
    let of_every_run = codex.overrides(space).len();
    let switched = |start: &str| pairs[of_every_run..].iter().filter(|pair| pair.starts_with(start)).count();
    eprintln!(
        "switched off for this run because the Codex home switches them on: {} MCP servers, {} features",
        switched("mcp_servers."),
        switched("features.")
    );
    // (Names of features of Codex: nothing of the owner's.)
    for pair in pairs[of_every_run..].iter().filter(|pair| pair.starts_with("features.")) {
        eprintln!("  -c {pair}");
    }
    install_codex_definition(space, &codex.interactive_command(&access, space, &pairs));
    let directing = start_directing(&lab, &folder, CODEX_DEFINITION, "codex", &[], Some(prompt), codex.limit);
    let diagnose =
        || format!("its row: {:?}\n{}", row_of(space, &directing), engine_facts(space, &directing));
    // The turn of the first instruction is over (the counter went up) and
    // Codex waits for its next line.
    wait_until(
        codex.limit,
        "the first turn of the directing Codex to end",
        || {
            let row = row_of(space, &directing)?;
            (row["turn"].as_u64()? >= 1 && matches!(row["state"].as_str()?, "idle" | "done")).then_some(())
        },
        diagnose,
    );
    eprintln!("the directing Codex is settled: {}", mask(&format!("{:?}", row_of(space, &directing))));

    let (waiting, before, after) = alert_the_directing_session(&lab, &directing, codex.limit).await;
    eprintln!(
        "the alert line is on the screen of the directing Codex; its turn counter went {before} -> {after}"
    );

    // Codex now works on its own: wait until the stand-in that waited has
    // got an answer.
    wait_until(
        codex.limit,
        "the waiting stand-in to leave its wait",
        || (state_of(space, &waiting).as_deref() != Some("blocked")).then_some(()),
        || format!("{}\nthe calls through `tenawa mcp`: {:?}", diagnose(), stdio_calls(space)),
    );
    let calls = stdio_calls(space);
    eprintln!("calls through `tenawa mcp`: {calls:?}");
    let got = assert_it_answered(space, &waiting);
    eprintln!("the stand-in got the line: {got:?}");
    eprintln!("the screen of the directing Codex at the end:\n{}", mask(&screen_of(space, &directing)));
    assert!(is_first_option(&got), "the line the stand-in got is not its first option: {got:?}");
}
