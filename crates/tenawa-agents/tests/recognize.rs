#![cfg(unix)]
//! Recognizing which agent definition a running program belongs to.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use common::Scratch;
use std::process::Stdio;
use std::time::{Duration, Instant};
use tenawa_agents::AgentSet;
use tenawa_testkit::EngineSpace;

fn argv(items: &[&str]) -> Vec<String> {
    items.iter().map(|item| (*item).to_string()).collect()
}

/// The built-ins plus two user definitions: `robo` (may run under python3)
/// and `plain` (no interpreters).
fn agents(folder: &Scratch) -> AgentSet {
    folder.write(
        "robo.toml",
        "name = \"robo\"\nprograms = [\"robo\", \"my-very-long-agent-name\"]\n\
         interpreters = [\"python3\"]\ncommand = [\"robo\"]\n",
    );
    folder.write("plain.toml", "name = \"plain\"\nprograms = [\"plain\"]\ncommand = [\"plain\"]\n");
    let agents = AgentSet::load(folder.path());
    assert!(agents.rejected().is_empty(), "{:?}", agents.rejected());
    agents
}

/// `(program name as the OS has it, full argument vector, expected agent)`
type Case = (&'static str, &'static [&'static str], Option<&'static str>);

fn check(cases: &[Case]) {
    let folder = Scratch::new("recognize");
    let agents = agents(&folder);
    for (program, arguments, expected) in cases {
        assert_eq!(agents.agent_for(program, &argv(arguments)), *expected, "{program} {arguments:?}");
    }
}

#[test]
fn the_name_the_os_reports_identifies_the_agent() {
    check(&[
        ("claude", &[], Some("claude")),
        ("codex", &["-"], Some("codex")),
        ("robo", &["something-else"], Some("robo")),
        // Given as a path, its file name counts.
        ("/usr/local/bin/claude", &[], Some("claude")),
    ]);
}

#[test]
fn the_name_it_was_started_under_identifies_the_agent() {
    check(&[
        // macOS names a linked program after the file the link points at
        // (seen for Claude Code: `2.1.326`).
        ("2.1.326", &["/Users/u/.local/bin/claude", "--dangerously-skip-permissions"], Some("claude")),
        ("2.1.326", &["claude"], Some("claude")),
        // The OS cuts long names short; the name it was started under is whole.
        ("my-very-long-ag", &["/opt/bin/my-very-long-agent-name"], Some("robo")),
    ]);
}

/// What a real engine (0.1.22, macOS) reported about the foreground program of
/// each later built-in when tenawa had started it (2026-11-25).
#[test]
fn the_later_builtins_are_recognized_from_what_the_engine_reported_about_them() {
    check(&[
        ("agy", &["agy", "--model", "m", "--prompt-interactive=hello"], Some("agy")),
        ("opencode", &["opencode", "--prompt=hello"], Some("opencode")),
        // The launcher script runs the agent under its own node and keeps its name.
        (
            "node",
            &["/Users/u/.local/bin/cursor-agent", "--use-system-ca", "/Users/u/x/index.js"],
            Some("cursor-agent"),
        ),
        // `grok` is a link to a file named after its version and platform.
        ("grok-1.0.70-macos-aarch64", &["/Users/u/.grok/bin/grok", "--", "hello"], Some("grok")),
        // A node program that is not the launcher is not Cursor's agent.
        ("node", &["node", "/Users/u/x/index.js"], None),
    ]);
}

/// The agents read from their help (`devin`, `gemini`, `qwen`, `kiro`,
/// `copilot`, `goose`, `amp`, `aider`, `cline`, `crush`, `droid`, `kilo`, `vibe`, `auggie`, `cn`, `pi`) are recognized by the name of their
/// program. Not seen reported by a real engine: the program was not
/// started for real.
#[test]
fn the_agents_read_from_their_help_are_recognized_by_the_name_of_their_program() {
    check(&[
        ("devin", &["devin", "--permission-mode", "dangerous", "--", "fix the bug"], Some("devin")),
        ("devin", &["/Users/u/.local/bin/devin"], Some("devin")),
        // A node program that is not Devin CLI is not Devin CLI.
        ("node", &["node", "/Users/u/x/devin-helper.js"], None),
        // A node script: the OS reports `node`, the script says `gemini`.
        ("node", &["node", "/Users/u/.local/bin/gemini", "--yolo"], Some("gemini")),
        ("node", &["/usr/bin/node", "--max-old-space-size=4096", "/usr/local/bin/gemini"], Some("gemini")),
        ("gemini", &["gemini"], Some("gemini")),
        ("node", &["node", "/Users/u/x/gemini-helper.js"], None),
        ("node", &["node", "/Users/u/.local/bin/qwen", "--model", "m"], Some("qwen")),
        ("node", &["/usr/bin/node", "--max-old-space-size=4096", "/usr/local/bin/qwen"], Some("qwen")),
        ("qwen", &["qwen"], Some("qwen")),
        ("node", &["node", "/Users/u/x/qwen-helper.js"], None),
        // The agent is `kiro`, the program is `kiro-cli`; a program named `kiro` is
        // the editor of Kiro and is no agent.
        ("kiro-cli", &["kiro-cli", "chat", "--trust-all-tools"], Some("kiro")),
        ("kiro-cli", &["/Users/u/.local/bin/kiro-cli", "chat"], Some("kiro")),
        ("kiro", &["kiro"], None),
        // Copilot: a native executable, or a node launcher when installed through npm.
        ("copilot", &["copilot", "--allow-all"], Some("copilot")),
        ("node", &["node", "/usr/local/bin/copilot"], Some("copilot")),
        ("node", &["/usr/bin/node", "--max-old-space-size=4096", "/usr/local/bin/copilot"], Some("copilot")),
        ("node", &["node", "/Users/u/x/copilot-helper.js"], None),
        ("goose", &["goose", "session"], Some("goose")),
        ("goose", &["/Users/u/.local/bin/goose", "session", "--name", "x"], Some("goose")),
        ("amp", &["amp"], Some("amp")),
        ("amp", &["/Users/u/.local/bin/amp", "--mode", "high"], Some("amp")),
        // Aider: a Python console script, run by the Python of its environment.
        ("Python", &["/Users/u/venv/bin/python", "/Users/u/venv/bin/aider", "--yes-always"], Some("aider")),
        ("python3", &["python3", "/Users/u/.local/bin/aider"], Some("aider")),
        ("python3", &["python3", "/Users/u/x/aider-helper.py"], None),
        // An interpreter the definition does not list.
        ("node", &["node", "/Users/u/.local/bin/aider"], None),
        // Cline CLI: the npm package is a node script that runs a native program, so two
        // processes can be the foreground one (neither was seen: the program was not started).
        ("node", &["node", "/Users/u/.local/bin/cline", "-i", "--auto-approve=false"], Some("cline")),
        (
            "node",
            &["/usr/bin/node", "--no-warnings", "/usr/local/lib/node_modules/cline/bin/cline"],
            Some("cline"),
        ),
        ("cline", &["/Users/u/node_modules/@cline/cli-darwin-arm64/bin/cline", "-i"], Some("cline")),
        // The file the package's postinstall step links: the OS names the program after it.
        (".cline", &["/Users/u/node_modules/cline/bin/.cline", "-i", "--auto-approve=false"], Some("cline")),
        ("node", &["node", "/Users/u/x/cline-helper.js"], None),
        ("python3", &["python3", "/Users/u/.local/bin/cline"], None),
        // Crush: a native Go program, started as `crush`; a second process of its own may stand below it.
        ("crush", &["crush"], Some("crush")),
        ("crush", &["/Users/u/.local/bin/crush", "--yolo"], Some("crush")),
        ("crush", &["crush", "server", "--host", "unix:///tmp/crush.sock"], Some("crush")),
        // Not an interpreter of it.
        ("node", &["node", "/Users/u/.local/bin/crush"], None),
        ("crushing", &["crushing"], None),
        // Droid (Factory): a native program, or, from npm with the install scripts switched off,
        // a node script named `droid`. Neither was seen running.
        ("droid", &["droid"], Some("droid")),
        ("droid", &["/Users/u/.local/bin/droid", "--auto", "high"], Some("droid")),
        ("node", &["node", "/Users/u/.npm-global/bin/droid", "review app.tsx"], Some("droid")),
        ("node", &["node", "/Users/u/x/droid-helper.js"], None),
        // Kilo Code CLI is a fork of OpenCode: the two are told apart by the program name, in the
        // native form, as the cached file the npm install step links, and as the node launcher.
        ("kilo", &["kilo", "--prompt=hello"], Some("kilo")),
        ("kilo", &["/Users/u/.local/bin/kilo", "--auto"], Some("kilo")),
        (".kilo", &["/Users/u/node_modules/@kilocode/cli/bin/.kilo", "--prompt=hello"], Some("kilo")),
        ("node", &["node", "/Users/u/.npm-global/bin/kilo", "--auto"], Some("kilo")),
        ("node", &["node", "/Users/u/.npm-global/bin/kilocode"], Some("kilo")),
        ("opencode", &["opencode", "--prompt=hello"], Some("opencode")),
        ("opencode", &["/Users/u/.opencode/bin/opencode", "--auto"], Some("opencode")),
        ("kilo-helper", &["kilo-helper"], None),
        // Mistral Vibe: a Python console script, as Aider is: the interpreter was started as
        // `<environment>/bin/python` and the OS reports a versioned name (not seen for Vibe itself).
        (
            "python3.12",
            &["/Users/u/venv/bin/python", "/Users/u/venv/bin/vibe", "--auto-approve"],
            Some("vibe"),
        ),
        ("Python", &["/Users/u/venv/bin/python", "/Users/u/venv/bin/vibe"], Some("vibe")),
        ("python3", &["python3", "/Users/u/.local/bin/vibe", "fix the bug"], Some("vibe")),
        ("vibe", &["vibe"], Some("vibe")),
        // After its exec the process is the bundled native program `vibe-rs`, started under
        // the name the user typed (read in the package's launcher; not seen running).
        ("vibe-rs", &["vibe"], Some("vibe")),
        ("vibe-rs", &["/Users/u/venv/bin/vibe", "--auto-approve"], Some("vibe")),
        ("vibe-rs", &["/Users/u/venv/lib/python3.12/site-packages/vibe/_bin/vibe-rs"], Some("vibe")),
        ("python3", &["python3", "/Users/u/venv/bin/vibe-acp"], None),
        ("vibe-app-server", &["vibe-app-server"], None),
        ("node", &["node", "/Users/u/.local/bin/vibe"], None),
        ("python3", &["python3", "/Users/u/x/vibe-helper.py"], None),
        // Augment CLI: a node script (`auggie`, or the file's own name `auggie-v2.mjs`). Neither was
        // seen running.
        ("node", &["node", "/Users/u/.npm-global/bin/auggie", "fix the bug"], Some("auggie")),
        ("node", &["/usr/bin/node", "--no-warnings", "/usr/local/bin/auggie"], Some("auggie")),
        ("node", &["node", "/Users/u/node_modules/@augmentcode/auggie/auggie-v2.mjs"], Some("auggie")),
        ("auggie", &["auggie"], Some("auggie")),
        ("node", &["node", "/Users/u/x/auggie-helper.js"], None),
        ("python3", &["python3", "/Users/u/.local/bin/auggie"], None),
        // Continue CLI (`cn`): a node script. The name is short, so what is NOT taken is pinned too.
        ("node", &["node", "/Users/u/.npm-global/bin/cn", "fix the bug"], Some("cn")),
        ("node", &["/usr/bin/node", "--no-warnings", "/usr/local/bin/cn", "--auto"], Some("cn")),
        ("node", &["node", "/Users/u/node_modules/@continuedev/cli/dist/cn.js"], Some("cn")),
        ("node", &["node", "/Users/u/x/cn-helper.js"], None),
        ("node", &["node", "/Users/u/x/cns.js"], None),
        ("python3", &["python3", "/Users/u/.local/bin/cn"], None),
        ("sh", &["/bin/sh", "/Users/u/bin/cn"], None),
        ("cnc", &["cnc"], None),
        // THE KNOWN LIMIT (see `definitions/cn.toml`): a program that is itself called `cn` is taken
        // for the agent, whoever made it, because a definition cannot ask for the interpreter.
        ("cn", &["cn"], Some("cn")),
        // pi (the pi coding agent): a node script `pi`; the real file name `cli.js` is NOT a program name.
        ("node", &["node", "/Users/u/.npm-global/bin/pi", "fix the bug"], Some("pi")),
        ("node", &["/usr/bin/node", "--no-warnings", "/usr/local/bin/pi", "-p", "hi"], Some("pi")),
        ("node", &["node", "/Users/u/node_modules/@earendil-works/pi-coding-agent/dist/bundle/cli.js"], None),
        ("node", &["node", "/Users/u/x/pi-helper.js"], None),
        ("node", &["node", "/Users/u/x/pip.js"], None),
        ("python3", &["python3", "/Users/u/.local/bin/pi"], None),
        ("sh", &["/bin/sh", "/Users/u/bin/pi"], None),
        ("pip", &["pip", "install", "x"], None),
        // THE KNOWN LIMIT (see `definitions/pi.toml`): a program that is itself called `pi` is taken.
        ("pi", &["pi"], Some("pi")),
    ]);
}

#[test]
fn under_a_listed_interpreter_the_script_identifies_the_agent() {
    check(&[
        // Seen for Codex: `node /Users/u/.local/bin/codex`.
        ("node", &["node", "/Users/u/.local/bin/codex", "--no-daemon"], Some("codex")),
        // Options of the interpreter come before the script.
        ("node", &["/usr/bin/node", "--max-old-space-size=4096", "/usr/local/bin/claude"], Some("claude")),
        // The interpreter is known by the name it was started under as well.
        ("MainThread", &["node", "/usr/local/bin/codex"], Some("codex")),
        // ... and by the name the OS reports.
        ("node", &["nodejs", "/usr/local/bin/codex"], Some("codex")),
        ("python3.12", &["python3", "-m", "robo"], Some("robo")),
        ("python3", &["/usr/bin/python3", "/opt/robo"], Some("robo")),
    ]);
}

/// Seen on 2026-12-17 (aider 0.86.2 in a virtual environment made with Python
/// 3.12): the OS reported the program name `python3.12`, which no definition
/// lists, and `argv[0]` was `<environment>/bin/python`. The agent was
/// recognized by the name the interpreter was started under, not by the name
/// the OS reports.
#[test]
fn a_python_with_a_versioned_os_name_is_known_by_the_name_it_was_started_under() {
    check(&[("python3.12", &["/Users/u/venv/bin/python", "/Users/u/venv/bin/aider"], Some("aider"))]);
}

#[test]
fn other_programs_are_not_agents() {
    check(&[
        ("zsh", &["-zsh"], None),
        ("sleep", &["sleep", "30"], None),
        ("node", &[], None),
        ("node", &["node"], None),
        ("node", &["node", "--version"], None),
        // An argument is not the program.
        ("vim", &["vim", "claude"], None),
        ("cat", &["cat", "/Users/u/.local/bin/codex"], None),
        // Only the script counts, not what follows it.
        ("node", &["node", "server.js", "codex"], None),
        ("node", &["node", "/srv/build.js", "/usr/local/bin/claude"], None),
        // An interpreter the definition does not list.
        ("python3", &["python3", "/usr/local/bin/codex"], None),
        ("bash", &["/bin/sh", "/usr/local/bin/claude"], None),
        ("node", &["node", "/opt/robo"], None),
        ("python3", &["python3", "/opt/plain"], None),
        // File names are compared whole.
        ("claude-helper", &["claude-helper"], None),
        ("codex.bak", &["codex.bak"], None),
    ]);
}

#[test]
fn a_builtin_wins_when_a_user_definition_names_the_same_program() {
    let folder = Scratch::new("precedence");
    folder.write("a.toml", "name = \"aaa\"\nprograms = [\"claude\"]\ncommand = [\"claude\"]\n");
    let agents = AgentSet::load(folder.path());
    assert!(agents.get("aaa").is_some());
    assert_eq!(agents.agent_for("claude", &argv(&["claude"])), Some("claude"));
}

/// The `foreground` object of one terminal as the engine reports it:
/// `(name, argv)`, once a program whose arguments contain `marker` is in front.
fn foreground(space: &EngineSpace, terminal: &str, marker: &str) -> (String, Vec<String>) {
    let started = Instant::now();
    loop {
        let output = space.hc_output(&["get", terminal, "--json"]).unwrap();
        let value: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap_or_default();
        let name = value["foreground"]["name"].as_str();
        let arguments = value["foreground"]["argv"].as_array();
        if let (Some(name), Some(arguments)) = (name, arguments) {
            let arguments: Vec<String> =
                arguments.iter().filter_map(|item| item.as_str()).map(str::to_string).collect();
            if arguments.iter().any(|argument| argument.contains(marker)) {
                return (name.to_string(), arguments);
            }
        }
        assert!(
            started.elapsed() < Duration::from_secs(20),
            "terminal {terminal} never showed {marker}: {}{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        std::thread::sleep(Duration::from_millis(50));
    }
}

#[test]
fn recognition_takes_what_the_engine_reports_about_the_foreground_program() {
    let space = EngineSpace::start().unwrap();
    let (bin, folder) = (Scratch::new("engine-bin"), Scratch::new("engine"));
    // Stand-ins that only wait: a link named `claude` (the OS names it after
    // the file it points at), a script run by `sh`, and a plain program.
    // The link leads to the shell, which runs under any name, and is given a
    // file that waits for a line nobody types. (It does not lead to `sleep`:
    // on Ubuntu `sleep` is one program for many tools and refuses to run
    // under a name that is not its own.)
    let linked = bin.path().join("claude");
    std::os::unix::fs::symlink("/bin/sh", &linked).unwrap();
    let waits = bin.write("waits", "read line\n");
    let script = bin.program("robo-script", "#!/bin/sh\nsleep 30\n");
    folder.write(
        "robo.toml",
        "name = \"robo\"\nprograms = [\"robo-script\"]\ninterpreters = [\"sh\"]\ncommand = [\"robo-script\"]\n",
    );
    let agents = AgentSet::load(folder.path());
    assert!(agents.rejected().is_empty(), "{:?}", agents.rejected());

    let run = |name: &str, command: &[&str]| {
        let output = space
            .hc()
            .args(["run", "--bg", "--json", "--no-parent", "--name", name, "--cwd"])
            .arg(bin.path())
            .args(command)
            .stdin(Stdio::null())
            .output()
            .unwrap();
        assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
    };
    run("linked", &[&linked.display().to_string(), &waits.display().to_string(), "31"]);
    run("script", &[&script.display().to_string()]);
    run("plain", &["/bin/sleep", "32"]);

    let (name, arguments) = foreground(&space, "linked", "31");
    assert_eq!(agents.agent_for(&name, &arguments), Some("claude"), "{name} {arguments:?}");
    if cfg!(target_os = "macos") {
        assert_ne!(name, "claude", "macOS names a linked program after the link's target");
    }

    let (name, arguments) = foreground(&space, "script", "robo-script");
    assert_eq!(agents.agent_for(&name, &arguments), Some("robo"), "{name} {arguments:?}");

    let (name, arguments) = foreground(&space, "plain", "32");
    assert_eq!(agents.agent_for(&name, &arguments), None, "{name} {arguments:?}");
}
