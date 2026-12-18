#![cfg(unix)]
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
//! Real runs of the four later built-in agents (`agy`, `opencode`,
//! `cursor-agent`, `grok`) through tenawa, as an opt-in check. Nothing here
//! starts a real agent in `just check` or in a plain `cargo test`.
//!
//! Two kinds of test live in this file (the same split as `real_agents.rs`,
//! which holds the runs of Codex):
//!
//! - **The harness tests** (not ignored) run everywhere and use no real
//!   agent: a program that plays an agent is put where the real one would be
//!   and goes through exactly the checks a real run goes through, so that a
//!   paid run is not spent on debugging the harness; and the gates, the
//!   version pin, the environment and the masking are tested by themselves.
//! - **The real runs** (`#[ignore]`) are refused unless the variable
//!   `TENAWA_REAL_AGENTS` names the agent, for example:
//!
//!   ```text
//!   TENAWA_REAL_AGENTS=opencode cargo test -p tenawa --test real_more_agents a_real_opencode -- --ignored --nocapture
//!   ```
//!
//!   No real run of this file has been made with it: the checks were proven
//!   with the stand-in only. What the four agents did when they were started
//!   by hand is in `docs/tracking/status.md`.
//!
//! # What a real run reads and leaves on the owner's side
//!
//! Every process of a run is started with a written environment and nothing
//! else (`env -i`, see [`Agent::environment`]): the space's folder of
//! programs and the operating system's own folders as `PATH`, the space's
//! tenawa folders, and the address of the terminal it runs in.
//!
//! - **`opencode`** needs nothing of the owner's: its home, its
//!   configuration, data, state and cache folders are folders of the space,
//!   and it then runs without a sign-in on OpenCode's free hosted model (seen
//!   by hand, 2026-11-25). The single gate opens it.
//! - **`agy`, `cursor-agent`, `grok`** are signed in through the owner's
//!   home, and none of them has a switch that moves the sign-in away from the
//!   rest of that home. Each needs a second, separate opt-in,
//!   `TENAWA_REAL_AGENTS_<AGENT>_READS_AND_WRITES_OWNER_HOME=yes`, and is
//!   refused without it with a notice ([`Agent::owner_home_notice`]) that
//!   says what the run reads and leaves there. What the notices say was seen
//!   by hand on one Mac; it is not complete.
//!
//! Settings of a real run (all optional), besides the gates:
//!
//! - `TENAWA_REAL_AGENTS_<AGENT>_PROGRAM`: the program. Left out: the agent's
//!   program name on the `PATH` of the test process.
//! - `TENAWA_REAL_AGENTS_<AGENT>_MODEL`: the model option's value. Left out:
//!   the cheapest one seen for that agent, or the agent's own default.
//! - `TENAWA_REAL_AGENTS_TIMEOUT_S`: how long one wait may take (default 120).
//!
//! `<AGENT>` is the agent's name in capitals with `_` for `-`
//! (`CURSOR_AGENT`).
//!
//! What a real run never does: it never edits a configuration file of the
//! agent, and what it shows of a screen goes through [`mask`].

mod common;

use common::{Service, cli_json};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};
use tenawa_testkit::EngineSpace;

// ---------------------------------------------------------------------------
// The gates

/// The variable that names the real agents a run may start.
const GATE: &str = "TENAWA_REAL_AGENTS";
/// The answer the second opt-in takes.
const OWNER_HOME_ANSWER: &str = "yes";
/// The operating system's own folders of programs: no folder a person
/// installs programs into.
const SYSTEM_FOLDERS: [&str; 4] = ["/usr/bin", "/bin", "/usr/sbin", "/sbin"];

/// Proof that the gate was asked and named this agent. Everything that
/// resolves, builds or starts a real program takes one.
struct Opened {
    agent: &'static Agent,
}

/// Proof that the second opt-in was given: the owner's home may be read and
/// written by the run.
struct OwnerHome {
    home: PathBuf,
}

/// Whether the gate's value names `agent`: a comma-separated list of agent
/// names; nothing else opens it (no `all`, no `1`).
fn gate_names(value: Option<&str>, agent: &str) -> bool {
    value.is_some_and(|list| list.split(',').any(|name| name.trim() == agent))
}

/// Refuse (by failing the test) unless `value` names the agent.
fn require_real_run_with(value: Option<&str>, name: &str) -> Opened {
    let agent = AGENTS.iter().find(|agent| agent.name == name).expect("an agent of this file");
    assert!(
        gate_names(value, name),
        "refusing to start a real {name}: it costs money or uses a hosted model, and it is the owner who \
         starts it by hand: set {GATE}={name} (and run with --ignored) to do it."
    );
    Opened { agent }
}

/// Refuse before anything is started, unless the variable names the agent.
fn require_real_run(name: &str) -> Opened {
    require_real_run_with(std::env::var(GATE).ok().as_deref(), name)
}

/// The name of an agent inside a variable name: `CURSOR_AGENT`.
fn in_capitals(name: &str) -> String {
    name.to_ascii_uppercase().replace('-', "_")
}

fn owner_home_variable(name: &str) -> String {
    format!("TENAWA_REAL_AGENTS_{}_READS_AND_WRITES_OWNER_HOME", in_capitals(name))
}

/// Refuse (by failing the test) unless the second opt-in was given for this
/// agent, with the notice of what the run reads and leaves.
fn require_owner_home_with(opened: &Opened, answer: Option<&str>, home: Option<&str>) -> OwnerHome {
    let agent = opened.agent;
    assert!(agent.owner_home, "{} needs nothing of the owner's home", agent.name);
    assert!(
        answer == Some(OWNER_HOME_ANSWER),
        "refusing to start a real {}:\n{}\nTo run it all the same, set {}={OWNER_HOME_ANSWER}.",
        agent.name,
        agent.owner_home_notice(),
        owner_home_variable(agent.name)
    );
    let home = home.filter(|home| home.starts_with('/')).expect("HOME names the owner's home folder");
    OwnerHome { home: PathBuf::from(home) }
}

