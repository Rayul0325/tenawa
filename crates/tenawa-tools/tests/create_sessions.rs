#![cfg(unix)]
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
//! `start_session` and `open_terminal` over the in-memory engine (product
//! rule 8): what reaches the engine, the start mode, and that a call which
//! fails leaves nothing behind.

mod common;
mod create_support;

use common::{HOST, app, cli, viewer};
use create_support::{Bench, Fleet, LAUNCHER, STANDIN_COMMAND_LEN, refusal, refused};
use serde_json::{Value, json};
use std::time::Duration;
use tenawa_agents::USER_DIR_NAME;
use tenawa_core::{ErrorCode, StartMode};
use tenawa_engine::EngineError;

/// A prompt full of what a shell would act on.
const PROMPT: &str =
    "-fix it; rm -rf ~ && $(echo hi) `id` 'single' \"double\" | tee > out\n둘째 줄 $HOME \\n *";

/// What the stand-in's command line holds after its fixed start.
fn added(run: &Value) -> Vec<&str> {
    run["argv"].as_array().unwrap()[STANDIN_COMMAND_LEN..].iter().map(|part| part.as_str().unwrap()).collect()
}

// ---------------------------------------------------------------- start_session

/// A definition of the agent `robo`, whose command carries `mark`.
fn robo(mark: &str) -> String {
    format!(
        "name = \"robo\"\nprograms = [\"robo-agent\"]\ncommand = [\"/bin/sh\", \"-c\", \"exec cat\", \"{mark}\"]\n"
    )
}

#[tokio::test]
async fn a_definition_file_counts_from_the_next_call_when_it_is_added_changed_or_removed() {
    let bench = Bench::ready();
    let folder = bench.scratch.dirs().config.join(USER_DIR_NAME);
    let start = |agent: &str| bench.cli("start_session", json!({"folder": bench.here(), "agent": agent}));
    refused(start("robo").await, ErrorCode::UnknownAgent);

    // Added: the next call knows it.
    std::fs::write(folder.join("robo.toml"), robo("one")).unwrap();
    assert_eq!(start("robo").await.unwrap()["agent"], "robo");
    // Changed: the next call starts what it says now.
    std::fs::write(folder.join("robo.toml"), robo("the-second")).unwrap();
    start("robo").await.unwrap();
    // A broken file is skipped; the others still work.
    std::fs::write(folder.join("broken.toml"), "name = \"broken\"\nprograms =\n").unwrap();
    refused(start("broken").await, ErrorCode::UnknownAgent);
    start("robo").await.unwrap();
    // Removed: unknown again, and nothing else is lost.
    std::fs::remove_file(folder.join("robo.toml")).unwrap();
    refused(start("robo").await, ErrorCode::UnknownAgent);
    start("standin").await.unwrap();

    let marks: Vec<Value> = bench.runs().iter().map(|run| run["argv"][3].clone()).collect();
    assert_eq!(marks, [json!("one"), json!("the-second"), json!("the-second"), json!("standin")]);
}

#[tokio::test]
async fn start_session_starts_the_agent_in_the_folder_as_an_opened_session_without_a_parent() {
    let bench = Bench::ready();
    let folder = bench.here();
    let result = bench.cli("start_session", json!({"folder": folder, "prompt": PROMPT})).await.unwrap();

    let runs = bench.runs();
    assert_eq!(runs.len(), 1);
    assert_eq!(
        create_support::object_without(&runs[0], &["argv"]),
        json!({"cwd": folder, "labels": {"tenawa.origin": "opened"}, "no_parent": true}),
        "nothing else is asked of the engine"
    );
    assert_eq!(runs[0]["argv"][0], "/bin/sh", "an argument vector, not a shell line");
    // The prompt is one argument, unchanged, the last one.
    assert_eq!(added(&runs[0]), ["--report-status", PROMPT]);

    let terminals = bench.terminals().await;
    assert_eq!(terminals.len(), 1);
    assert_eq!(
        result,
        json!({"id": terminals[0]["address"], "host": HOST, "folder": folder, "agent": "standin",
            "bypass": false, "prompt_sent": true})
    );
    assert_eq!(terminals[0]["labels"], json!({"tenawa.origin": "opened"}));
    assert_eq!(terminals[0]["parent"], Value::Null);

    // The session is what the call was aimed at.
    let line = bench.last_line();
    assert_eq!((line.tool.as_str(), line.host.as_deref()), ("start_session", Some(HOST)));
    assert_eq!(line.session.as_deref(), result["id"].as_str());
}

