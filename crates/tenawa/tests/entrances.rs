#![cfg(unix)]
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
//! The inside entrances as real processes: the command line and stdio MCP
//! reach the same tools through the service, and hiding exists only there.

mod common;

use common::{Mcp, Service, cli, cli_json, engine, eventually, plain_session, write_settings};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;
use tenawa_agents::AgentSet;
use tenawa_core::names::Dirs;
use tenawa_core::{Level, TOOLS};
use tenawa_engine::{Engine, EngineExt};
use tenawa_store::{Mark, Store};
use tenawa_testkit::EngineSpace;
use tenawa_tools::{Caller, Dispatcher, SystemClock, ToolContext, builtin_tools};

fn ids(rows: &Value) -> Vec<String> {
    rows.as_array().unwrap().iter().map(|row| row["id"].as_str().unwrap().to_string()).collect()
}

/// The engine learns what runs in a new terminal a moment after it started:
/// wait until the rows have stopped changing.
fn settle(space: &EngineSpace) {
    eventually("the new sessions to settle", || {
        let (_, before) = cli_json(space, &["overview", "--scope", "all"]);
        let (_, after) = cli_json(space, &["overview", "--scope", "all"]);
        let known = before["sessions"].as_array().unwrap().iter().all(|row| row["program"] != "");
        (known && before == after).then_some(())
    });
}