fn require_owner_home(opened: &Opened) -> OwnerHome {
    require_owner_home_with(
        opened,
        std::env::var(owner_home_variable(opened.agent.name)).ok().as_deref(),
        std::env::var("HOME").ok().as_deref(),
    )
}

// ---------------------------------------------------------------------------
// The four agents

/// What this file knows about one agent.
struct Agent {
    /// The built-in definition's name, which is also the program's name.
    name: &'static str,
    /// What `<program> --version` begins with for the version these checks
    /// and switches were written for.
    confirmed_version: &'static str,
    /// Whether the agent is signed in through the owner's home.
    owner_home: bool,
    /// Whether the agent reports its state to the terminal by itself.
    reports_state: bool,
    /// The option that names the model, and the cheapest model seen.
    model: Option<(&'static str, &'static str)>,
    /// Variables of the agent's own that keep the owner's side out.
    switches: &'static [(&'static str, &'static str)],
    /// Variables that point a folder of the agent at a folder of the space.
    scratch_folders: &'static [&'static str],
    /// What a run reads and leaves in the owner's home (owner-home agents).
    reads_and_leaves: &'static str,
}

const AGENTS: [Agent; 4] = [
    Agent {
        name: "agy",
        confirmed_version: "1.5.16",
        owner_home: true,
        reports_state: true,
        model: Some(("--model", "gemini-3.8-flash-low")),
        switches: &[],
        scratch_folders: &[],
        reads_and_leaves: "It reads the owner's Antigravity settings, global instructions, skills, hooks and \
            MCP servers (`~/.gemini`): the CLI has no switch that keeps them out. It leaves a conversation \
            and a history line there, and, because the folder of a run is new each time, one more \
            trusted-folder entry in its settings for every run.",
    },
    Agent {
        name: "opencode",
        confirmed_version: "1.18.22",
        owner_home: false,
        reports_state: false,
        model: None,
        switches: &[
            ("OPENCODE_DISABLE_CLAUDE_CODE", "1"),
            ("OPENCODE_DISABLE_AUTOUPDATE", "1"),
            ("OPENCODE_DISABLE_EXTERNAL_SKILLS", "1"),
        ],
        scratch_folders: &["XDG_CONFIG_HOME", "XDG_DATA_HOME", "XDG_STATE_HOME", "XDG_CACHE_HOME"],
        reads_and_leaves: "",
    },
    Agent {
        name: "cursor-agent",
        confirmed_version: "2026.10.19",
        owner_home: true,
        reports_state: false,
        model: Some(("--model", "gpt-5.3-codex-low")),
        switches: &[],
        scratch_folders: &["CURSOR_CONFIG_DIR"],
        reads_and_leaves: "Its sign-in is found only with the owner's home (a scratch home is \"Not logged \
            in\"). The owner's `~/.cursor` is kept out (`CURSOR_CONFIG_DIR`), but the plug-in servers and \
            rules of the owner's account still reach the run. THE AGENT UPDATES ITSELF WHILE IT RUNS: on \
            2026-11-25 one run re-pointed `~/.local/bin/cursor-agent` and `~/.local/bin/agent` to a new \
            version without asking, and on a Mac where `~/.local/bin/cursor` is a link to `cursor-agent` \
            that left `cursor-agent` broken. No switch that turns the update off was found. It also \
            writes a compile cache under `~/Library/Caches`.",
    },
    Agent {
        name: "grok",
        confirmed_version: "grok 1.0.70",
        owner_home: true,
        reports_state: true,
        model: None,
        switches: &[
            ("GROK_CLAUDE_AGENTS_ENABLED", "0"),
            ("GROK_CLAUDE_HOOKS_ENABLED", "0"),
            ("GROK_CLAUDE_MCPS_ENABLED", "0"),
            ("GROK_CLAUDE_RULES_ENABLED", "0"),
            ("GROK_CLAUDE_SKILLS_ENABLED", "0"),
            ("GROK_CURSOR_AGENTS_ENABLED", "0"),
            ("GROK_CURSOR_HOOKS_ENABLED", "0"),
            ("GROK_CURSOR_MCPS_ENABLED", "0"),
            ("GROK_CURSOR_RULES_ENABLED", "0"),
            ("GROK_CURSOR_SKILLS_ENABLED", "0"),
            ("GROK_DISABLE_AUTOUPDATER", "1"),
        ],
        scratch_folders: &[],
        reads_and_leaves: "Its sign-in lives in its own home (`~/.grok`) together with its configuration, \
            hooks, skills, memory and sessions, and moving that home loses the sign-in: the run reads all \
            of them and leaves a session record there. The switches that keep the owner's Claude and \
            Cursor files out are names read from the program; that they work was not observed. Nobody has \
            seen a signed-in run of this agent through tenawa: a sign-in screen may open a browser tab.",
    },
];

impl Agent {
    /// What the second opt-in is refused with.
    fn owner_home_notice(&self) -> String {
        format!(
            "A run of {} is signed in through the owner's home and cannot be kept away from the rest of \
             it. {}",
            self.name, self.reads_and_leaves
        )
    }

    /// The whole environment of the agent's process: written here, nothing
    /// inherited. `home` is the owner's home for an agent that is signed in
    /// through it, and a folder of the space otherwise.
    fn environment(&self, space: &EngineSpace, owner: Option<&OwnerHome>) -> BTreeMap<String, String> {
        assert_eq!(
            self.owner_home,
            owner.is_some(),
            "{}: the owner's home is used only with its opt-in",
            self.name
        );
        let scratch = space.root().join(format!("{}-scratch", self.name));
        fs::create_dir_all(&scratch).unwrap();
        let home = owner.map_or_else(|| scratch.join("home"), |owner| owner.home.clone());
        let mut folders = vec![space.root().join("bin").display().to_string()];
        folders.extend(SYSTEM_FOLDERS.map(String::from));
        let mut env = BTreeMap::from([
            ("HOME".to_string(), home.display().to_string()),
            ("PATH".to_string(), folders.join(":")),
            ("SHELL".to_string(), "/bin/sh".to_string()),
            ("ZDOTDIR".to_string(), scratch.join("zdotdir").display().to_string()),
            ("LANG".to_string(), "en_US.UTF-8".to_string()),
            ("TERM".to_string(), "xterm-256color".to_string()),
            ("TENAWA_CONFIG_DIR".to_string(), space.config_dir().display().to_string()),
            ("TENAWA_DATA_DIR".to_string(), space.data_dir().display().to_string()),
            ("HC_SESSION".to_string(), space.session().to_string()),
        ]);
        for (key, value) in self.switches {
            env.insert((*key).to_string(), (*value).to_string());
        }
        for key in self.scratch_folders {
            env.insert((*key).to_string(), scratch.join(key.to_ascii_lowercase()).display().to_string());
        }
        env
    }