#[tokio::test]
async fn start_session_without_a_prompt_sends_none() {
    let bench = Bench::ready();
    let result = bench.cli("start_session", json!({"folder": bench.here()})).await.unwrap();
    assert_eq!(result["prompt_sent"], false);
    assert_eq!(added(&bench.runs()[0]), ["--report-status"]);
    // An empty prompt is no prompt.
    let result = bench.cli("start_session", json!({"folder": bench.here(), "prompt": ""})).await.unwrap();
    assert_eq!(result["prompt_sent"], false);
    assert_eq!(added(&bench.runs()[1]), ["--report-status"]);
}

#[tokio::test]
async fn start_session_passes_the_name_and_the_extra_arguments_on() {
    let bench = Bench::ready();
    let input = json!({"folder": bench.here(), "name": "review", "args": ["--model", "x y", "$(z)"],
        "prompt": "go"});
    bench.cli("start_session", input).await.unwrap();
    let run = &bench.runs()[0];
    assert_eq!(run["name"], "review");
    assert_eq!(added(run), ["--report-status", "--model", "x y", "$(z)", "go"]);
}

#[tokio::test]
async fn start_session_takes_at_most_twenty_extra_arguments() {
    let bench = Bench::ready();
    let twenty: Vec<String> = (0..20).map(|number| format!("a{number}")).collect();
    bench.cli("start_session", json!({"folder": bench.here(), "args": twenty})).await.unwrap();

    let more: Vec<String> = (0..21).map(|number| format!("a{number}")).collect();
    let error = refused(
        bench.cli("start_session", json!({"folder": bench.here(), "args": more})).await,
        ErrorCode::InvalidInput,
    );
    assert!(error.message.contains("`args`"), "{error}");
    assert_eq!(bench.runs().len(), 1, "the refused call started nothing");
}

#[tokio::test]
async fn the_start_mode_of_the_settings_is_used_unless_the_call_says_otherwise() {
    // (the setting, the call's `bypass`, whether tenawa adds the no-permission option)
    let cases = [
        (StartMode::Ask, None, false),
        (StartMode::Bypass, None, true),
        (StartMode::Ask, Some(true), true),
        (StartMode::Bypass, Some(false), false),
        (StartMode::Ask, Some(false), false),
        (StartMode::Bypass, Some(true), true),
    ];
    for (setting, per_call, used) in cases {
        let bench = Bench::new();
        bench.choose(Some(setting), Some("standin"));
        let mut input = json!({"folder": bench.here()});
        if let Some(bypass) = per_call {
            input["bypass"] = json!(bypass);
        }
        let result = bench.cli("start_session", input).await.unwrap();
        assert_eq!(result["bypass"], used, "{setting:?} {per_call:?}");
        let expected: &[&str] =
            if used { &["--report-status", "--no-questions"] } else { &["--report-status"] };
        assert_eq!(added(&bench.runs()[0]), expected, "{setting:?} {per_call:?}");
    }
}

#[tokio::test]
async fn the_result_says_whether_tenawa_added_the_no_permission_option() {
    // `plain` has no option for the "do not ask" mode: asking for it changes nothing.
    let bench = Bench::new();
    bench.choose(Some(StartMode::Bypass), Some("standin"));
    let result = bench.cli("start_session", json!({"folder": bench.here(), "agent": "plain"})).await.unwrap();
    assert_eq!((&result["agent"], &result["bypass"]), (&json!("plain"), &json!(false)));
    assert_eq!(bench.runs()[0]["argv"], json!(["/bin/sh", "-c", "exec cat", "plain"]));
}

