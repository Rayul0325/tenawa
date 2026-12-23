#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
//! The creating tools by the rules of Windows (decision 0117), over the in-memory engine: which
//! file the engine is handed, what a batch file is never given, and what is refused before anything
//! is made. The rules are a value, not a `cfg`: these tests run everywhere. No file is run: which
//! files are "there" is said by the test.

mod common;

use common::{Bench, HOST, app, cli};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::path::Path;
use std::sync::Arc;
use tenawa_agents::{AgentSet, USER_DIR_NAME};
use tenawa_core::{ErrorCode, StartMode, ToolError, ToolResult};
use tenawa_engine::{Engine, EngineError, Refusal};
use tenawa_tools::create::Programs;
use tenawa_tools::{Dispatcher, ToolContext, builtin_tools_for};

/// The files that are "there".
const FILES: [&str; 11] = [
    r"C:\tools\native.exe",
    r"C:\tools\shim.cmd",
    r"C:\tools\git.exe",
    r"C:\R&D\tool.cmd",
    r"C:\npm\agent",
    r"C:\npm\agent.cmd",
    r"C:\tools\old.bat",
    r"C:\batchgit\git.cmd",
    r"C:\agents\native.exe",
    r"C:\caps\X.CMD",
    r"C:\caps\y.Bat",
];

/// A prompt the command prompt would act on.
const PROMPT: &str = "fix it & echo INJECTED";

fn definition(name: &str, command: &[&str]) -> String {
    let command = serde_json::to_string(command).unwrap();
    format!(
        "name = \"{name}\"\nprograms = [\"{name}-agent\"]\ncommand = {command}\nprompt_args = [\"{{prompt}}\"]\n"
    )
}

/// A bench whose tools follow the rules of Windows with `search` as the search path.
fn windows_bench_on(search: &str) -> Bench {
    let mut bench = Bench::new();
    let folder = bench.scratch.dirs().config.join(USER_DIR_NAME);
    std::fs::create_dir_all(&folder).unwrap();
    for (name, command) in [
        ("native", vec!["native", "--fixed"]),
        ("shim", vec!["shim", "--fixed"]),
        ("old", vec!["old"]),
        ("odd-argument", vec!["shim", "a&b"]),
        ("odd-path", vec!["tool"]),
        ("no-ending", vec![r"C:\npm\agent"]),
        ("gone", vec!["nowhere"]),
        ("far", vec![r"C:\none\x.exe"]),
        ("relative", vec![r"bin\native.exe"]),
        ("shouting", vec![r"C:\caps\X.CMD"]),
        ("mixed", vec![r"C:\caps\y.Bat"]),
    ] {
        std::fs::write(folder.join(format!("{name}.toml")), definition(name, &command)).unwrap();
    }
    let agents = AgentSet::follow(folder);
    assert!(agents.current().rejected().is_empty(), "{:?}", agents.current().rejected());
    let engine: Arc<dyn Engine> = Arc::new(bench.engine.clone());
    let context = ToolContext::new(engine, bench.store.clone(), agents, HOST, bench.clock.clone());
    let env = BTreeMap::from([("Path".to_string(), search.to_string())]);
    let programs =
        Programs::windows_with(&env, |path: &Path| FILES.iter().any(|file| path.to_str() == Some(file)));
    // The scratch folder is the home folder: a folder is named as `~/…`, which reads the same
    // on every system (a path of the Mac's disk has no drive letter).
    let tools = builtin_tools_for(&programs, Some(&bench.scratch.root), []).unwrap();
    bench.dispatcher = Dispatcher::new(context.clone(), tools);
    bench.context = context;
    bench
}

fn windows_bench() -> Bench {
    let bench = windows_bench_on(r"C:\tools;C:\R&D");
    choose(&bench, Some(StartMode::Ask), None);
    bench
}

fn choose(bench: &Bench, mode: Option<StartMode>, agent: Option<&str>) {
    bench
        .store
        .update_settings(|settings| {
            settings.start_mode = mode;
            settings.default_agent = agent.map(str::to_string);
        })
        .unwrap();
}

async fn start(bench: &Bench, mut input: Value) -> ToolResult {
    input["folder"] = json!("~");
    bench.call(&app(), "start_session", input).await
}

fn refused(result: ToolResult, code: ErrorCode) -> ToolError {
    let error = result.expect_err("refused");
    assert_eq!(error.code, code, "{}", error.message);
    error
}