    /// The program of a real run: the variable's, or the agent's name on the
    /// `PATH` of the test process. The gate has been asked: it takes its proof.
    fn real_program(opened: &Opened, var: &dyn Fn(&str) -> Option<String>) -> PathBuf {
        let name = opened.agent.name;
        let variable = format!("TENAWA_REAL_AGENTS_{}_PROGRAM", in_capitals(name));
        if let Some(given) = var(&variable).filter(|given| !given.is_empty()) {
            return PathBuf::from(given);
        }
        let path = var("PATH").unwrap_or_default();
        path.split(':')
            .filter(|folder| !folder.is_empty())
            .map(|folder| Path::new(folder).join(name))
            .find(|candidate| candidate.is_file())
            .unwrap_or_else(|| panic!("no program `{name}` on the PATH; set {variable}"))
    }

    /// The extra arguments of a run: the model, when the agent has an option
    /// for it.
    fn extra_args(&self, var: &dyn Fn(&str) -> Option<String>) -> Vec<String> {
        let Some((option, cheapest)) = self.model else { return Vec::new() };
        let model = var(&format!("TENAWA_REAL_AGENTS_{}_MODEL", in_capitals(self.name)))
            .filter(|model| !model.is_empty())
            .unwrap_or_else(|| cheapest.to_string());
        vec![option.to_string(), model]
    }
}

/// The variables of a terminal that the agent's process keeps: the address
/// of the terminal it runs in (the engine sets them for every terminal).
const KEPT_FROM_THE_TERMINAL: [&str; 2] = ["HC_TERMINAL_ID", "HC_TERMINAL_SOCKET"];

fn sh_quote(text: &str) -> String {
    format!("'{}'", text.replace('\'', "'\\''"))
}

/// Write a program file (mode 0755) through a child of its own, as the test
/// kit does (a file this process holds open for writing cannot be run on Linux).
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

/// Put, under the agent's name and first on the search path of the space's
/// terminals, a program that starts `program` with the written environment
/// and nothing else. The built-in definition names the agent's program
/// without a folder, so it is this one that `start_session` starts.
fn install_clean_start(space: &EngineSpace, agent: &Agent, program: &Path, env: &BTreeMap<String, String>) {
    let mut line = String::from("exec /usr/bin/env -i");
    for (key, value) in env {
        line.push_str(&format!(" {key}={}", sh_quote(value)));
    }
    for key in KEPT_FROM_THE_TERMINAL {
        line.push_str(&format!(" {key}=\"${{{key}:-}}\""));
    }
    line.push_str(&format!(" {} \"$@\"\n", sh_quote(&program.display().to_string())));
    write_executable(&space.root().join("bin").join(agent.name), &format!("#!/bin/sh\n{line}"));
}

/// What the program says its version is, asked in a scratch environment:
/// nothing of the owner's is read or written for it.
fn version_of(program: &Path, space: &EngineSpace) -> String {
    let scratch = space.root().join("version-scratch");
    fs::create_dir_all(&scratch).unwrap();
    let output = Command::new(program)
        .arg("--version")
        .env_clear()
        .env("HOME", &scratch)
        .env("PATH", SYSTEM_FOLDERS.join(":"))
        .current_dir(&scratch)
        .stdin(Stdio::null())
        .output()
        .unwrap_or_else(|error| panic!("`{} --version` could not be run: {error}", program.display()));
    String::from_utf8_lossy(&output.stdout).trim().to_string()
}

/// Refuse (by failing the test) another version than the confirmed one: the
/// switches, the notices and the argument form were looked at for that one.
fn require_confirmed_version(agent: &Agent, program: &Path, space: &EngineSpace) {
    let said = version_of(program, space);
    assert!(
        said.starts_with(agent.confirmed_version),
        "refusing to start this {}: it says it is `{}`, and what this file knows about it was looked at \
         for `{}` only. Look again (its help, what it does with a prompt that names a subcommand, its \
         switches), then change `confirmed_version`.",
        agent.name,
        mask(&said),
        agent.confirmed_version
    );
}

// ---------------------------------------------------------------------------
// What is shown

/// The longest line that is shown.
const SHOWN_LINE: usize = 300;

/// Text that may be shown: what names the owner is replaced, lines that
/// carry an address are dropped, long runs of letters and digits that could
/// be a credential are replaced, and lines are cut.
fn mask(text: &str) -> String {
    let mut owner: Vec<String> = ["HOME", "USER", "LOGNAME"]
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
            if line.contains('@') {
                return "[a line with an address]".to_string();
            }
            let mut line = line.to_string();
            for name in owner {
                line = line.replace(name.as_str(), "[owner]");
            }
            let line: String = line
                .split(' ')
                .map(|word| {
                    let credential_like = word.len() >= 24
                        && word.chars().all(|c| c.is_ascii_alphanumeric() || "-_.=+/".contains(c))
                        && word.chars().any(|c| c.is_ascii_digit())
                        && !word.contains('/');
                    if credential_like { "[long word]" } else { word }
                })
                .collect::<Vec<_>>()
                .join(" ");
            line.chars().take(SHOWN_LINE).collect()
        })
        .collect::<Vec<_>>()
        .join("\n")
}

// ---------------------------------------------------------------------------
// The checks of a run (the same for a real agent and for the stand-in)