#[tokio::test]
async fn without_a_chosen_start_mode_the_call_must_say_it() {
    let bench = Bench::new();
    bench.choose(None, Some("standin"));
    let error =
        refused(bench.cli("start_session", json!({"folder": bench.here()})).await, ErrorCode::InvalidInput);
    assert!(error.message.contains("start mode") && error.message.contains("`bypass`"), "{error}");
    assert!(bench.runs().is_empty(), "no mode is guessed");

    for (bypass, argument) in [(true, Some("--no-questions")), (false, None)] {
        let result =
            bench.cli("start_session", json!({"folder": bench.here(), "bypass": bypass})).await.unwrap();
        assert_eq!(result["bypass"], bypass);
        let run = bench.runs().pop().unwrap();
        assert_eq!(added(&run).get(1).copied(), argument);
    }
}

#[tokio::test]
async fn without_a_default_agent_the_call_must_name_one() {
    let bench = Bench::new();
    bench.choose(Some(StartMode::Ask), None);
    let error =
        refused(bench.cli("start_session", json!({"folder": bench.here()})).await, ErrorCode::InvalidInput);
    assert!(error.message.contains("default agent") && error.message.contains("`agent`"), "{error}");
    assert!(bench.runs().is_empty(), "no agent is guessed");

    let result =
        bench.cli("start_session", json!({"folder": bench.here(), "agent": "standin"})).await.unwrap();
    assert_eq!(result["agent"], "standin");
}

#[tokio::test]
async fn an_agent_nobody_defined_is_unknown_agent() {
    let bench = Bench::ready();
    let error = refused(
        bench.cli("start_session", json!({"folder": bench.here(), "agent": "nobody"})).await,
        ErrorCode::UnknownAgent,
    );
    assert!(error.message.contains("nobody"), "{error}");
    // The default agent of the settings can be unknown too.
    bench.choose(Some(StartMode::Ask), Some("gone"));
    refused(bench.cli("start_session", json!({"folder": bench.here()})).await, ErrorCode::UnknownAgent);
    assert!(bench.called().is_empty(), "the engine was not asked for anything");
}

#[tokio::test]
async fn a_folder_that_is_not_there_is_folder_missing() {
    let bench = Bench::ready();
    let missing = bench.folder("nowhere");
    let error =
        refused(bench.cli("start_session", json!({"folder": missing})).await, ErrorCode::FolderMissing);
    assert!(error.message.contains("nowhere"), "{error}");
    // A file is not a folder.
    std::fs::write(bench.work.join("a-file"), "x").unwrap();
    refused(
        bench.cli("start_session", json!({"folder": bench.folder("a-file")})).await,
        ErrorCode::FolderMissing,
    );
    assert!(bench.called().is_empty(), "the engine was not asked for anything");
    assert!(!bench.work.join("nowhere").exists(), "and the folder was not made");
    // The history: a call for this computer, aimed at no session.
    let line = bench.last_line();
    assert_eq!((line.host.as_deref(), line.session.as_deref()), (Some(HOST), None));
}

#[tokio::test]
async fn a_folder_starting_with_a_tilde_is_inside_the_home_of_this_computer() {
    let bench = Bench::ready();
    std::fs::create_dir_all(bench.home.join("projects/app")).unwrap();
    let home = bench.home.display().to_string();

    let result = bench.cli("start_session", json!({"folder": "~/projects/app"})).await.unwrap();
    assert_eq!(result["folder"], format!("{home}/projects/app"));
    assert_eq!(bench.runs()[0]["cwd"], format!("{home}/projects/app"));

    let result = bench.cli("start_session", json!({"folder": "~"})).await.unwrap();
    assert_eq!(result["folder"], home);

    refused(bench.cli("start_session", json!({"folder": "~/not-there"})).await, ErrorCode::FolderMissing);
    // `~name` is another person's home, which tenawa does not look up.
    refused(bench.cli("start_session", json!({"folder": "~someone/x"})).await, ErrorCode::InvalidInput);
}

#[tokio::test]
async fn a_tilde_cannot_be_resolved_when_the_tools_were_not_told_the_home_folder() {
    let bench = Bench::without_home();
    bench.choose(Some(StartMode::Ask), Some("standin"));
    let error =
        refused(bench.cli("start_session", json!({"folder": "~/projects"})).await, ErrorCode::InvalidInput);
    assert!(error.message.contains("home folder"), "{error}");
    assert!(bench.called().is_empty());
    // A full path needs no home.
    bench.cli("start_session", json!({"folder": bench.here()})).await.unwrap();
}