/// What the engine was asked to run.
fn runs(bench: &Bench) -> Vec<Value> {
    bench.engine.calls_of("terminal.run")
}

fn ended(code: i64) -> Value {
    json!({"terminal": "t1", "ended": true, "reason": "exit", "exit_code": code, "turn": 0, "children": []})
}

#[tokio::test]
async fn a_program_is_handed_to_the_engine_by_the_full_path_found_on_the_search_path() {
    let bench = windows_bench();
    start(&bench, json!({"agent": "native", "args": ["x y"]})).await.unwrap();
    let run = runs(&bench).remove(0);
    assert_eq!(run["argv"], json!([r"C:\tools\native.exe", "--fixed", "x y"]));
    assert!(run.get("env").is_none(), "{run}");
    // The engine runs the file itself: it says when it cannot, so nothing is watched.
    assert!(bench.engine.calls_of("terminal.wait").is_empty());
}

#[tokio::test]
async fn no_program_is_given_the_prompt_of_the_caller_at_its_start() {
    let bench = windows_bench();
    for (agent, file) in
        [("native", r"C:\tools\native.exe"), ("shim", r"C:\tools\shim.cmd"), ("old", r"C:\tools\old.bat")]
    {
        let started = start(&bench, json!({"agent": agent, "prompt": PROMPT})).await.unwrap();
        assert_eq!(started["prompt_sent"], false, "{agent}");
        let argv = runs(&bench).pop().unwrap()["argv"].clone();
        assert_eq!(argv[0], file, "{agent}");
        assert!(!argv.to_string().contains("INJECTED"), "{argv}");
    }
    let input = json!({"name": "app", "root": "~", "agent": "native", "prompt": PROMPT});
    let made = bench.call(&app(), "new_project", input).await.unwrap();
    assert_eq!(made["session"]["prompt_sent"], false);
    assert!(!runs(&bench).pop().unwrap()["argv"].to_string().contains("INJECTED"));
}