/// A word the agent is asked to write backwards: the answer is then a word
/// that the prompt itself does not hold, so seeing it is seeing an answer.
const FIRST_PROMPT: &str =
    "Write the word gnop backwards. Reply with that one word and nothing else. Use no tools.";
const FIRST_ANSWER: &str = "pong";
const SECOND_PROMPT: &str = "Now write the word gnip backwards. Reply with that one word and nothing else.";
const SECOND_ANSWER: &str = "ping";

fn must(space: &EngineSpace, words: &[&str]) -> Value {
    let (code, value) = cli_json(space, words);
    assert_eq!(code, 0, "`tenawa {}` failed: {value}", words.join(" "));
    value
}

fn row_of(space: &EngineSpace, id: &str) -> Option<Value> {
    let (_, rows) = cli_json(space, &["ls", "--json"]);
    rows.as_array()?.iter().find(|row| row["id"] == id).cloned()
}

fn look(space: &EngineSpace, id: &str) -> Value {
    must(space, &["look", "--id", id, "--lines", "200"])
}

/// Poll `check` for at most `limit`.
fn within<T>(limit: Duration, what: &str, mut check: impl FnMut() -> Option<T>) -> T {
    let started = Instant::now();
    loop {
        if let Some(value) = check() {
            return value;
        }
        assert!(started.elapsed() < limit, "timed out after {limit:?} waiting for: {what}");
        std::thread::sleep(Duration::from_millis(200));
    }
}

/// One run through tenawa: start by the built-in definition, recognition,
/// the prompt, the state, an answer to a typed line, and the alert line.
/// `limit` is how long one wait may take.
fn check_through_tenawa(space: &EngineSpace, agent: &Agent, extra_args: &[String], limit: Duration) {
    let folder = space.root().join("work");
    fs::create_dir_all(&folder).unwrap();
    let screen_of = |id: &str| look(space, id)["screen"].as_str().unwrap_or_default().to_string();
    let shown = |id: &str| mask(&screen_of(id));

    // 1. Started by the built-in definition, with the prompt handed over.
    let input = json!({"name": "real-run", "folder": folder, "agent": agent.name, "prompt": FIRST_PROMPT,
                       "bypass": false, "args": extra_args});
    let started = must(space, &["start_session", "--json", &input.to_string()]);
    assert_eq!(started["agent"], agent.name, "{started}");
    assert_eq!(started["prompt_sent"], true, "{started}");
    let id = started["id"].as_str().unwrap().to_string();

    // 2. Recognized as that agent.
    within(limit, "tenawa to know the session as this agent", || {
        row_of(space, &id).is_some_and(|row| row["agent"] == agent.name).then_some(())
    });

    // 3. The prompt arrived and was answered. A question about trusting the
    //    folder that stands in the way is answered once with Enter.
    let mut trust_answered = false;
    within(limit, "the answer to the first prompt on the screen", || {
        let seen = look(space, &id);
        let screen = seen["screen"].as_str().unwrap_or_default();
        if !trust_answered && screen.to_ascii_lowercase().contains("trust") && !screen.contains(FIRST_ANSWER)
        {
            let press = json!({"id": id, "keys": ["enter"], "screen_token": seen["screen_token"]});
            let _ = cli_json(space, &["press", "--json", &press.to_string()]);
            trust_answered = true;
        }
        screen.contains(FIRST_ANSWER).then_some(())
    });
    assert!(screen_of(&id).contains("gnop"), "the prompt is not on the screen:\n{}", shown(&id));

    // 4. The state: an agent that reports comes to `done`; one that does not
    //    stays `unknown`, whatever it does.
    let turn_of = |id: &str| row_of(space, id).and_then(|row| row["turn"].as_u64()).unwrap_or(0);
    if agent.reports_state {
        within(limit, "the state `done` after the first turn", || {
            row_of(space, &id)
                .is_some_and(|row| row["state"] == "done" || row["state"] == "idle")
                .then_some(())
        });
    } else {
        assert_eq!(row_of(space, &id).unwrap()["state"], "unknown", "{}", shown(&id));
    }

    // 5. A typed line starts a turn and is answered.
    let turn_before = turn_of(&id);
    must(space, &["say", "--json", &json!({"id": id, "text": SECOND_PROMPT}).to_string()]);
    within(limit, "the answer to the typed line on the screen", || {
        screen_of(&id).contains(SECOND_ANSWER).then_some(())
    });
    if agent.reports_state {
        within(limit, "a new turn to be counted after the typed line", || {
            (turn_of(&id) > turn_before && row_of(space, &id).is_some_and(|row| row["state"] == "done"))
                .then_some(())
        });
    }

    // 6. The alert line. An agent that reports its state is typed to and
    //    takes a turn; one that reports none is refused (a shell would run
    //    the line as a command).
    let target = must(space, &["alert_targets", "--action", "add", "--kind", "terminal", "--value", &id]);
    let target_id = target["target"]["target_id"].as_str().unwrap().to_string();
    if agent.reports_state {
        let turn_before = turn_of(&id);
        install_waiter(space);
        let waiter = json!({"name": "needs-an-answer", "folder": folder, "agent": "waiter", "bypass": false});
        let waiting = must(space, &["start_session", "--json", &waiter.to_string()]);
        within(limit, "the alert line on the agent's screen", || {
            screen_of(&id).contains("[tenawa alert]").then_some(())
        });
        within(limit, "a turn of the agent after the alert line", || {
            (turn_of(&id) > turn_before).then_some(())
        });
        must(space, &["end_session", "--id", waiting["id"].as_str().unwrap()]);
    } else {
        let (_, tested) = cli_json(space, &["alert_targets", "--action", "test", "--target_id", &target_id]);
        assert_eq!((&tested["ok"], &tested["error"]), (&json!(false), &json!("refused")), "{tested}");
    }

    must(space, &["end_session", "--id", &id]);
}