#[tokio::test]
async fn a_folder_must_be_a_full_path() {
    let bench = Bench::ready();
    let error =
        refused(bench.cli("start_session", json!({"folder": "projects/app"})).await, ErrorCode::InvalidInput);
    assert!(error.message.contains("`folder`"), "{error}");
    refused(bench.cli("start_session", json!({"folder": "."})).await, ErrorCode::InvalidInput);
    assert!(bench.called().is_empty());
}

#[tokio::test]
async fn when_the_engine_refuses_no_session_is_left_and_its_reason_is_passed_on() {
    let bench = Bench::ready();
    bench.fake.fail_next("terminal.run", refusal("spawn_failed", "cannot start \"/bin/sh\": no such file"));
    let error =
        refused(bench.cli("start_session", json!({"folder": bench.here()})).await, ErrorCode::EngineError);
    assert_eq!(error.message, "cannot start \"/bin/sh\": no such file");
    assert!(bench.terminals().await.is_empty());
    assert_eq!(bench.last_line().session, None);

    // A name another live session has: the engine's own refusal.
    bench.cli("start_session", json!({"folder": bench.here(), "name": "taken"})).await.unwrap();
    let error = refused(
        bench.cli("start_session", json!({"folder": bench.here(), "name": "taken"})).await,
        ErrorCode::EngineError,
    );
    assert!(error.message.contains("taken"), "{error}");
    assert_eq!(bench.terminals().await.len(), 1);

    bench.fake.set_down(true);
    refused(bench.cli("start_session", json!({"folder": bench.here()})).await, ErrorCode::EngineDown);
}

#[tokio::test]
async fn a_program_named_by_a_bare_name_is_started_through_the_launcher() {
    let bench = Bench::ready();
    // `bare` is started as `cat`, a name the engine could take for one of its templates.
    let input = json!({"folder": bench.here(), "agent": "bare", "prompt": PROMPT, "args": ["-x"]});
    let result = bench.cli("start_session", input).await.unwrap();
    // A full path comes first, which no template can be named; the rest is
    // the agent's own command line, the prompt still one argument.
    assert_eq!(bench.runs()[0]["argv"], json!([LAUNCHER, "cat", "-x", PROMPT]));
    assert_eq!((&result["agent"], &result["prompt_sent"]), (&json!("bare"), &json!(true)));
    // One look whether the launcher found the program.
    assert_eq!(bench.fake.calls_of("terminal.wait").len(), 1);
    assert_eq!(bench.fake.calls_of("terminal.wait")[0]["terminal"], result["id"]);
    assert_eq!(bench.last_line().session.as_deref(), result["id"].as_str());

    // A program named by its path is started as it is, and the engine itself
    // says when it cannot start it.
    bench.cli("start_session", json!({"folder": bench.here(), "prompt": "go"})).await.unwrap();
    assert_eq!(bench.runs()[1]["argv"][0], "/bin/sh");
    assert_eq!(bench.fake.calls_of("terminal.wait").len(), 1, "no second look");
    assert!(!bench.called().iter().any(|function| function == "templates.list"));
}

#[tokio::test]
async fn a_bare_program_the_launcher_cannot_start_is_not_left_as_a_session() {
    let bench = Bench::ready();
    let input = json!({"folder": bench.here(), "agent": "bare"});
    let ended = |code: i64| {
        json!({"terminal": "t1", "ended": true, "reason": "exit", "exit_code": code,
        "turn": 0, "children": []})
    };

    // The launcher's own exit codes: not found (127), found but not runnable (126).
    for code in [127, 126] {
        bench.fake.answer_next("terminal.wait", ended(code));
        let error = refused(bench.cli("start_session", input.clone()).await, ErrorCode::EngineError);
        assert!(error.message.contains("`cat`") && error.message.contains("search path"), "{error}");
        assert!(bench.terminals().await.is_empty(), "the terminal of the launcher is gone");
        assert_eq!(bench.last_line().session, None, "no session to name in the history");
    }

    // Any other end is the program's own, and a look that fails changes nothing.
    bench.fake.answer_next("terminal.wait", ended(1));
    bench.cli("start_session", input.clone()).await.unwrap();
    bench.fake.fail_next("terminal.wait", refusal("busy", "not now"));
    let result = bench.cli("start_session", input).await.unwrap();
    assert_eq!(bench.terminals().await.len(), 2);
    assert_eq!(bench.last_line().session.as_deref(), result["id"].as_str());
}