#[tokio::test]
async fn an_argument_with_a_character_of_the_command_prompt_is_refused_for_every_program() {
    let bench = windows_bench();
    for special in ["&", "|", "<", ">", "^", "%", "!", "\"", "\r", "\n"] {
        let input = json!({"agent": "native", "args": ["plain", format!("a{special}tnwsecret")]});
        let error = refused(start(&bench, input).await, ErrorCode::InvalidInput);
        assert!(error.message.contains("`args`") && !error.message.contains("tnwsecret"), "{error}");
    }
    assert!(bench.engine.calls().is_empty(), "{:?}", bench.engine.calls());
    let plain = ["a b", "--x=1", r"C:\dir\", "(x);,"];
    start(&bench, json!({"agent": "native", "args": plain})).await.unwrap();
    assert_eq!(
        runs(&bench)[0]["argv"],
        json!([r"C:\tools\native.exe", "--fixed", plain[0], plain[1], plain[2], plain[3]])
    );
}

#[tokio::test]
async fn a_folder_of_another_computer_or_without_a_drive_is_refused_and_not_looked_at() {
    let bench = windows_bench();
    // With two separators: none of these is looked at. The first is a spelling, with two
    // separators, of a folder that IS there, so that a look would find it and start: the long
    // form on Windows, a doubled separator elsewhere.
    let root = bench.scratch.root.display();
    let there = if cfg!(windows) { format!(r"\\?\{root}") } else { format!("/{root}") };
    let two = [
        there.as_str(),
        "//tnw-no-such-computer/share",
        r"\\tnw-no-such-computer\share",
        r"\/tnw-no-such-computer\share",
        r"\\?\C:\x",
        r"~/\\tnw-no-such-computer\share",
    ];
    let without_a_drive = ["C:x", "C:", "x", r"\x", "/tnw-no-such-folder"];
    let asked = |folder: &str| {
        [
            ("start_session", json!({"folder": folder, "agent": "native"})),
            ("open_terminal", json!({"folder": folder})),
            ("new_project", json!({"name": "app", "root": folder, "agent": "native"})),
            ("new_branch", json!({"repo": folder, "branch": "fix", "agent": "native"})),
        ]
    };
    for (folders, words) in [(&two[..], "two separators"), (&without_a_drive[..], "drive letter")] {
        for folder in folders {
            for (tool, input) in asked(folder) {
                let error = refused(bench.call(&cli(), tool, input).await, ErrorCode::InvalidInput);
                assert!(error.message.contains(words), "{tool} {folder}: {error}");
            }
        }
    }
    assert!(bench.engine.calls().is_empty(), "{:?}", bench.engine.calls());
}

#[tokio::test]
async fn every_run_of_a_batch_file_keeps_the_command_prompt_out_of_the_current_folder() {
    let bench = windows_bench();
    start(&bench, json!({"agent": "shim"})).await.unwrap();
    start(&bench, json!({"agent": "old"})).await.unwrap();
    for run in runs(&bench) {
        assert_eq!(run["env"], json!({"NoDefaultCurrentDirectoryInExePath": "1"}), "{run}");
    }
}

#[tokio::test]
async fn the_args_of_a_caller_are_refused_for_a_batch_file_and_nothing_is_started() {
    let bench = windows_bench();
    let error =
        refused(start(&bench, json!({"agent": "shim", "args": ["--x"]})).await, ErrorCode::InvalidInput);
    assert!(error.message.contains("`args`") && error.message.contains("batch file"), "{error}");
    assert!(runs(&bench).is_empty());
    // An empty list is no argument.
    start(&bench, json!({"agent": "shim", "args": []})).await.unwrap();
}

#[tokio::test]
async fn a_batch_file_with_a_character_of_the_command_prompt_in_its_path_or_fixed_arguments_is_not_started() {
    let bench = windows_bench();
    for agent in ["odd-argument", "odd-path"] {
        let error = refused(start(&bench, json!({"agent": agent})).await, ErrorCode::InvalidInput);
        assert!(error.message.contains(agent) && !error.message.contains("R&D"), "{error}");
    }
    assert!(runs(&bench).is_empty());
}

#[tokio::test]
async fn a_program_that_is_not_on_the_search_path_makes_no_terminal() {
    let bench = windows_bench();
    choose(&bench, Some(StartMode::Ask), Some("native"));
    let error = refused(start(&bench, json!({"agent": "gone"})).await, ErrorCode::EngineError);
    assert_eq!(
        error.message,
        "cannot start `nowhere`: it is not on the service's search path. This computer has a default agent: a call that leaves `agent` out asks for that one."
    );
    assert_eq!(error.engine_kind(), Some("program_not_found"));
    assert_eq!(bench.last_line().kind.as_deref(), Some("program_not_found"));
    // No hint when the agent asked for is the default.
    choose(&bench, Some(StartMode::Ask), Some("gone"));
    let error = refused(start(&bench, json!({})).await, ErrorCode::EngineError);
    assert!(!error.message.contains("default agent"), "{error}");
    // The same for a full path that holds no file; the path itself is not said.
    let error = refused(start(&bench, json!({"agent": "far"})).await, ErrorCode::EngineError);
    assert_eq!(error.engine_kind(), Some("program_not_found"));
    assert!(error.message.contains("`far`") && !error.message.contains(r"C:\"), "{error}");
    assert!(bench.engine.calls().is_empty(), "{:?}", bench.engine.calls());
}

#[tokio::test]
async fn a_full_path_is_taken_with_the_ending_of_a_file_that_is_there() {
    let bench = windows_bench();
    // A shell script of that bare name lies beside the `.cmd`: the `.cmd` is what runs.
    start(&bench, json!({"agent": "no-ending"})).await.unwrap();
    assert_eq!(runs(&bench)[0]["argv"], json!([r"C:\npm\agent.cmd"]));
    let error = refused(start(&bench, json!({"agent": "relative"})).await, ErrorCode::InvalidInput);
    assert!(error.message.contains("full path"), "{error}");
    assert_eq!(runs(&bench).len(), 1);
}

#[tokio::test]
async fn a_batch_file_that_ends_at_once_with_another_code_than_0_is_a_failed_start() {
    let bench = windows_bench();
    for (code, word) in [(1, None), (9009, Some("program_not_found"))] {
        bench.engine.answer_next("terminal.wait", ended(code));
        let error = refused(start(&bench, json!({"agent": "shim"})).await, ErrorCode::EngineError);
        assert!(error.message.contains(&format!("ended at once with code {code}")), "{error}");
        assert_eq!(error.engine_kind(), word, "{code}");
    }
    let gone = bench.engine.calls_of("terminal.rm").len();
    assert_eq!(gone, 2, "the terminals are removed");
    bench.engine.answer_next("terminal.wait", ended(0));
    start(&bench, json!({"agent": "shim"})).await.unwrap();
    assert_eq!(bench.engine.calls_of("terminal.rm").len(), gone);
}

#[tokio::test]
async fn a_choice_that_is_missing_names_the_settings_file_and_no_command() {
    let bench = windows_bench();
    for (mode, agent) in [(None, Some("native")), (Some(StartMode::Ask), None)] {
        choose(&bench, mode, agent);
        let error = refused(start(&bench, json!({})).await, ErrorCode::InvalidInput);
        assert!(error.message.contains("settings file"), "{error}");
        assert!(!error.message.contains("tenawa setup"), "{error}");
    }
}

#[tokio::test]
async fn a_project_name_that_climbs_out_or_names_another_place_makes_nothing() {
    let bench = windows_bench();
    let root = bench.scratch.root.join("projects");
    let named = "~/projects";
    std::fs::create_dir_all(&root).unwrap();
    for name in [r"..\x", r"C:\x", "NUL", "x.", "a:b"] {
        let input = json!({"name": name, "root": named, "agent": "native"});
        refused(bench.call(&cli(), "new_project", input).await, ErrorCode::InvalidInput);
    }
    assert_eq!(std::fs::read_dir(&root).unwrap().count(), 0, "something was made");
    assert!(runs(&bench).is_empty());
}

#[tokio::test]
async fn a_new_branch_runs_git_by_the_full_path_of_git_exe_and_never_a_batch_file() {
    let input = || json!({"repo": "~", "branch": "fix", "agent": "native"});
    let bench = windows_bench();
    // The in-memory engine answers no `machine.exec` by itself: what matters is what it was asked.
    let _ = bench.call(&cli(), "new_branch", input()).await;
    let asked = bench.engine.calls_of("machine.exec");
    assert_eq!(asked[0]["argv"][0], r"C:\tools\git.exe", "{asked:?}");

    // The agent is found in a folder of its own, so that only git is what is not found.
    for search in [r"C:\agents", r"C:\batchgit;C:\agents"] {
        let bench = windows_bench_on(search);
        choose(&bench, Some(StartMode::Ask), None);
        let error = refused(bench.call(&cli(), "new_branch", input()).await, ErrorCode::EngineError);
        assert!(error.message.contains("`git.exe` is not on the service's search path"), "{error}");
        assert_eq!(error.engine_kind(), Some("program_not_found"));
        assert!(bench.engine.calls().is_empty(), "{search}: {:?}", bench.engine.calls());
    }
}

#[tokio::test]
async fn the_projects_folder_of_the_settings_is_the_owners_and_is_not_held_to_a_callers_shapes() {
    let bench = windows_bench();
    let projects = bench.scratch.root.join("mine");
    std::fs::create_dir_all(&projects).unwrap();
    bench.store.update_settings(|settings| settings.projects_dir = Some(projects.clone())).unwrap();
    // On the Mac this path has no drive letter, which a caller's folder must have on Windows.
    bench.call(&app(), "new_project", json!({"name": "app", "agent": "native"})).await.unwrap();
    assert!(projects.join("app").is_dir());
}

#[tokio::test]
async fn a_branch_with_a_character_of_the_command_prompt_is_refused_on_windows_and_only_there() {
    let input = |branch: &str| json!({"repo": "~", "branch": branch, "agent": "native"});
    let bench = windows_bench();
    for special in ["&", "|", "<", ">", "^", "%", "!", "\"", "\r", "\n"] {
        let branch = format!("a{special}tnwsecret");
        let error = refused(bench.call(&cli(), "new_branch", input(&branch)).await, ErrorCode::InvalidInput);
        assert!(error.message.contains("`branch`") && !error.message.contains("tnwsecret"), "{error}");
    }
    assert!(bench.engine.calls().is_empty(), "{:?}", bench.engine.calls());

    // The rules of the other systems hand the same name to git.
    let mut bench = windows_bench();
    let tools = builtin_tools_for(&Programs::unix(), Some(&bench.scratch.root), []).unwrap();
    bench.dispatcher = Dispatcher::new(bench.context.clone(), tools);
    let _ = bench.call(&cli(), "new_branch", input("a&b")).await;
    assert_eq!(bench.engine.calls_of("machine.exec")[0]["argv"][0], "git");
}

#[tokio::test]
async fn an_ending_in_capitals_or_mixed_case_is_still_a_batch_file() {
    let bench = windows_bench();
    for (agent, file) in [("shouting", r"C:\caps\X.CMD"), ("mixed", r"C:\caps\y.Bat")] {
        let input = json!({"agent": agent, "args": ["x"]});
        let error = refused(start(&bench, input).await, ErrorCode::InvalidInput);
        assert!(error.message.contains("batch file"), "{error}");
        start(&bench, json!({"agent": agent})).await.unwrap();
        let run = runs(&bench).pop().unwrap();
        assert_eq!(run["argv"], json!([file]));
        assert_eq!(run["env"], json!({"NoDefaultCurrentDirectoryInExePath": "1"}), "{run}");
    }
}

/// An answer of the engine to `machine.exec`: exit code 0 and `stdout` (base64).
fn ran(stdout: &str) -> Value {
    json!({"code": 0, "ms": 1, "signal": null, "stdout": stdout, "stderr": "", "timed_out": false})
}

#[tokio::test]
async fn a_repository_whose_path_the_command_prompt_would_read_is_refused_before_git_runs() {
    let bench = windows_bench();
    let input = json!({"repo": "~/a&tnwsecret", "branch": "fix", "agent": "native"});
    let error = refused(bench.call(&cli(), "new_branch", input.clone()).await, ErrorCode::InvalidInput);
    assert!(error.message.contains("work folder") && !error.message.contains("tnwsecret"), "{error}");
    assert!(bench.engine.calls().is_empty(), "{:?}", bench.engine.calls());

    // The rules of the other systems look for the folder.
    let mut bench = windows_bench();
    let tools = builtin_tools_for(&Programs::unix(), Some(&bench.scratch.root), []).unwrap();
    bench.dispatcher = Dispatcher::new(bench.context.clone(), tools);
    refused(bench.call(&cli(), "new_branch", input).await, ErrorCode::FolderMissing);
}

#[tokio::test]
async fn no_work_folder_is_made_when_its_path_beside_the_repository_would_be_read_as_a_command() {
    let bench = windows_bench();
    // git names the main folder itself: "worktree C:/R&D/repo".
    bench.engine.answer_next("machine.exec", ran("d29ya3RyZWUgQzovUiZEL3JlcG8K"));
    bench.engine.answer_next("machine.exec", ran(""));
    let input = json!({"repo": "~", "branch": "fix", "agent": "native"});
    let error = refused(bench.call(&cli(), "new_branch", input).await, ErrorCode::InvalidInput);
    assert!(error.message.contains("work folder") && !error.message.contains("R&D"), "{error}");
    let asked = bench.engine.calls_of("machine.exec");
    assert_eq!(asked.len(), 2, "{asked:?}");
    assert!(asked.iter().all(|call| !call["argv"].to_string().contains("R&D")), "{asked:?}");
}

#[tokio::test]
async fn a_refusal_of_the_engine_does_not_tell_where_a_program_is() {
    let bench = windows_bench();
    let refusal = |message: &str| {
        EngineError::Refused(Refusal {
            code: -32000,
            kind: Some("spawn_failed".to_string()),
            message: message.to_string(),
            hint: None,
            raw: json!({}),
        })
    };
    for said in [
        r"cannot start C:\tools\native.exe: access denied",
        r#"cannot start "C:\\tools\\native.exe": access denied"#,
        "no such file in c:/TOOLS",
    ] {
        bench.engine.fail_next("terminal.run", refusal(said));
        let error = refused(start(&bench, json!({"agent": "native"})).await, ErrorCode::EngineError);
        assert!(!error.message.to_lowercase().contains("tools"), "{said}: {error}");
        assert!(error.message.contains("native"), "{said}: {error}");
        assert_eq!(error.engine_kind(), Some("spawn_failed"));
    }
    // Words that name no folder are passed on as they are.
    bench.engine.fail_next("terminal.run", refusal("the name is taken"));
    let error = refused(start(&bench, json!({"agent": "native"})).await, ErrorCode::EngineError);
    assert_eq!(error.message, "the name is taken");
    // The same for git, which tenawa found too.
    bench.engine.fail_next("machine.exec", refusal(r"cannot run C:\tools\git.exe: access denied"));
    let branch = json!({"repo": "~", "branch": "fix", "agent": "native"});
    let error = refused(bench.call(&cli(), "new_branch", branch).await, ErrorCode::EngineError);
    assert!(!error.message.contains("tools") && error.message.contains("git.exe"), "{error}");
}