/// A session that waits with a question (it reports `blocked`), so that the
/// service has something to alert about.
fn install_waiter(space: &EngineSpace) {
    let program = space.root().join("bin").join("waiter");
    write_executable(
        &program,
        "#!/bin/sh\nprintf '\\033]7501;state=working\\033\\\\'\nsleep 1\necho 'Which database?'\n\
         printf '\\033]7501;state=blocked:kind=question\\033\\\\'\nwhile IFS= read -r _; do :; done\n",
    );
    let agents = space.config_dir().join("agents");
    fs::create_dir_all(&agents).unwrap();
    fs::write(
        agents.join("waiter.toml"),
        format!("name = \"waiter\"\nprograms = [\"waiter\"]\ncommand = [\"{}\"]\n", program.display()),
    )
    .unwrap();
}

fn timeout() -> Duration {
    let seconds = std::env::var("TENAWA_REAL_AGENTS_TIMEOUT_S").ok().and_then(|text| text.parse().ok());
    Duration::from_secs(seconds.unwrap_or(120))
}

/// The whole of a real run, once the gates have been asked.
fn real_run(opened: &Opened, owner: Option<&OwnerHome>) {
    let agent = opened.agent;
    let var = |name: &str| std::env::var(name).ok();
    let space = EngineSpace::start().unwrap();
    let _service = Service::start(&space);
    let program = Agent::real_program(opened, &var);
    require_confirmed_version(agent, &program, &space);
    install_clean_start(&space, agent, &program, &agent.environment(&space, owner));
    check_through_tenawa(&space, agent, &agent.extra_args(&var), timeout());
}

// ---------------------------------------------------------------------------
// The real runs. Each asks the gate first; the three that are signed in
// through the owner's home ask for the second opt-in next.

#[test]
#[ignore = "starts the real OpenCode on its hosted free model; the owner runs it by hand"]
fn a_real_opencode_is_started_takes_its_prompt_and_a_typed_line_and_reports_no_state() {
    let opened = require_real_run("opencode");
    real_run(&opened, None);
}

#[test]
#[ignore = "starts the real Antigravity CLI with the owner's sign-in and home; the owner runs it by hand"]
fn a_real_agy_is_started_reports_its_state_and_takes_a_turn_on_an_alert_line() {
    let opened = require_real_run("agy");
    let home = require_owner_home(&opened);
    real_run(&opened, Some(&home));
}

#[test]
#[ignore = "starts the real Cursor agent with the owner's sign-in and home (it may update itself); the owner runs it by hand"]
fn a_real_cursor_agent_is_started_takes_its_prompt_and_a_typed_line_and_reports_no_state() {
    let opened = require_real_run("cursor-agent");
    let home = require_owner_home(&opened);
    real_run(&opened, Some(&home));
}

#[test]
#[ignore = "starts the real Grok Build with the owner's sign-in and home; the owner runs it by hand"]
fn a_real_grok_is_started_reports_its_state_and_takes_a_turn_on_an_alert_line() {
    let opened = require_real_run("grok");
    let home = require_owner_home(&opened);
    real_run(&opened, Some(&home));
}

// ---------------------------------------------------------------------------
// The harness tests: no real agent

/// A program that plays an agent: it writes down the arguments and the
/// environment it got, answers the two prompts of the checks and the alert
/// line, and reports its state when `@REPORTS@` is 1. No model, no network.
const PLAYS_AN_AGENT: &str = r#"#!/bin/sh
rec='@REC@'; reports=@REPORTS@
if [ "${1:-}" = --version ]; then echo '@VERSION@'; exit 0; fi
report() { if [ "$reports" = 1 ]; then printf '\033]7501;%s\033\\' "$1"; fi; }
answer() { case "$1" in *gnop*) echo pong ;; *gnip*) echo ping ;; *'tenawa alert'*) echo 'saw the alert' ;; *) echo ok ;; esac; }
/usr/bin/env > "$rec/env"
printf '%s\0' "$@" > "$rec/argv"
report state=working
for a in "$@"; do printf 'ARG: %s\n' "$a"; done
answer "$*"
report state=done
while IFS= read -r line; do
  report state=working
  printf 'RECEIVED: %s\n' "$line"
  answer "$line"
  report state=done
done
"#;

/// Write the program that plays `agent` (saying it is `version`) and return
/// its path and the folder it writes its arguments and environment into.
///
/// The program is a launcher that starts the script under the agent's own
/// name (`exec -a`, as the launcher of the real Cursor agent does), so that
/// the engine reports a program that was started as `agy`, `grok` and so on,
/// and the built-in definition recognizes it as it recognizes the real one.
fn install_player(space: &EngineSpace, agent: &Agent, version: &str) -> (PathBuf, PathBuf) {
    let rec = space.root().join(format!("{}-rec", agent.name));
    fs::create_dir_all(&rec).unwrap();
    let script = space.root().join(format!("plays-{}.sh", agent.name));
    let text = PLAYS_AN_AGENT
        .replace("@REC@", &rec.display().to_string())
        .replace("@REPORTS@", if agent.reports_state { "1" } else { "0" })
        .replace("@VERSION@", version);
    write_executable(&script, &text);
    let program = space.root().join(format!("plays-{}", agent.name));
    let launcher = format!(
        "#!/bin/bash\nexec -a {} /bin/sh {} \"$@\"\n",
        sh_quote(agent.name),
        sh_quote(&script.display().to_string())
    );
    write_executable(&program, &launcher);
    (program, rec)
}

/// The programs that play an agent need `bash` (for `exec -a`).
#[allow(clippy::print_stdout)]
fn bash_is_missing() -> bool {
    if Path::new("/bin/bash").is_file() {
        return false;
    }
    println!("SKIPPED: /bin/bash is not on this computer");
    true
}

fn agent(name: &str) -> &'static Agent {
    AGENTS.iter().find(|agent| agent.name == name).unwrap()
}

/// The opt-ins a harness test stands in for (the real runs ask the variables).
fn opened_for_a_test(name: &str) -> Opened {
    require_real_run_with(Some(name), name)
}

fn failure_of(check: impl FnOnce()) -> Option<String> {
    let caught = std::panic::catch_unwind(std::panic::AssertUnwindSafe(check));
    caught.err().map(|payload| {
        payload
            .downcast_ref::<String>()
            .cloned()
            .or_else(|| payload.downcast_ref::<&str>().map(|text| (*text).to_string()))
            .unwrap_or_default()
    })
}