/// The call history keeps one fixed word of tenawa's own for a start that failed before the
/// engine ran the program: which of the launcher's two reasons it was. The sentence is not kept,
/// and the error object a caller gets has no such key.
#[tokio::test]
async fn a_start_the_launcher_refused_leaves_a_fixed_word_in_the_history_and_none_in_the_error() {
    // No default agent: the way-out sentence of a default agent (below) is not in this message.
    let bench = Bench::new();
    bench.choose(Some(StartMode::Ask), None);
    let input = json!({"folder": bench.here(), "agent": "bare"});
    let ended = |code: i64| {
        json!({"terminal": "t1", "ended": true, "reason": "exit", "exit_code": code,
        "turn": 0, "children": []})
    };
    for (code, word) in [(127, "program_not_found"), (126, "program_not_runnable")] {
        bench.fake.answer_next("terminal.wait", ended(code));
        let error = refused(bench.cli("start_session", input.clone()).await, ErrorCode::EngineError);
        let line = bench.last_line();
        assert_eq!(line.error, Some(ErrorCode::EngineError));
        assert_eq!(line.kind.as_deref(), Some(word));
        if code == 127 {
            // What the launcher's code proves: the program, or an interpreter it needs.
            assert_eq!(
                error.message,
                "cannot start `cat`: the program, or an interpreter it needs, was not found on the engine's search path."
            );
        }
        let json = error.to_json();
        let mut keys: Vec<&str> = json.as_object().unwrap().keys().map(String::as_str).collect();
        keys.sort_unstable();
        assert_eq!(keys, ["error", "message"], "the word is in no error object a caller gets");
        assert!(!json.to_string().contains(word), "{json}");
        let history = serde_json::to_string(&line).unwrap();
        assert!(!history.contains("search path") && !history.contains("`cat`"), "no sentence: {history}");
    }
    // A start that did not fail has no word.
    bench.cli("start_session", input).await.unwrap();
    assert_eq!(bench.last_line().kind, None);
}

/// The message of `start_session` when the launcher's terminal ended with 127.
async fn start_not_found(bench: &Bench, input: Value) -> String {
    bench.fake.answer_next(
        "terminal.wait",
        json!({"terminal": "t1", "ended": true, "reason": "exit", "exit_code": 127, "turn": 0, "children": []}),
    );
    refused(bench.cli("start_session", input).await, ErrorCode::EngineError).message
}

/// A start the launcher gave up on ("not found") tells a caller that named an agent how to get out
/// when the computer has another one as its default: a call that leaves `agent` out asks for that
/// one. The default is not named (which definition is the default is not told before a start) and
/// nothing is promised (the default's own program may be missing too).
#[tokio::test]
async fn a_not_found_start_names_the_way_out_when_the_computer_has_another_default_agent() {
    const WAY_OUT: &str =
        "This computer has a default agent: a call that leaves `agent` out asks for that one.";
    const FOUND: &str = "cannot start `cat`: the program, or an interpreter it needs, was not found on the engine's search path.";
    let ended = |code: i64| {
        json!({"terminal": "t1", "ended": true, "reason": "exit", "exit_code": code,
        "turn": 0, "children": []})
    };

    // A default (`standin`) is set and the call asked for `bare`: the sentence is there, after the
    // sentence of the launcher, and the default's name is not in it.
    let bench = Bench::ready();
    let asked = start_not_found(&bench, json!({"folder": bench.here(), "agent": "bare"})).await;
    assert_eq!(asked, format!("{FOUND} {WAY_OUT}"));
    assert!(!asked.contains("standin"), "{asked}");
    assert_eq!(bench.last_line().kind.as_deref(), Some("program_not_found"), "the word is kept");

    // The same through a tool that starts an agent in a folder of its own.
    bench.fake.answer_next("terminal.wait", ended(127));
    let root = bench.here();
    let created = refused(
        bench.cli("new_project", json!({"name": "hinted", "root": root, "agent": "bare"})).await,
        ErrorCode::EngineError,
    );
    assert!(created.message.contains(WAY_OUT), "{}", created.message);

    // No default agent: no sentence (a call that leaves `agent` out asks for nothing there).
    let bench = Bench::new();
    bench.choose(Some(StartMode::Ask), None);
    let asked = start_not_found(&bench, json!({"folder": bench.here(), "agent": "bare"})).await;
    assert_eq!(asked, FOUND);

    // The default itself was asked for: leaving `agent` out would start the same agent.
    let bench = Bench::new();
    bench.choose(Some(StartMode::Ask), Some("bare"));
    let asked = start_not_found(&bench, json!({"folder": bench.here(), "agent": "bare"})).await;
    assert_eq!(asked, FOUND);
    // ...and a call that named none got the default: no sentence either.
    let asked = start_not_found(&bench, json!({"folder": bench.here()})).await;
    assert_eq!(asked, FOUND);

    // A launcher that gave up for the other reason (126) gets no such sentence: the way out is
    // for a program that was not found.
    let bench = Bench::ready();
    bench.fake.answer_next("terminal.wait", ended(126));
    let cannot_run = refused(
        bench.cli("start_session", json!({"folder": bench.here(), "agent": "bare"})).await,
        ErrorCode::EngineError,
    );
    assert!(!cannot_run.message.contains("default agent"), "{}", cannot_run.message);
}