/// A dispatcher of the test's own over the space's engine and store: what
/// any entrance, an outside one too, would see.
fn dispatcher_over(space: &EngineSpace) -> Dispatcher {
    let store = Store::open(&Dirs { config: space.config_dir(), data: space.data_dir() }).unwrap();
    let engine: Arc<dyn Engine> = Arc::new(engine(space));
    let context = ToolContext::new(engine, store, AgentSet::builtin(), "outside-view", Arc::new(SystemClock));
    Dispatcher::new(context, builtin_tools([]).unwrap())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_command_line_and_stdio_mcp_give_the_same_result_for_the_same_call() {
    let space = EngineSpace::start().unwrap();
    let _service = Service::start(&space);
    let first = plain_session(&space, "first", BTreeMap::new()).await;
    let second = plain_session(&space, "second", BTreeMap::new()).await;
    let mut mcp = Mcp::start(&space);

    // The same tools, described the same way.
    let listed = mcp.tools();
    let (_, help, _) = cli(&space, &["help"]);
    assert!(!listed.is_empty());
    for tool in &listed {
        let name = tool["name"].as_str().unwrap();
        assert!(TOOLS.iter().any(|spec| spec.name == name), "`{name}` is no tool");
        assert!(help.contains(&format!("\n  {name} ")), "`{name}` is not on the command line:\n{help}");
        assert!(!tool["description"].as_str().unwrap().is_empty());
        assert_eq!(tool["inputSchema"]["type"], "object");
    }
    assert!(listed.iter().all(|tool| tool["name"] != "hide" && tool["name"] != "unhide"));

    settle(&space);

    // The same call, the same result.
    let (code, by_cli) = cli_json(&space, &["overview", "--scope", "all"]);
    let (failed, by_mcp) = mcp.call("overview", json!({"scope": "all"}));
    assert_eq!((code, failed), (0, false));
    assert_eq!(by_cli, by_mcp);
    assert_eq!(ids(&by_cli["sessions"]), [first.clone(), second]);

    let (code, by_cli) = cli_json(&space, &["look", "--id", "first", "--lines", "5"]);
    let (failed, by_mcp) = mcp.call("look", json!({"id": "first", "lines": 5}));
    assert_eq!((code, failed), (0, false));
    assert_eq!(by_cli, by_mcp);
    assert_eq!(by_cli["id"], first);
    assert!(by_cli["screen"].as_str().unwrap().contains("ready"), "{by_cli}");
    // The whole input as one JSON object is the same call again.
    let (_, by_json) = cli_json(&space, &["look", "--json", r#"{"id": "first", "lines": 5}"#]);
    assert_eq!(by_json, by_cli);

    // The same failure, the same error object.
    let (code, by_cli) = cli_json(&space, &["look", "--id", "nobody"]);
    let (failed, by_mcp) = mcp.call("look", json!({"id": "nobody"}));
    assert_eq!((code, failed), (1, true));
    assert_eq!(by_cli, by_mcp);
    assert_eq!(by_cli["error"], "not_found");
    let (code, by_cli) = cli_json(&space, &["look", "--json", r#"{"id": "first", "colour": "red"}"#]);
    let (failed, by_mcp) = mcp.call("look", json!({"id": "first", "colour": "red"}));
    assert_eq!((code, failed), (1, true));
    assert_eq!(by_cli, by_mcp);
    assert_eq!(by_cli["error"], "invalid_input");
    let (failed, no_tool) = mcp.call("fly", json!({}));
    assert!(failed);
    assert_eq!(no_tool["error"], "invalid_input");

    // Both are in the history, each under its own caller, unredacted and
    // without a level.
    let (_, history) = cli_json(&space, &["history", "--limit", "100"]);
    let callers = |kind: &str| {
        let entries = history["entries"].as_array().unwrap();
        entries.iter().filter(|line| line["caller_kind"] == kind && line["caller"] == kind).count()
    };
    assert!(callers("cli") >= 5, "{history}");
    assert_eq!(callers("stdio"), 5, "{history}");
    assert_eq!(callers("connection"), 0, "{history}");

    assert!(mcp.close().success());
}

#[test]
fn without_the_service_both_entrances_answer_server_unreachable() {
    let space = EngineSpace::start().unwrap();
    let (code, answer) = cli_json(&space, &["overview"]);
    assert_eq!(code, 1);
    assert_eq!(answer["error"], "server_unreachable");
    assert!(answer["message"].as_str().unwrap().contains("tenawa serve"), "{answer}");

    let mut mcp = Mcp::start(&space);
    // The tools are still listed: they are part of the program.
    assert!(mcp.tools().iter().any(|tool| tool["name"] == "overview"));
    let (failed, answer) = mcp.call("overview", json!({}));
    assert!(failed);
    assert_eq!(answer["error"], "server_unreachable");

    // The service appears: the same entrances work, nothing is restarted.
    let _service = Service::start(&space);
    let (failed, overview) = mcp.call("overview", json!({}));
    assert!(!failed, "{overview}");
    assert_eq!(cli_json(&space, &["overview"]).0, 0);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn hiding_works_from_inside_only() {
    let space = EngineSpace::start().unwrap();
    let _service = Service::start(&space);
    let shown = plain_session(&space, "shown", BTreeMap::new()).await;
    let secret = plain_session(&space, "secret", BTreeMap::new()).await;
    let outside = Caller::connection("app", Level::Full);
    let dispatcher = dispatcher_over(&space);
    let seen_by = |caller: Caller| {
        let dispatcher = dispatcher.clone();
        async move {
            dispatcher.call(&caller, "overview", json!({"scope": "all"})).await.unwrap()["sessions"].clone()
        }
    };
    assert_eq!(ids(&seen_by(outside.clone()).await), [shown.clone(), secret.clone()]);

    // There is no tool for it: not on the command line's tool path, not in
    // MCP, not for any caller of the dispatcher.
    let (code, refused) = cli_json(&space, &["look", "--json", r#"{"id": "secret", "hidden": true}"#]);
    assert_eq!((code, &refused["error"]), (1, &json!("invalid_input")));
    let mut mcp = Mcp::start(&space);
    for tool in ["hide", "unhide"] {
        let (failed, answer) = mcp.call(tool, json!({"id": "secret"}));
        assert!(failed);
        assert_eq!(answer["error"], "invalid_input", "{tool}");
        let refused = dispatcher.call(&outside, tool, json!({"id": "secret"})).await.unwrap_err();
        assert_eq!(refused.code, tenawa_core::ErrorCode::InvalidInput, "{tool}");
    }
    // Nor does a raw engine call reach the mark: it is tenawa's own file.
    let store = Store::open(&Dirs { config: space.config_dir(), data: space.data_dir() }).unwrap();
    assert!(store.marked(Mark::Hidden).unwrap().is_empty());

    // The command does it, through the service.
    let (code, said, err) = cli(&space, &["hide", "secret"]);
    assert_eq!((code, err.as_str()), (0, ""));
    assert!(said.contains(&secret) && said.contains("hidden now"), "{said}");
    assert_eq!(store.marked(Mark::Hidden).unwrap(), BTreeSet::from([secret.clone()]));
    let labels = engine(&space).get(&secret).await.unwrap().labels.clone();
    assert!(labels.is_empty(), "the mark is not an engine label: {labels:?}");

    // Gone for a connection, whatever it asks; still there for inside callers.
    assert_eq!(ids(&seen_by(outside.clone()).await), std::slice::from_ref(&shown));
    let gone = dispatcher.call(&outside, "look", json!({"id": secret})).await.unwrap_err();
    assert_eq!(gone.code, tenawa_core::ErrorCode::NotFound);
    let rows = seen_by(Caller::cli()).await;
    assert_eq!(ids(&rows), [shown.clone(), secret.clone()]);
    assert_eq!((&rows[0]["hidden"], &rows[1]["hidden"]), (&json!(false), &json!(true)));
    let (_, by_cli) = cli_json(&space, &["overview", "--scope", "all"]);
    assert_eq!(by_cli["sessions"][1]["hidden"], true);
    let (_, by_mcp) = mcp.call("overview", json!({"scope": "all"}));
    assert_eq!(by_mcp["sessions"][1]["hidden"], true);
    let (_, listed, _) = cli(&space, &["ls"]);
    assert!(listed.lines().any(|line| line.starts_with(&secret) && line.contains("hidden")), "{listed}");

    // Without an id: the session this terminal is.
    let inside = common::tenawa(&space).arg("hide").env("HC_TERMINAL_ID", &shown).output().unwrap();
    assert!(inside.status.success(), "{}", String::from_utf8_lossy(&inside.stderr));
    assert!(ids(&seen_by(outside.clone()).await).is_empty());
    let back = common::tenawa(&space).arg("unhide").env("HC_TERMINAL_ID", &shown).output().unwrap();
    assert!(back.status.success());

    let (code, said, _) = cli(&space, &["unhide", &secret]);
    assert_eq!(code, 0);
    assert!(said.contains("shown again"), "{said}");
    assert_eq!(ids(&seen_by(outside).await), [shown, secret]);
    assert!(store.marked(Mark::Hidden).unwrap().is_empty());

    // A session that is not there cannot be hidden.
    let (code, out, err) = cli(&space, &["hide", "nobody"]);
    assert_eq!((code, out.as_str()), (1, ""));
    assert!(err.contains("not_found"), "{err}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn ls_shows_the_sessions_for_a_person_and_as_rows() {
    let space = EngineSpace::start().unwrap();
    let _service = Service::start(&space);
    let (code, empty, _) = cli(&space, &["ls"]);
    assert_eq!((code, empty.as_str()), (0, "No sessions.\n"));

    let address = plain_session(&space, "notes", BTreeMap::new()).await;
    let (code, table, _) = cli(&space, &["ls"]);
    assert_eq!(code, 0);
    let lines: Vec<&str> = table.lines().collect();
    assert!(
        lines[0].starts_with("ID") && lines[0].contains("STATE") && lines[0].contains("FOLDER"),
        "{table}"
    );
    assert!(lines[1].starts_with(&address) && lines[1].contains("notes"), "{table}");
    assert!(lines[1].ends_with(&space.home().display().to_string()), "{table}");

    settle(&space);
    let (code, rows) = cli_json(&space, &["ls", "--json"]);
    assert_eq!(code, 0);
    assert_eq!(ids(&rows), [address]);
    assert_eq!(rows[0]["name"], "notes");
    // A plain terminal runs no agent.
    assert_eq!(cli(&space, &["ls", "--agents"]).1, "No sessions.\n");

    write_settings(&space, "language = \"ko\"\n");
    let (_, korean, _) = cli(&space, &["ls"]);
    assert!(korean.contains("상태") && korean.contains("폴더"), "{korean}");
    // JSON is never translated.
    assert_eq!(cli_json(&space, &["ls", "--json"]).1, rows);
}

#[test]
fn agents_shows_the_definitions_in_use_and_the_files_that_were_skipped() {
    let space = EngineSpace::new().unwrap();
    let folder = space.config_dir().join("agents");
    std::fs::create_dir_all(&folder).unwrap();
    std::fs::write(
        folder.join("robo.toml"),
        "name = \"robo\"\nprograms = [\"robo\"]\ncommand = [\"robo\"]\n",
    )
    .unwrap();
    std::fs::write(folder.join("broken.toml"), "name = \"claude\"\nprograms = [\"x\"]\ncommand = [\"x\"]\n")
        .unwrap();

    let (code, text, _) = cli(&space, &["agents"]);
    assert_eq!(code, 0);
    for expected in ["claude", "codex", "robo", "built-in", "Skipped files", "broken.toml: "] {
        assert!(text.contains(expected), "`{expected}` missing from:\n{text}");
    }
    let (_, json) = cli_json(&space, &["agents", "--json"]);
    assert_eq!(json["agents"].as_array().unwrap().len(), 23);
    assert!(json["rejected"][0]["reason"].as_str().unwrap().contains("built-in"), "{json}");
    assert!(!space.engine_running(), "looking at definitions starts nothing");
}