#[test]
fn only_the_variable_naming_the_agent_opens_a_real_run() {
    for name in ["agy", "opencode", "cursor-agent", "grok"] {
        assert!(gate_names(Some(name), name));
        assert!(gate_names(Some(&format!("codex, {name}")), name));
        for closed in [None, Some(""), Some("1"), Some("all"), Some("true"), Some("codex"), Some("cursor")] {
            assert!(!gate_names(closed, name), "{closed:?} opened {name}");
            let refused = failure_of(|| {
                require_real_run_with(closed, name);
            });
            assert!(refused.is_some_and(|why| why.contains("refusing to start a real")), "{closed:?} {name}");
        }
    }
}

#[test]
fn the_agents_signed_in_through_the_owners_home_need_the_second_opt_in_and_say_what_they_read_and_leave() {
    for name in ["agy", "cursor-agent", "grok"] {
        let opened = opened_for_a_test(name);
        for answer in [None, Some(""), Some("1"), Some("true"), Some("YES")] {
            let refused = failure_of(|| {
                require_owner_home_with(&opened, answer, Some("/Users/someone"));
            })
            .unwrap_or_else(|| panic!("{name} was opened by {answer:?}"));
            assert!(refused.contains(&owner_home_variable(name)), "{refused}");
            assert!(refused.contains("owner's home"), "{refused}");
        }
        let home = require_owner_home_with(&opened, Some("yes"), Some("/Users/someone"));
        assert_eq!(home.home, Path::new("/Users/someone"));
    }
    // What each notice must not leave out.
    assert!(agent("cursor-agent").owner_home_notice().contains("UPDATES ITSELF"));
    assert!(agent("agy").owner_home_notice().contains("trusted-folder entry"));
    assert!(agent("grok").owner_home_notice().contains("session record"));
    assert_eq!(
        owner_home_variable("cursor-agent"),
        "TENAWA_REAL_AGENTS_CURSOR_AGENT_READS_AND_WRITES_OWNER_HOME"
    );
    // OpenCode needs nothing of the owner's home, and is not given it.
    assert!(!agent("opencode").owner_home);
    let refused = failure_of(|| {
        require_owner_home_with(&opened_for_a_test("opencode"), Some("yes"), Some("/Users/someone"));
    });
    assert!(refused.is_some());
}

#[test]
fn the_environment_of_an_agents_process_is_written_and_holds_the_owners_home_only_with_its_opt_in() {
    let space = EngineSpace::new().unwrap();
    let root = space.root().display().to_string();
    let owner = OwnerHome { home: PathBuf::from("/Users/someone") };
    for agent in &AGENTS {
        let env = agent.environment(&space, agent.owner_home.then_some(&owner));
        if agent.owner_home {
            assert_eq!(env["HOME"], "/Users/someone", "{}", agent.name);
        } else {
            assert!(env["HOME"].starts_with(&root), "{}: {}", agent.name, env["HOME"]);
        }
        assert_eq!(env["PATH"], format!("{root}/bin:/usr/bin:/bin:/usr/sbin:/sbin"), "{}", agent.name);
        // Every other folder it is given is a folder of the space.
        for (key, value) in &env {
            let folder = value.starts_with('/') && !["HOME", "PATH", "SHELL"].contains(&key.as_str());
            assert!(!folder || value.starts_with(&root), "{} {key}={value}", agent.name);
        }
        // The owner's home is refused where the opt-in was not asked, and the other way round.
        let wrong = failure_of(|| {
            agent.environment(&space, (!agent.owner_home).then_some(&owner));
        });
        assert!(wrong.is_some(), "{}", agent.name);
    }
    let opencode = agent("opencode").environment(&space, None);
    for key in ["XDG_CONFIG_HOME", "XDG_DATA_HOME", "XDG_STATE_HOME", "XDG_CACHE_HOME"] {
        assert!(opencode[key].starts_with(&root), "{key}");
    }
    assert_eq!(opencode["OPENCODE_DISABLE_CLAUDE_CODE"], "1");
    assert!(agent("cursor-agent").environment(&space, Some(&owner))["CURSOR_CONFIG_DIR"].starts_with(&root));
}

#[test]
fn a_program_of_another_version_than_the_confirmed_one_is_refused() {
    if bash_is_missing() {
        return;
    }
    let space = EngineSpace::new().unwrap();
    for agent in &AGENTS {
        let (program, _) = install_player(&space, agent, agent.confirmed_version);
        require_confirmed_version(agent, &program, &space);
        let (program, _) = install_player(&space, agent, "9.9.9");
        let refused = failure_of(|| require_confirmed_version(agent, &program, &space));
        assert!(refused.is_some_and(|why| why.contains("refusing to start this")), "{}", agent.name);
    }
}

#[test]
fn the_program_of_a_run_is_the_variables_or_the_one_on_the_path() {
    let space = EngineSpace::new().unwrap();
    let opened = opened_for_a_test("agy");
    let on_path = space.root().join("bin").join("agy");
    write_executable(&on_path, "#!/bin/sh\n");
    let path = format!("/nowhere:{}", space.root().join("bin").display());
    let found = Agent::real_program(&opened, &|name| (name == "PATH").then(|| path.clone()));
    assert_eq!(found, on_path);
    let given = Agent::real_program(&opened, &|name| {
        (name == "TENAWA_REAL_AGENTS_AGY_PROGRAM").then(|| "/opt/agy".to_string())
    });
    assert_eq!(given, Path::new("/opt/agy"));
    // The model: the cheapest one seen, or the variable's; none for an agent without the option.
    let none = |_: &str| None;
    assert_eq!(agent("agy").extra_args(&none), ["--model", "gemini-3.8-flash-low"]);
    let fast = |name: &str| (name == "TENAWA_REAL_AGENTS_CURSOR_AGENT_MODEL").then(|| "auto".to_string());
    assert_eq!(agent("cursor-agent").extra_args(&fast), ["--model", "auto"]);
    assert!(agent("opencode").extra_args(&none).is_empty());
}