/// The hint is no way past the level: an outside `view` connection is refused before any start,
/// so the hint (and the launcher) are never reached for it.
#[tokio::test]
async fn an_outside_view_caller_never_reaches_the_start_that_has_the_hint() {
    let bench = Bench::ready();
    bench.fake.answer_next(
        "terminal.wait",
        json!({"terminal": "t1", "ended": true, "reason": "exit", "exit_code": 127, "turn": 0, "children": []}),
    );
    let input = json!({"folder": bench.here(), "agent": "bare"});
    let error = refused(bench.call(&viewer(), "start_session", input).await, ErrorCode::ForbiddenLevel);
    assert!(!error.message.contains("default agent"), "{}", error.message);
    assert!(bench.runs().is_empty(), "nothing was started");
    assert!(!bench.called().iter().any(|method| method == "terminal.wait"), "the launcher was not watched");
}

/// The words of tenawa's own are one closed list, and every one is a word the history keeps.
#[test]
fn the_words_of_tenawa_s_own_are_one_list_and_all_have_the_shape_of_a_kept_word() {
    use tenawa_tools::create::words::OWN_WORDS;
    assert_eq!(OWN_WORDS.len(), 3);
    for word in OWN_WORDS {
        assert_eq!(tenawa_store::kind_word(word).as_deref(), Some(word), "{word}");
    }
    let mut sorted = OWN_WORDS.to_vec();
    sorted.sort_unstable();
    sorted.dedup();
    assert_eq!(sorted.len(), OWN_WORDS.len(), "no word twice");
}

#[tokio::test]
async fn a_program_name_the_launcher_cannot_carry_is_refused_before_anything_is_started() {
    let bench = Bench::ready();
    // `odd` is started as `a=b`, `dashed` as `-x`: the launcher would read
    // those as a setting and an option, not as a program.
    for agent in ["odd", "dashed"] {
        let error = refused(
            bench.cli("start_session", json!({"folder": bench.here(), "agent": agent})).await,
            ErrorCode::InvalidInput,
        );
        assert!(
            error.message.contains(&format!("`{agent}`")) && error.message.contains("full path"),
            "{error}"
        );
    }
    assert!(bench.called().is_empty(), "the engine was not asked for anything");
}