#[test]
fn what_is_shown_of_a_screen_names_no_owner_and_carries_no_address_or_long_secret() {
    let owner = vec!["/Users/someone".to_string(), "someone".to_string()];
    let shown = mask_with(
        "cwd /Users/someone/work\nsigned in as someone@example.com (Ultra)\ntoken sk-abc123DEF456ghi789JKL012mno\n\
         a path /private/tmp/aaaaaaaaaaaaaaaaaaaaaaaa1 stays\nplain words stay",
        &owner,
    );
    assert_eq!(
        shown,
        "cwd [owner]/work\n[a line with an address]\ntoken [long word]\n\
         a path /private/tmp/aaaaaaaaaaaaaaaaaaaaaaaa1 stays\nplain words stay"
    );
    assert_eq!(mask_with(&"x".repeat(400), &owner).chars().count(), SHOWN_LINE);
}

/// The checks of a real run, gone through by a program that plays each agent:
/// started by the built-in definition through the clean start, the prompt in
/// the form of that definition, the state (or none), a typed line, the alert
/// line (typed to an agent that reports, refused for one that does not).
#[test]
fn the_checks_of_a_real_run_pass_on_a_program_that_plays_each_agent() {
    if bash_is_missing() {
        return;
    }
    for agent in &AGENTS {
        let space = EngineSpace::start().unwrap();
        let _service = Service::start(&space);
        let (program, rec) = install_player(&space, agent, agent.confirmed_version);
        let owner = OwnerHome { home: space.root().join("stands-for-the-owners-home") };
        let env = agent.environment(&space, agent.owner_home.then_some(&owner));
        install_clean_start(&space, agent, &program, &env);
        require_confirmed_version(agent, &program, &space);
        let extra = agent.extra_args(&|_| None);
        check_through_tenawa(&space, agent, &extra, Duration::from_secs(30));

        // The arguments it got are the built-in definition's, with the prompt whole.
        let argv = fs::read_to_string(rec.join("argv")).unwrap();
        let argv: Vec<&str> = argv.split('\0').filter(|item| !item.is_empty()).collect();
        let prompt_form: Vec<String> = match agent.name {
            "agy" => vec![format!("--prompt-interactive={FIRST_PROMPT}")],
            "opencode" => vec![format!("--prompt={FIRST_PROMPT}")],
            "cursor-agent" => vec!["agent".to_string(), "--".to_string(), FIRST_PROMPT.to_string()],
            _ => vec!["--".to_string(), FIRST_PROMPT.to_string()],
        };
        let expected: Vec<String> = extra.iter().cloned().chain(prompt_form).collect();
        assert_eq!(argv, expected, "{}", agent.name);

        // The environment it got is the written one and the terminal's address, nothing else.
        let got = fs::read_to_string(rec.join("env")).unwrap();
        let got: BTreeSet<&str> = got
            .lines()
            .filter_map(|line| line.split_once('=').map(|(key, _)| key))
            .filter(|key| !["PWD", "SHLVL", "_", "OLDPWD"].contains(key))
            .collect();
        let written: BTreeSet<&str> =
            env.keys().map(String::as_str).chain(KEPT_FROM_THE_TERMINAL.iter().copied()).collect();
        assert_eq!(got, written, "{}", agent.name);
    }
}

/// The built-in `claude` takes at its start only a prompt that cannot be read
/// as a command name (Claude Code would run one that names a subcommand).
/// What a caller sees of both cases, gone through with a program that plays
/// the agent. A prompt of one word: `start_session` answers
/// `prompt_sent: false`, the program got no argument at all, and the prompt
/// arrives by `say`. A prompt of several words: `prompt_sent: true`, and the
/// program got it whole behind `--`.
#[test]
fn the_builtin_claude_takes_a_prompt_of_several_words_at_its_start_and_a_one_word_prompt_by_say() {
    if bash_is_missing() {
        return;
    }
    let space = EngineSpace::start().unwrap();
    let _service = Service::start(&space);
    let plays = Agent { name: "claude", reports_state: true, ..blank_agent() };
    let (program, rec) = install_player(&space, &plays, "0.0.0");
    // Under the name `claude`, first on the search path of the space's terminals.
    write_executable(
        &space.root().join("bin").join("claude"),
        &format!("#!/bin/sh\nexec {} \"$@\"\n", sh_quote(&program.display().to_string())),
    );
    let folder = space.root().join("work");
    fs::create_dir_all(&folder).unwrap();
    for (prompt, handed_over) in [("purge", false), (FIRST_PROMPT, true)] {
        let input = json!({"folder": folder, "agent": "claude", "prompt": prompt, "bypass": false});
        let started = must(&space, &["start_session", "--json", &input.to_string()]);
        assert_eq!(
            (&started["agent"], &started["prompt_sent"]),
            (&json!("claude"), &json!(handed_over)),
            "{prompt:?}: {started}"
        );
        let id = started["id"].as_str().unwrap().to_string();
        let screen_of = |id: &str| look(&space, id)["screen"].as_str().unwrap_or_default().to_string();
        within(Duration::from_secs(30), "the agent to be ready", || {
            row_of(&space, &id)
                .is_some_and(|row| row["agent"] == "claude" && row["state"] == "done")
                .then_some(())
        });
        let argv = fs::read_to_string(rec.join("argv")).unwrap();
        let argv: Vec<&str> = argv.split('\0').filter(|item| !item.is_empty()).collect();
        if handed_over {
            // The program got the prompt whole, as one argument behind the marker.
            assert_eq!(argv, ["--", prompt], "{prompt:?}");
            within(Duration::from_secs(30), "the answer to the prompt on the screen", || {
                screen_of(&id).contains(FIRST_ANSWER).then_some(())
            });
        } else {
            // Nothing of the prompt reached the program: no argument, nothing on the screen.
            // (`printf` with no argument writes its format once: one empty item.)
            assert!(argv.is_empty(), "{prompt:?}: {argv:?}");
            assert!(!screen_of(&id).contains(prompt), "{}", mask(&screen_of(&id)));
            // The caller sends it once the agent is ready.
            must(&space, &["say", "--json", &json!({"id": id, "text": prompt}).to_string()]);
            within(Duration::from_secs(30), "the prompt to arrive by say", || {
                screen_of(&id).contains(&format!("RECEIVED: {prompt}")).then_some(())
            });
        }
        must(&space, &["end_session", "--id", &id]);
    }
}