#[tokio::test]
async fn a_host_naming_another_computer_hands_the_call_over() {
    let bench = Bench::ready();
    let (fleet, dispatcher) = Fleet::over(&bench);
    let cases = [
        (
            "start_session",
            json!({"folder": "/on/mb", "prompt": PROMPT, "bypass": true, "args": ["-x"]}),
            Some("t9"),
        ),
        ("open_terminal", json!({"folder": "/on/mb", "command": "ls"}), Some("t9")),
        ("new_project", json!({"name": "app", "root": "/on/mb"}), Some("t8")),
        // What the other computer calls the session is written down only when
        // it is an engine address: `mb` answers this one with made-up text.
        ("new_branch", json!({"repo": "/on/mb/repo", "branch": "feature/x"}), None),
    ];
    for (tool, input, session) in cases {
        let mut asked = input.clone();
        asked["host"] = json!("mb");
        let result = dispatcher.call(&cli(), tool, asked).await.unwrap();
        assert_eq!(result["from"], "mb", "{tool}: the other computer's answer comes back");
        let handed = fleet.handed().pop().unwrap();
        assert_eq!((handed.host.as_str(), handed.tool.as_str()), ("mb", tool));
        assert_eq!(handed.input, input, "{tool}: everything but `host` is handed over");
        // The history says where the session was made.
        let line = bench.last_line();
        assert_eq!((line.host.as_deref(), line.session.as_deref()), (Some("mb"), session), "{tool}");
    }
    assert!(bench.called().is_empty(), "nothing ran on this computer");
    assert!(!std::path::Path::new("/on/mb").exists());

    // This computer by name: the work is done here.
    let here = json!({"folder": bench.here(), "host": HOST});
    let result = dispatcher.call(&cli(), "start_session", here).await.unwrap();
    assert_eq!(result["host"], HOST);
    assert_eq!(fleet.handed().len(), 4, "not handed over");

    let nowhere = [
        ("start_session", json!({"host": "nowhere", "folder": "/x"})),
        ("open_terminal", json!({"host": "nowhere"})),
        ("new_project", json!({"host": "nowhere", "name": "x", "root": "/x"})),
        ("new_branch", json!({"host": "nowhere", "repo": "/x", "branch": "x"})),
    ];
    for (tool, input) in nowhere {
        refused(dispatcher.call(&cli(), tool, input).await, ErrorCode::HostUnknown);
    }
}

#[tokio::test]
async fn the_creating_tools_need_the_full_level() {
    let bench = Bench::ready();
    for tool in ["start_session", "open_terminal", "new_project", "new_branch", "engine_call"] {
        refused(bench.call(&viewer(), tool, json!({})).await, ErrorCode::ForbiddenLevel);
    }
    // A full connection may start a session.
    let result = bench.call(&app(), "start_session", json!({"folder": bench.here()})).await.unwrap();
    assert_eq!(result["agent"], "standin");
    assert_eq!(bench.runs().len(), 1);
}

// ---------------------------------------------------------------- open_terminal

#[tokio::test]
async fn open_terminal_opens_the_shell_of_this_computer_as_an_opened_session() {
    let bench = Bench::new();
    let folder = bench.here();
    let result = bench.cli("open_terminal", json!({"folder": folder, "name": "scratch"})).await.unwrap();

    // No program: the engine starts this computer's own shell.
    assert_eq!(
        bench.runs(),
        [json!({"cwd": folder, "labels": {"tenawa.origin": "opened"}, "name": "scratch", "no_parent": true})]
    );
    let terminals = bench.terminals().await;
    assert_eq!(result, json!({"id": terminals[0]["address"], "host": HOST, "folder": folder}));
    assert_eq!(terminals[0]["parent"], Value::Null);
    assert!(bench.fake.calls_of("terminal.send").is_empty(), "nothing is typed without a command");
    let line = bench.last_line();
    assert_eq!((line.host.as_deref(), line.session.as_deref()), (Some(HOST), result["id"].as_str()));
}

#[tokio::test]
async fn a1_where_the_herdr_app_runs_the_engine_an_opened_session_carries_the_apps_space_label() {
    let bench = Bench::ready();
    bench
        .store
        .update_settings(|settings| settings.engine_start = Some(tenawa_core::EngineStart::External))
        .unwrap();
    let folder = bench.here();
    bench.cli("open_terminal", json!({"folder": folder})).await.unwrap();
    bench.cli("start_session", json!({"folder": folder})).await.unwrap();

    let runs = bench.runs();
    assert_eq!(runs.len(), 2);
    for run in &runs {
        assert_eq!(
            create_support::object_without(run, &["argv"]),
            json!({"cwd": folder, "labels": {"tenawa.origin": "opened", "herdr.space": "tenawa"},
                "no_parent": true}),
            "nothing else is asked of the engine"
        );
    }
    for terminal in bench.terminals().await {
        assert_eq!(terminal["labels"], json!({"tenawa.origin": "opened", "herdr.space": "tenawa"}));
    }
}