/// The built-in `cursor-agent` takes at its start only a prompt of several
/// words, as `claude` does: with the variable `CURSOR_CLI` in its environment
/// the real program was seen to run `status` for `cursor-agent agent -- status`
/// (2026-11-25), so a prompt of one word is never on its command line. What a
/// caller sees of both cases, gone through with a program that plays the
/// agent (it reports no state, as the real one). A prompt of one word:
/// `start_session` answers `prompt_sent: false`, the program got no argument
/// at all, and the prompt arrives by `say`. A prompt of several words:
/// `prompt_sent: true`, and the program got `agent`, `--` and the prompt whole.
#[test]
fn the_builtin_cursor_agent_takes_a_prompt_of_several_words_at_its_start_and_a_one_word_prompt_by_say() {
    if bash_is_missing() {
        return;
    }
    let space = EngineSpace::start().unwrap();
    let _service = Service::start(&space);
    let plays = Agent { name: "cursor-agent", reports_state: false, ..blank_agent() };
    let (program, rec) = install_player(&space, &plays, "0.0.0");
    // Under the name `cursor-agent`, first on the search path of the space's terminals.
    write_executable(
        &space.root().join("bin").join("cursor-agent"),
        &format!("#!/bin/sh\nexec {} \"$@\"\n", sh_quote(&program.display().to_string())),
    );
    let folder = space.root().join("work");
    fs::create_dir_all(&folder).unwrap();
    for (prompt, handed_over) in [("status", false), (FIRST_PROMPT, true)] {
        let input = json!({"folder": folder, "agent": "cursor-agent", "prompt": prompt, "bypass": false});
        let started = must(&space, &["start_session", "--json", &input.to_string()]);
        assert_eq!(
            (&started["agent"], &started["prompt_sent"]),
            (&json!("cursor-agent"), &json!(handed_over)),
            "{prompt:?}: {started}"
        );
        let id = started["id"].as_str().unwrap().to_string();
        let screen_of = |id: &str| look(&space, id)["screen"].as_str().unwrap_or_default().to_string();
        within(Duration::from_secs(30), "tenawa to know the session as this agent", || {
            row_of(&space, &id).is_some_and(|row| row["agent"] == "cursor-agent").then_some(())
        });
        if handed_over {
            within(Duration::from_secs(30), "the answer to the prompt on the screen", || {
                screen_of(&id).contains(FIRST_ANSWER).then_some(())
            });
            // The program got `agent`, `--` and the prompt whole, as one argument.
            let argv = fs::read_to_string(rec.join("argv")).unwrap();
            let argv: Vec<&str> = argv.split('\0').filter(|item| !item.is_empty()).collect();
            assert_eq!(argv, ["agent", "--", prompt], "{prompt:?}");
        } else {
            // The program answers `ok` to a start with no prompt (it has none to answer).
            within(Duration::from_secs(30), "the agent to be ready", || {
                screen_of(&id).lines().any(|line| line.trim() == "ok").then_some(())
            });
            // Nothing of the prompt reached the program: no argument, nothing on the screen.
            // (`printf` with no argument writes its format once: one empty item.)
            let argv = fs::read_to_string(rec.join("argv")).unwrap();
            let argv: Vec<&str> = argv.split('\0').filter(|item| !item.is_empty()).collect();
            assert!(argv.is_empty(), "{prompt:?}: {argv:?}");
            assert!(!screen_of(&id).contains(prompt), "{}", mask(&screen_of(&id)));
            // The caller sends it once the agent is ready.
            must(&space, &["say", "--json", &json!({"id": id, "text": prompt}).to_string()]);
            within(Duration::from_secs(30), "the prompt to arrive by say", || {
                screen_of(&id).contains(&format!("RECEIVED: {prompt}")).then_some(())
            });
        }
        must(&space, &["end_session", "--id", &id]);
    }
}

/// An agent description with nothing in it, for a stand-in that is none of the four.
fn blank_agent() -> Agent {
    Agent {
        name: "",
        confirmed_version: "",
        owner_home: false,
        reports_state: false,
        model: None,
        switches: &[],
        scratch_folders: &[],
        reads_and_leaves: "",
    }
}

/// The ignored tests of a source text: the name, and the first two
/// statements of the body (the same scan as in `real_agents.rs`).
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
fn every_real_run_asks_the_gate_first_and_the_second_opt_in_next_where_the_owners_home_is_used() {
    // The text of this very file: a test that is marked as ignored starts a
    // real agent, and its first statement must be the call of the gate.
    let found = ignored_tests(include_str!("real_more_agents.rs"));
    let names: Vec<&str> = found.iter().map(|(name, _, _)| name.as_str()).collect();
    assert_eq!(
        names,
        [
            "a_real_opencode_is_started_takes_its_prompt_and_a_typed_line_and_reports_no_state",
            "a_real_agy_is_started_reports_its_state_and_takes_a_turn_on_an_alert_line",
            "a_real_cursor_agent_is_started_takes_its_prompt_and_a_typed_line_and_reports_no_state",
            "a_real_grok_is_started_reports_its_state_and_takes_a_turn_on_an_alert_line"
        ],
        "the real runs of this file changed: look at what each one starts"
    );
    for ((_, first, second), name) in found.iter().zip(["opencode", "agy", "cursor-agent", "grok"]) {
        assert_eq!(
            first,
            &format!("let opened = require_real_run(\"{name}\");"),
            "{name}: the gate is not first"
        );
        if agent(name).owner_home {
            assert_eq!(second, "let home = require_owner_home(&opened);", "{name}: no second opt-in");
        } else {
            assert_eq!(second, "real_run(&opened, None);", "{name}");
        }
    }
}