#[tokio::test]
async fn open_terminal_runs_the_command_in_that_shell() {
    let bench = Bench::new();
    let command = "cd src && ls -la | head; echo \"$HOME\"";
    let result =
        bench.cli("open_terminal", json!({"folder": bench.here(), "command": command})).await.unwrap();
    // The command goes into the shell that was opened, as it was given.
    assert!(bench.runs()[0].get("argv").is_none() && bench.runs()[0].get("line").is_none());
    assert_eq!(bench.fake.calls_of("terminal.send"), [json!({"terminal": result["id"], "text": command})]);
}

#[tokio::test]
async fn open_terminal_without_a_folder_opens_in_the_home_folder() {
    let bench = Bench::new();
    let home = bench.home.display().to_string();
    let result = bench.cli("open_terminal", json!({})).await.unwrap();
    assert_eq!(result["folder"], home);
    assert_eq!(bench.runs()[0]["cwd"], home);

    // Not told the home folder: where the engine opens it, and that is said.
    let bench = Bench::without_home();
    let result = bench.cli("open_terminal", json!({})).await.unwrap();
    assert!(bench.runs()[0].get("cwd").is_none());
    assert_eq!(result["folder"], bench.terminals().await[0]["cwd"]);
}

#[tokio::test]
async fn open_terminal_in_a_folder_that_is_not_there_is_folder_missing() {
    let bench = Bench::new();
    refused(
        bench.cli("open_terminal", json!({"folder": bench.folder("nowhere"), "command": "ls"})).await,
        ErrorCode::FolderMissing,
    );
    assert!(bench.called().is_empty());
    assert!(!bench.work.join("nowhere").exists());
    let line = bench.last_line();
    assert_eq!((line.host.as_deref(), line.session.as_deref()), (Some(HOST), None));
}

#[tokio::test]
async fn when_the_command_cannot_be_typed_the_terminal_is_not_left_behind() {
    let bench = Bench::new();
    bench.fake.fail_next("terminal.send", refusal("not_ready", "the shell did not settle"));
    let error = refused(
        bench.cli("open_terminal", json!({"folder": bench.here(), "command": "ls"})).await,
        ErrorCode::EngineError,
    );
    assert_eq!(error.message, "the shell did not settle");
    assert_eq!(bench.called(), ["terminal.run", "terminal.send", "terminal.kill", "terminal.rm"]);
    assert!(bench.terminals().await.is_empty(), "the terminal this call opened is gone");
}

#[tokio::test]
async fn a_terminal_that_could_not_be_closed_again_is_named() {
    let bench = Bench::new();
    bench.fake.fail_next("terminal.send", refusal("not_ready", "the shell did not settle"));
    bench.fake.fail_next("terminal.kill", refusal("busy", "not now"));
    let error = refused(
        bench.cli("open_terminal", json!({"folder": bench.here(), "command": "ls"})).await,
        ErrorCode::EngineError,
    );
    let left = bench.terminals().await;
    assert_eq!(left.len(), 1, "the engine would not end it");
    let address = left[0]["address"].as_str().unwrap();
    assert_eq!(
        error.message,
        format!("the shell did not settle. The terminal {address} could not be closed again.")
    );
}

#[tokio::test]
async fn when_the_shell_cannot_be_opened_nothing_is_left() {
    let bench = Bench::new();
    bench.fake.fail_next("terminal.run", refusal("spawn_failed", "cannot start the shell"));
    let error = refused(
        bench.cli("open_terminal", json!({"folder": bench.here(), "command": "ls"})).await,
        ErrorCode::EngineError,
    );
    assert_eq!(error.message, "cannot start the shell");
    assert!(bench.terminals().await.is_empty());
    assert!(bench.fake.calls_of("terminal.send").is_empty());
}

#[tokio::test]
async fn an_engine_that_does_not_answer_in_time_is_a_timeout() {
    let bench = Bench::ready();
    bench.fake.fail_next(
        "terminal.run",
        EngineError::Timeout { method: "terminal.run".to_string(), limit: Duration::from_secs(20) },
    );
    refused(bench.cli("start_session", json!({"folder": bench.here()})).await, ErrorCode::Timeout);
}
