#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
//! Hiding (product rule 3.4): to every outside caller, whatever its level, a
//! hidden session does not exist. In every tool that can show a session, and
//! in the history.

mod common;
mod watch_support;

use common::{Bench, HOST, acting_probe, app, at, cli, stdio, viewer};
use serde_json::{Value, json};
use std::time::Duration;
use tenawa_core::{CallerKind, ErrorCode};
use tenawa_store::{AlertKind, HistoryEntry, Mark, NewAlert};
use tenawa_tools::Caller;
use watch_support::{Slow, calling_on, clock_follows, watching};

/// Two waiting agents and two finished turns; one of each is hidden.
struct Scene {
    bench: Bench,
    open_waiting: String,
    secret_waiting: String,
    open_done: String,
    secret_done: String,
}

fn scene() -> Scene {
    let bench = Bench::new();
    let open_waiting = bench.agent("open-waiting", Some("blocked"));
    let secret_waiting = bench.agent("secret-waiting", Some("error"));
    let open_done = bench.agent("open-done", Some("done"));
    let secret_done = bench.agent("secret-done", Some("done"));
    bench.engine.set_screen(&secret_waiting, "SECRET SCREEN");
    bench.store.set_mark(Mark::Hidden, &secret_waiting).unwrap();
    // The other spelling a mark may be stored under.
    bench.store.set_mark(Mark::Hidden, &format!("{HOST}/{secret_done}")).unwrap();
    Scene { bench, open_waiting, secret_waiting, open_done, secret_done }
}

fn outside() -> [Caller; 2] {
    [viewer(), app()]
}

fn inside() -> [Caller; 2] {
    [cli(), stdio()]
}

fn ids(rows: &Value) -> Vec<&str> {
    rows.as_array().unwrap().iter().map(|row| row["id"].as_str().unwrap()).collect()
}

#[tokio::test]
async fn overview_leaves_hidden_sessions_out_for_outside_callers_and_marks_them_for_inside_callers() {
    let scene = scene();
    for caller in outside() {
        let result = scene.bench.call(&caller, "overview", json!({"scope": "all"})).await.unwrap();
        assert_eq!(ids(&result["sessions"]), [scene.open_waiting.as_str(), scene.open_done.as_str()]);
        assert_eq!(result["counts"]["error"], 0, "not counted either");
        assert_eq!(result["counts"]["done"], 1);
        assert!(!result.to_string().contains("secret"), "{result}");
        for row in result["sessions"].as_array().unwrap() {
            assert!(row.get("hidden").is_none(), "an outside caller's row has no `hidden`");
        }
    }
    for caller in inside() {
        let result = scene.bench.call(&caller, "overview", json!({})).await.unwrap();
        let hidden: Vec<(&str, &Value)> = result["sessions"]
            .as_array()
            .unwrap()
            .iter()
            .map(|row| (row["id"].as_str().unwrap(), &row["hidden"]))
            .collect();
        assert_eq!(
            hidden,
            [
                (scene.open_waiting.as_str(), &json!(false)),
                (scene.secret_waiting.as_str(), &json!(true)),
                (scene.open_done.as_str(), &json!(false)),
                (scene.secret_done.as_str(), &json!(true)),
            ]
        );
    }
}

#[tokio::test]
async fn overview_queries_cannot_reach_a_hidden_session() {
    let scene = scene();
    let result =
        scene.bench.call(&viewer(), "overview", json!({"query": "secret", "scope": "all"})).await.unwrap();
    assert_eq!(result["sessions"], json!([]));
    let result = scene.bench.call(&cli(), "overview", json!({"query": "secret"})).await.unwrap();
    assert_eq!(result["sessions"].as_array().unwrap().len(), 2);
}

#[tokio::test]
async fn my_turn_leaves_hidden_sessions_out_for_outside_callers() {
    let scene = scene();
    for caller in outside() {
        let result = scene.bench.call(&caller, "my_turn", json!({})).await.unwrap();
        assert_eq!(ids(&result["waiting"]), [scene.open_waiting.as_str()]);
        assert_eq!(ids(&result["finished"]), [scene.open_done.as_str()]);
        assert!(!result.to_string().contains("SECRET SCREEN") && !result.to_string().contains("secret"));
    }
    // The hidden screen was not even read for them.
    let read: Vec<Value> = scene.bench.engine.calls_of("terminal.read");
    assert!(read.iter().all(|params| params["terminal"] != json!(scene.secret_waiting)), "{read:?}");

    let result = scene.bench.call(&cli(), "my_turn", json!({})).await.unwrap();
    assert_eq!(ids(&result["waiting"]), [scene.open_waiting.as_str(), scene.secret_waiting.as_str()]);
    assert_eq!(result["waiting"][1]["screen"], "SECRET SCREEN");
    assert_eq!(result["waiting"][1]["hidden"], true);
    assert_eq!(ids(&result["finished"]), [scene.open_done.as_str(), scene.secret_done.as_str()]);
}

#[tokio::test]
async fn look_cannot_find_a_hidden_session_for_outside_callers_however_it_is_named() {
    let scene = scene();
    let names = [
        scene.secret_waiting.clone(),
        format!("{HOST}/{}", scene.secret_waiting),
        "secret-waiting".to_string(),
        scene.secret_done.clone(),
        "secret-done".to_string(),
    ];
    for caller in outside() {
        for id in &names {
            let error = scene.bench.call(&caller, "look", json!({"id": id})).await.unwrap_err();
            assert_eq!(error.code, ErrorCode::NotFound, "{id} for {}", caller.name());
            assert!(!error.to_json().to_string().contains("SECRET SCREEN"));
        }
        assert!(scene.bench.call(&caller, "look", json!({"id": scene.open_waiting})).await.is_ok());
    }
    assert!(
        scene
            .bench
            .engine
            .calls_of("terminal.read")
            .iter()
            .all(|params| params["terminal"] != json!(scene.secret_waiting))
    );

    for caller in inside() {
        let result = scene.bench.call(&caller, "look", json!({"id": "secret-waiting"})).await.unwrap();
        assert_eq!((&result["screen"], &result["hidden"]), (&json!("SECRET SCREEN"), &json!(true)));
    }
}

#[tokio::test]
async fn a_hidden_session_is_no_candidate_and_does_not_make_a_name_ambiguous() {
    let bench = Bench::new();
    let open = bench.agent("twin", Some("idle"));
    let secret = bench.agent("twin", Some("idle"));
    let other = bench.agent("twin", Some("idle"));
    bench.store.set_mark(Mark::Hidden, &secret).unwrap();

    let error = bench.call(&viewer(), "look", json!({"id": "twin"})).await.unwrap_err();
    assert_eq!(error.code, ErrorCode::Ambiguous);
    assert_eq!(ids(&error.extra["candidates"]), [open.as_str(), other.as_str()]);
    let inside = bench.call(&cli(), "look", json!({"id": "twin"})).await.unwrap_err();
    assert_eq!(ids(&inside.extra["candidates"]).len(), 3);

    bench.store.set_mark(Mark::Hidden, &other).unwrap();
    assert_eq!(bench.call(&viewer(), "look", json!({"id": "twin"})).await.unwrap()["id"], json!(open));
}

#[tokio::test]
async fn a_hidden_parent_is_not_named_to_outside_callers_in_any_row() {
    let bench = Bench::new();
    let secret = bench.agent("secret-lead", Some("working"));
    let child = |name: &str, state: &str| {
        let address = bench.engine.add_terminal(json!({
            "name": name, "parent": secret,
            "foreground": {"name": "claude", "argv": ["claude"], "cwd": "/work", "pid": 9}
        }));
        bench.engine.set_status(&address, Some(json!({"state": state})));
        address
    };
    let waiting = child("twin", "blocked");
    let done = child("twin", "done");
    bench.store.set_mark(Mark::Hidden, &secret).unwrap();
    let parents = |rows: &Value| -> Vec<Value> {
        rows.as_array().unwrap().iter().map(|row| row["parent"].clone()).collect()
    };

    for caller in outside() {
        let overview = bench.call(&caller, "overview", json!({})).await.unwrap();
        assert_eq!(ids(&overview["sessions"]), [waiting.as_str(), done.as_str()]);
        assert_eq!(parents(&overview["sessions"]), [Value::Null, Value::Null]);
        let turn = bench.call(&caller, "my_turn", json!({})).await.unwrap();
        assert_eq!(parents(&turn["waiting"]), [Value::Null]);
        assert_eq!(parents(&turn["finished"]), [Value::Null]);
        let look = bench.call(&caller, "look", json!({"id": waiting})).await.unwrap();
        assert_eq!(look["parent"], Value::Null);
        let ambiguous = bench.call(&caller, "look", json!({"id": "twin"})).await.unwrap_err();
        assert_eq!(ambiguous.code, ErrorCode::Ambiguous);
        assert_eq!(parents(&ambiguous.extra["candidates"]), [Value::Null, Value::Null]);
        for answer in [overview, turn, look, ambiguous.to_json()] {
            assert!(!answer.to_string().contains(&format!("\"{secret}\"")), "{answer}");
        }
    }
    for caller in inside() {
        let overview = bench.call(&caller, "overview", json!({})).await.unwrap();
        assert_eq!(parents(&overview["sessions"]), [Value::Null, json!(secret), json!(secret)]);
        let look = bench.call(&caller, "look", json!({"id": waiting})).await.unwrap();
        assert_eq!(look["parent"], json!(secret));
        let ambiguous = bench.call(&caller, "look", json!({"id": "twin"})).await.unwrap_err();
        assert_eq!(parents(&ambiguous.extra["candidates"]), [json!(secret), json!(secret)]);
    }
}

#[tokio::test]
async fn a_hidden_session_that_finished_is_not_found_rather_than_not_running() {
    let bench = Bench::with_tools(tenawa_tools::read::tools().into_iter().chain([acting_probe("say")]));
    let open = bench.agent("open-waiting", Some("blocked"));
    let secret = bench.agent("secret-waiting", Some("error"));
    bench.store.set_mark(Mark::Hidden, &secret).unwrap();
    bench.engine.finish(&secret, 0);
    bench.engine.finish(&open, 0);

    // A tool that acts on a session: `not_running`, unless the session does not exist for the caller.
    let hidden = bench.call(&app(), "say", json!({"id": "secret-waiting"})).await;
    assert_eq!(hidden.unwrap_err().code, ErrorCode::NotFound);
    assert_eq!((bench.last_line().host, bench.last_line().session), (None, None));
    let shown = bench.call(&app(), "say", json!({"id": "open-waiting"})).await;
    assert_eq!(shown.unwrap_err().code, ErrorCode::NotRunning);
    let inside = bench.call(&cli(), "say", json!({"id": "secret-waiting"})).await;
    assert_eq!(inside.unwrap_err().code, ErrorCode::NotRunning);

    // A tool that only reads: a finished session is not there, hidden or not.
    for (caller, id) in [(viewer(), "secret-waiting"), (viewer(), "open-waiting"), (cli(), "secret-waiting")]
    {
        let error = bench.call(&caller, "look", json!({"id": id})).await.unwrap_err();
        assert_eq!(error.code, ErrorCode::NotFound, "{id} for {}", caller.name());
    }
}

#[tokio::test]
async fn what_the_service_saw_of_a_hidden_session_survives_the_calls_of_outside_callers() {
    let scene = scene();
    scene.bench.call(&cli(), "overview", json!({})).await.unwrap();
    scene.bench.engine.set_status(&scene.secret_waiting, Some(json!({"state": "blocked"})));
    scene.bench.clock.advance(Duration::from_secs(10));
    let seen = scene.bench.call(&cli(), "look", json!({"id": scene.secret_waiting})).await.unwrap();
    assert_eq!(seen["since"], "2026-03-01T10:00:10Z");

    scene.bench.call(&viewer(), "overview", json!({})).await.unwrap();
    scene.bench.call(&viewer(), "my_turn", json!({})).await.unwrap();
    scene.bench.clock.advance(Duration::from_secs(10));
    let again = scene.bench.call(&cli(), "look", json!({"id": scene.secret_waiting})).await.unwrap();
    assert_eq!(again["since"], "2026-03-01T10:00:10Z", "an outside caller's look around forgets nothing");
}

fn alert(id: &str, host: &str) -> NewAlert {
    NewAlert {
        at: at("2026-03-01T09:59:00Z"),
        kind: AlertKind::NeedsYou,
        wait_kind: Some("question".to_string()),
        id: id.to_string(),
        host: host.to_string(),
        name: Some(format!("name-of-{id}")),
        title: None,
        msg: None,
        turn: Some(1),
        reminder: false,
        after_restart: false,
    }
}

fn seqs(result: &Value) -> Vec<u64> {
    result["alerts"].as_array().unwrap().iter().map(|alert| alert["seq"].as_u64().unwrap()).collect()
}

#[tokio::test]
async fn whats_new_leaves_out_the_alerts_of_sessions_hidden_now() {
    let scene = scene();
    let store = &scene.bench.store;
    store.append_alert(alert(&scene.open_waiting, HOST)).unwrap(); // 1
    store.append_alert(alert(&scene.secret_waiting, HOST)).unwrap(); // 2
    store.append_alert(alert(&scene.secret_done, HOST)).unwrap(); // 3 (hidden under the other spelling)
    // 4: of a computer that is not there (any more). Nobody can say whether
    // its session was hidden: an outside caller is not shown it.
    store.append_alert(alert(&scene.open_waiting, "another-computer")).unwrap();
    store.append_alert(alert(&scene.open_done, HOST)).unwrap(); // 5
    store.append_alert(alert(&scene.secret_waiting, HOST)).unwrap(); // 6

    for caller in outside() {
        let recent = scene.bench.call(&caller, "whats_new", json!({})).await.unwrap();
        assert_eq!(seqs(&recent), [1, 5]);
        assert_eq!(recent["cursor"], 6, "the cursor moves past what was left out");
        let after = scene.bench.call(&caller, "whats_new", json!({"cursor": 1})).await.unwrap();
        assert_eq!((seqs(&after), &after["cursor"]), (vec![5], &json!(6)));
        let only_hidden = scene.bench.call(&caller, "whats_new", json!({"cursor": 5})).await.unwrap();
        assert_eq!(only_hidden, json!({"alerts": [], "cursor": 6}));
        assert!(!recent.to_string().contains(&format!("name-of-{}", scene.secret_done)));
    }
    for caller in inside() {
        let recent = scene.bench.call(&caller, "whats_new", json!({})).await.unwrap();
        assert_eq!(seqs(&recent), [1, 2, 3, 4, 5, 6]);
    }

    // Hidden now is what counts: once shown again, its alerts are back.
    store.clear_mark(Mark::Hidden, &scene.secret_waiting).unwrap();
    assert_eq!(seqs(&scene.bench.call(&viewer(), "whats_new", json!({})).await.unwrap()), [1, 2, 5, 6]);
}

fn line(second: u32, tool: &str, host: Option<&str>, session: Option<&str>) -> HistoryEntry {
    HistoryEntry {
        at: at(&format!("2026-03-01T09:00:{second:02}Z")),
        caller: "cli".to_string(),
        caller_kind: CallerKind::Cli,
        tool: tool.to_string(),
        host: host.map(str::to_string),
        session: session.map(str::to_string),
        ok: true,
        error: None,
        ms: 1,
        kind: None,
    }
}

fn tools_of(result: &Value) -> Vec<&str> {
    result["entries"]
        .as_array()
        .unwrap()
        .iter()
        .map(|entry| entry["tool"].as_str().unwrap())
        .filter(|tool| *tool != "history")
        .collect()
}

#[tokio::test]
async fn history_never_gives_an_outside_caller_a_line_aimed_at_a_hidden_session() {
    let scene = scene();
    let store = &scene.bench.store;
    let qualified = format!("{HOST}/{}", scene.secret_waiting);
    // The lines an outside caller may still be shown are lines of calls that
    // changed something (a read call of an inside caller is not shown at all,
    // `history_inside_…` below): a line aimed at a hidden session is not shown
    // beside them.
    for entry in [
        line(1, "keep_alive", None, None),
        line(2, "say", Some(HOST), Some(&scene.secret_waiting)),
        line(3, "mute", Some(HOST), Some(&scene.open_waiting)),
        line(4, "press", Some(HOST), Some(&qualified)),
        line(5, "mute", None, Some(&scene.secret_done)),
        // Aimed at a computer that is not there (any more): not shown either,
        // whatever its session was.
        line(6, "stop_turn", Some("another-computer"), Some(&scene.open_waiting)),
        line(8, "engine_call", Some("another-computer"), None),
        line(7, "end_session", Some(HOST), Some(&scene.secret_done)),
    ] {
        store.append_history(&entry).unwrap();
    }

    for caller in outside() {
        let result = scene.bench.call(&caller, "history", json!({})).await.unwrap();
        assert_eq!(tools_of(&result), ["mute", "keep_alive"], "for {}", caller.name());
        let text = result.to_string();
        assert!(!text.contains(&format!("\"{}\"", scene.secret_done)), "{text}");
        // Filters do not bring them back.
        let said = scene.bench.call(&caller, "history", json!({"tool": "say"})).await.unwrap();
        assert_eq!((tools_of(&said), &said["count"]), (vec![], &json!(0)));
        let muted = scene.bench.call(&caller, "history", json!({"tool": "mute"})).await.unwrap();
        assert_eq!(muted["count"], 1, "for {}", caller.name());
        assert_eq!(muted["entries"][0]["session"], json!(scene.open_waiting));
    }
    for caller in inside() {
        let result = scene.bench.call(&caller, "history", json!({})).await.unwrap();
        assert_eq!(
            tools_of(&result),
            ["engine_call", "end_session", "stop_turn", "mute", "press", "mute", "say", "keep_alive"],
            "for {}",
            caller.name()
        );
    }
}

#[tokio::test]
async fn the_limit_of_history_counts_only_the_lines_an_outside_caller_may_see() {
    let scene = scene();
    let store = &scene.bench.store;
    store.append_history(&line(1, "mute", Some(HOST), Some(&scene.open_waiting))).unwrap();
    store.append_history(&line(2, "mute", Some(HOST), Some(&scene.open_done))).unwrap();
    for second in 3..9 {
        store.append_history(&line(second, "say", Some(HOST), Some(&scene.secret_waiting))).unwrap();
    }
    let result = scene.bench.call(&viewer(), "history", json!({"limit": 2, "caller": "cli"})).await.unwrap();
    assert_eq!(result["count"], 2);
    let sessions: Vec<&Value> =
        result["entries"].as_array().unwrap().iter().map(|entry| &entry["session"]).collect();
    assert_eq!(sessions, [&json!(scene.open_done), &json!(scene.open_waiting)]);
}

#[tokio::test]
async fn what_an_inside_caller_did_to_a_hidden_session_is_recorded_and_stays_out_of_an_outside_history() {
    let scene = scene();
    scene.bench.call(&cli(), "mute", json!({"id": "secret-waiting", "on": true})).await.unwrap();
    scene.bench.call(&cli(), "mute", json!({"id": "open-waiting", "on": true})).await.unwrap();
    let recorded = scene.bench.last_line();
    assert_eq!(recorded.session.as_deref(), Some(scene.open_waiting.as_str()));

    let outside = scene.bench.call(&viewer(), "history", json!({"tool": "mute"})).await.unwrap();
    assert_eq!(outside["count"], 1);
    assert_eq!(outside["entries"][0]["session"], json!(scene.open_waiting));
    let inside = scene.bench.call(&cli(), "history", json!({"tool": "mute"})).await.unwrap();
    assert_eq!(inside["count"], 2);
    assert_eq!(inside["entries"][1]["session"], json!(scene.secret_waiting));
}

// ---- the history of an outside caller holds no read call of an inside caller

/// The four inside callers as the history names them: the command line and the
/// stdio entry of this computer and of a joined one.
const INSIDE_CALLERS: [(&str, CallerKind); 4] = [
    ("cli", CallerKind::Cli),
    ("stdio", CallerKind::Stdio),
    ("mb:cli", CallerKind::Cli),
    ("mb:stdio", CallerKind::Stdio),
];

/// The eight tools the table says only read, asked without an action.
const READ_TOOLS: [&str; 8] = [
    "overview",
    "my_turn",
    "look",
    "whats_new",
    "history",
    "find_conversations",
    "accounts",
    "engine_functions",
];

/// A line `n` seconds after nine o'clock, by `caller` of `kind`.
fn line_of(n: u32, caller: &str, kind: CallerKind, tool: &str) -> HistoryEntry {
    HistoryEntry {
        at: at(&format!("2026-03-01T09:{:02}:{:02}Z", n / 60, n % 60)),
        caller: caller.to_string(),
        caller_kind: kind,
        tool: tool.to_string(),
        host: None,
        session: None,
        ok: true,
        error: None,
        ms: 5,
        kind: None,
    }
}

/// The `(caller, tool)` of the lines of an answer that an inside caller made,
/// whatever their order.
fn inside_lines(result: &Value) -> std::collections::BTreeSet<(String, String)> {
    result["entries"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|entry| entry["caller_kind"] != "connection")
        .map(|entry| {
            (entry["caller"].as_str().unwrap().to_string(), entry["tool"].as_str().unwrap().to_string())
        })
        .collect()
}

#[tokio::test]
async fn history_inside_read_lines_of_every_inside_kind_are_not_shown_to_an_outside_caller() {
    let bench = Bench::new();
    // The table is what says which tools only read: driven by it, one line of
    // every tool by every inside caller.
    let reads: Vec<&str> = tenawa_core::TOOLS
        .iter()
        .filter(|spec| !spec.effect_for(None).is_change())
        .map(|spec| spec.name)
        .collect();
    assert_eq!(reads, READ_TOOLS, "the table's read tools asked without an action");
    let mut n = 0;
    for spec in &tenawa_core::TOOLS {
        for (caller, kind) in INSIDE_CALLERS {
            bench.store.append_history(&line_of(n, caller, kind, spec.name)).unwrap();
            n += 1;
        }
    }
    let expected = |only_changes: bool| -> std::collections::BTreeSet<(String, String)> {
        let mut lines = std::collections::BTreeSet::new();
        for spec in &tenawa_core::TOOLS {
            for (caller, _) in INSIDE_CALLERS {
                if !only_changes || spec.effect_for(None).is_change() {
                    lines.insert((caller.to_string(), spec.name.to_string()));
                }
            }
        }
        lines
    };
    for caller in outside() {
        let result = bench.call(&caller, "history", json!({"limit": 500})).await.unwrap();
        let shown = inside_lines(&result);
        for read in READ_TOOLS {
            assert!(shown.iter().all(|(_, tool)| tool != read), "{read} shown to {}", caller.name());
        }
        // `alert_targets` is the one tool of the table with a change among its
        // rows: a line does not say which row, so it is told with the changes.
        assert!(shown.contains(&("cli".to_string(), "alert_targets".to_string())));
        assert_eq!(shown, expected(true), "for {}", caller.name());
        assert_eq!(shown.len(), 13 * INSIDE_CALLERS.len());
    }
    for caller in inside() {
        let result = bench.call(&caller, "history", json!({"limit": 500})).await.unwrap();
        assert_eq!(inside_lines(&result), expected(false), "for {}", caller.name());
    }
}

#[tokio::test]
async fn history_inside_act_lines_and_those_of_alert_targets_and_engine_call_are_shown_with_no_duration() {
    // `alert_targets` is made by another crate: a stand-in under its name.
    let spec = tenawa_tools::InputSpec::new().optional("action", tenawa_tools::Kind::text(10), "The action.");
    let (alert_targets, _) = common::probe("alert_targets", spec, |_, _| Box::pin(async { Ok(json!({})) }));
    let bench = Bench::with_extra([alert_targets]);
    let open = bench.agent("open", Some("working"));
    let reads = [
        ("overview", json!({})),
        ("my_turn", json!({})),
        ("look", json!({"id": "open"})),
        ("whats_new", json!({})),
        ("engine_functions", json!({})),
        ("accounts", json!({})),
        ("find_conversations", json!({})),
        ("history", json!({})),
    ];
    for (tool, input) in &reads {
        // Whether the call is answered does not matter here: it is recorded.
        let _ = bench.call(&cli(), tool, input.clone()).await;
    }
    for (tool, input) in [
        ("mute", json!({"id": "open", "on": true})),
        ("alert_targets", json!({"action": "list"})),
        ("engine_call", json!({"function": "terminal.list", "args": {}})),
    ] {
        bench.call(&stdio(), tool, input).await.unwrap();
    }
    let recorded: Vec<String> = bench.history().into_iter().map(|line| line.tool).collect();
    for (tool, _) in &reads {
        assert!(recorded.iter().any(|recorded| recorded == tool), "{tool} was recorded");
    }

    for caller in outside() {
        let result = bench.call(&caller, "history", json!({"limit": 500})).await.unwrap();
        let from_inside: Vec<&Value> = result["entries"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|e| e["caller_kind"] != "connection")
            .collect();
        let tools: Vec<&str> = from_inside.iter().map(|entry| entry["tool"].as_str().unwrap()).collect();
        assert_eq!(tools, ["engine_call", "alert_targets", "mute"], "for {}", caller.name());
        for entry in from_inside {
            assert_eq!(entry["caller"], "stdio");
            assert_eq!(entry["ms"], Value::Null, "{entry}");
            assert_eq!(entry["ok"], true);
        }
    }
    // The line aimed at an open session names it, as it did.
    let muted = bench.call(&viewer(), "history", json!({"tool": "mute"})).await.unwrap();
    assert_eq!(muted["entries"][0]["session"], json!(open));
}

#[tokio::test]
async fn history_inside_count_limit_and_filters_see_only_the_lines_the_caller_may_see() {
    let bench = Bench::new();
    let store = &bench.store;
    store.append_history(&line_of(1, "app", CallerKind::Connection, "mute")).unwrap();
    for n in 2..5 {
        store.append_history(&line_of(n, "cli", CallerKind::Cli, "say")).unwrap();
    }
    // The newest lines are the reads: with them counted, `limit` would be
    // used up on lines that are not shown.
    for n in 5..15 {
        store.append_history(&line_of(n, "cli", CallerKind::Cli, "look")).unwrap();
        store.append_history(&line_of(n, "stdio", CallerKind::Stdio, "my_turn")).unwrap();
    }
    let reader = viewer();
    let ask = |input: Value| bench.call(&reader, "history", input);
    // Asked first, so that no line of the reader's own is in the answer yet.
    let all = ask(json!({})).await.unwrap();
    assert_eq!(all["count"], 4);
    assert_eq!(tools_of(&all), ["say", "say", "say", "mute"]);
    let two = ask(json!({"limit": 2, "caller": "cli"})).await.unwrap();
    assert_eq!((two["count"].as_u64(), tools_of(&two)), (Some(2), vec!["say", "say"]));
    let three = ask(json!({"limit": 500, "caller": "cli"})).await.unwrap();
    assert_eq!((three["count"].as_u64(), tools_of(&three)), (Some(3), vec!["say"; 3]));
    let by_app = ask(json!({"caller": "app"})).await.unwrap();
    assert_eq!(tools_of(&by_app), ["mute"]);
    for read in ["look", "my_turn"] {
        let by_tool = ask(json!({"tool": read})).await.unwrap();
        assert_eq!((by_tool["count"].as_u64(), by_tool["entries"].as_array().unwrap().len()), (Some(0), 0));
    }
    let stdio_lines = ask(json!({"caller": "stdio"})).await.unwrap();
    assert_eq!(stdio_lines["count"], 0);
    let since = ask(json!({"since": "2026-03-01T09:00:05Z", "caller": "cli"})).await.unwrap();
    assert_eq!(since["count"], 0, "only reads are that recent");
    // An inside reader counts them all.
    for (caller, count) in [("cli", 3 + 10), ("stdio", 10)] {
        let inside = bench.call(&cli(), "history", json!({"limit": 500, "caller": caller})).await.unwrap();
        assert_eq!(inside["count"], count, "{caller}");
    }
}

#[tokio::test]
async fn history_inside_a_line_of_a_name_the_table_does_not_know_is_not_shown_to_an_outside_caller() {
    let bench = Bench::new();
    for (n, (caller, kind)) in INSIDE_CALLERS.into_iter().enumerate() {
        let n = u32::try_from(n).unwrap();
        bench.store.append_history(&line_of(n, caller, kind, "(unknown)")).unwrap();
        bench.store.append_history(&line_of(n + 10, caller, kind, "an_older_name")).unwrap();
        bench.store.append_history(&line_of(n + 20, caller, kind, "say")).unwrap();
    }
    // A connection that asks for a tool nobody has leaves a line too: that is
    // its own call (the fail-closed rule is about what an inside caller did).
    let unknown = bench.call(&viewer(), "nonesuch", json!({})).await;
    assert_eq!(unknown.unwrap_err().code, ErrorCode::InvalidInput);
    for caller in outside() {
        let result = bench.call(&caller, "history", json!({"limit": 500})).await.unwrap();
        let from_inside: Vec<&str> = result["entries"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|entry| entry["caller_kind"] != "connection")
            .map(|entry| entry["tool"].as_str().unwrap())
            .collect();
        assert_eq!(from_inside, ["say"; 4], "for {}", caller.name());
        let names: Vec<&str> =
            result["entries"].as_array().unwrap().iter().map(|e| e["tool"].as_str().unwrap()).collect();
        assert!(names.contains(&"(unknown)"), "the connection's own line is shown: {names:?}");
    }
    let inside = bench.call(&cli(), "history", json!({"limit": 500})).await.unwrap();
    let names: Vec<&str> =
        inside["entries"].as_array().unwrap().iter().map(|e| e["tool"].as_str().unwrap()).collect();
    assert_eq!(names.iter().filter(|name| **name == "an_older_name").count(), 4);
}

#[tokio::test(start_paused = true)]
async fn history_inside_a_slow_read_of_a_hidden_screen_leaves_no_line_for_an_outside_reader() {
    let slow = Slow::new();
    slow.agent("open", "working");
    let secret = slow.agent("secret", "blocked");
    slow.store.set_mark(Mark::Hidden, &secret).unwrap();
    // Reading a screen takes 3 s: an inside caller's `my_turn` reads the
    // screen of the hidden session that waits, an outside caller's does not.
    slow.stall.hold("terminal.read", Duration::from_secs(3));
    let _following = clock_follows(&slow.clock);

    let reader = viewer();
    for round in 0..4_usize {
        let answer = slow.call(&reader, "history", json!({"limit": 500})).await.unwrap();
        // Only the reader's own earlier reads of the history are in it: the
        // `my_turn` calls of the owner, and how many there are, are not.
        let entries = answer["entries"].as_array().unwrap();
        assert_eq!(entries.len(), round, "round {round}: {answer}");
        for entry in entries {
            assert_eq!((entry["caller"].as_str(), entry["tool"].as_str()), (Some("viewer"), Some("history")));
        }
        tokio::time::sleep(Duration::from_secs(2)).await;
        let turn = slow.call(&cli(), "my_turn", json!({})).await.unwrap();
        assert_eq!(turn["waiting"][0]["hidden"], true, "the owner is told of it, and the call was slow");
    }
    let after = slow.call(&reader, "history", json!({"limit": 500})).await.unwrap();
    assert_eq!(after["count"], 4);
    assert!(!after.to_string().contains("my_turn"), "{after}");

    // The owner sees the calls, and that they took what the screens took.
    let owner = slow.call(&cli(), "history", json!({"tool": "my_turn"})).await.unwrap();
    assert_eq!(owner["count"], 4);
    for entry in owner["entries"].as_array().unwrap() {
        assert!(entry["ms"].as_u64().unwrap() >= 2_000, "the call took what the slow read took: {entry}");
    }
    // What the owner does is shown, without how long it took.
    slow.call(&cli(), "mute", json!({"id": "open", "on": true})).await.unwrap();
    let last = slow.call(&reader, "history", json!({"limit": 500})).await.unwrap();
    assert_eq!(last["entries"][0]["tool"], "mute");
    assert_eq!(last["entries"][0]["ms"], Value::Null);
}

#[tokio::test]
async fn when_the_marks_cannot_be_read_an_outside_caller_gets_nothing() {
    let scene = scene();
    scene.bench.store.append_alert(alert(&scene.open_waiting, HOST)).unwrap();
    std::fs::write(scene.bench.store.data_dir().join("marks.json"), "{ not json").unwrap();
    for (tool, input) in [
        ("overview", json!({})),
        ("my_turn", json!({})),
        ("look", json!({"id": scene.open_waiting})),
        ("whats_new", json!({})),
        ("history", json!({})),
    ] {
        let error = scene.bench.call(&viewer(), tool, input).await.unwrap_err();
        assert_eq!(error.code, ErrorCode::Internal, "{tool}");
    }
}

// ---- keeping watch (`my_turn` with `wait`): a hidden session ends nobody's wait

/// What a watch of `caller` shows when `hidden_waits` (a hidden session
/// starts to wait five seconds in) or not: the answer, how long the call
/// took on tokio's clock and the time written to the history.
async fn watch_over_a_hidden_session(caller: Caller, hidden_waits: bool) -> (Value, Duration, u64) {
    let bench = Bench::new();
    bench.agent("open", Some("working"));
    let secret = bench.agent("secret", Some("working"));
    bench.engine.set_screen(&secret, "SECRET SCREEN");
    bench.store.set_mark(Mark::Hidden, &secret).unwrap();
    let _following = clock_follows(&bench.clock);

    let call = watching(&bench, caller, json!({"wait": 20}));
    tokio::time::sleep(Duration::from_secs(5)).await;
    if hidden_waits {
        bench.engine.set_status(&secret, Some(json!({"state": "blocked", "kind": "question"})));
    }
    let (result, took) = call.await.unwrap();
    (result.unwrap(), took, bench.last_line().ms)
}

#[tokio::test(start_paused = true)]
async fn my_turn_wait_is_not_ended_by_a_hidden_session_that_starts_to_wait_for_an_outside_caller() {
    for caller in outside() {
        let (result, took, _) = watch_over_a_hidden_session(caller.clone(), true).await;
        assert!(took >= Duration::from_secs(20), "{}: ended after {took:?}", caller.name());
        assert_eq!(result["woke"], json!([]), "{}", caller.name());
        assert_eq!(result["waiting"], json!([]));
        assert_eq!(result["mark"], "m", "the mark names nothing that is hidden");
        assert!(!result.to_string().contains("SECRET") && !result.to_string().contains("secret"), "{result}");
    }
}

#[tokio::test(start_paused = true)]
async fn my_turn_wait_is_not_ended_by_a_hidden_session_that_starts_to_wait_for_an_inside_caller_either() {
    for caller in inside() {
        let (result, took, _) = watch_over_a_hidden_session(caller.clone(), true).await;
        assert!(took >= Duration::from_secs(20), "{}: ended after {took:?}", caller.name());
        assert_eq!(result["woke"], json!([]), "{}: the wait is not ended for it", caller.name());
        assert_eq!(result["mark"], "m");
        // The answer is what an inside caller always sees: the hidden session is there.
        assert_eq!(ids(&result["waiting"]).len(), 1);
        assert_eq!(result["waiting"][0]["hidden"], true);
        assert_eq!(result["waiting"][0]["screen"], "SECRET SCREEN");
    }
}

/// A watch of `caller` that lasts 20 s over a hidden session that, when `hidden_waits`, starts to
/// wait five seconds in. The engine takes 3 s over every read of a screen, so that building an
/// answer that lists a waiting session takes time, as it does on a real engine.
async fn slow_watch_over_a_hidden_session(caller: Caller, hidden_waits: bool) -> (Value, Duration) {
    let slow = Slow::new();
    slow.agent("open", "working");
    let secret = slow.agent("secret", "working");
    slow.store.set_mark(Mark::Hidden, &secret).unwrap();
    slow.stall.hold("terminal.read", Duration::from_secs(3));

    let call = calling_on(slow.dispatcher.clone(), caller, "my_turn", json!({"wait": 20}));
    tokio::time::sleep(Duration::from_secs(5)).await;
    if hidden_waits {
        slow.engine.set_status(&secret, Some(json!({"state": "blocked", "kind": "question"})));
    }
    let (result, took) = call.await.unwrap();
    (result.unwrap(), took)
}

/// What is promised is that a hidden session does not end a watch early and is in neither `woke`
/// nor `mark`. It is not promised that the call takes as long as without it: an inside caller's
/// answer lists the waiting sessions it may see, a hidden one too, and reading its screen takes
/// time (`docs/tracking/findings.md`).
#[tokio::test(start_paused = true)]
async fn my_turn_wait_runs_to_its_full_time_when_a_hidden_session_starts_to_wait_whoever_calls() {
    for caller in [viewer(), app(), cli(), stdio()] {
        let without = slow_watch_over_a_hidden_session(caller.clone(), false).await;
        let with = slow_watch_over_a_hidden_session(caller.clone(), true).await;
        for (result, took) in [&without, &with] {
            assert!(*took >= Duration::from_secs(20), "{}: ended after {took:?}", caller.name());
            assert_eq!(result["woke"], json!([]), "{}", caller.name());
            assert_eq!(result["mark"], "m", "{}", caller.name());
        }
        // The answers differ in what the caller is shown, never in `woke` and `mark`.
        let waiting = ids(&with.0["waiting"]).len();
        assert_eq!(waiting, usize::from(caller.is_inside()), "{}", caller.name());
    }
}

/// A session starts to wait five seconds in; its parent, a session of
/// `lead`, is hidden or not, or there is none.
async fn watch_over_a_child(caller: Caller, parent: Option<bool>) -> (Value, Duration, u64) {
    let bench = Bench::new();
    let lead = bench.agent("lead", Some("working"));
    if parent == Some(true) {
        bench.store.set_mark(Mark::Hidden, &lead).unwrap();
    }
    let record = match parent {
        Some(_) => json!({"name": "helper", "parent": lead}),
        None => json!({"name": "helper"}),
    };
    let mut record = record;
    record["foreground"] = json!({"name": "claude", "argv": ["claude"], "cwd": "/work", "pid": 9});
    let child = bench.engine.add_terminal(record);
    bench.engine.set_status(&child, Some(json!({"state": "working"})));
    let _following = clock_follows(&bench.clock);

    let call = watching(&bench, caller, json!({"wait": 20}));
    tokio::time::sleep(Duration::from_secs(5)).await;
    bench.engine.set_status(&child, Some(json!({"state": "blocked", "kind": "question"})));
    let (result, took) = call.await.unwrap();
    (result.unwrap(), took, bench.last_line().ms)
}

#[tokio::test(start_paused = true)]
async fn my_turn_wait_ends_for_a_session_with_a_hidden_parent_as_for_one_without_a_parent_whoever_calls() {
    // To an outside caller the parent of a hidden session is nobody, so the session answers to the
    // owner. The inside caller is told the same moment: nothing of the hidden parent shows in
    // when its call ends.
    for caller in [viewer(), app(), cli(), stdio()] {
        let none = watch_over_a_child(caller.clone(), None).await;
        let hidden = watch_over_a_child(caller.clone(), Some(true)).await;
        for (result, took, _) in [&none, &hidden] {
            assert!(*took < Duration::from_secs(10), "{}: {took:?}", caller.name());
            assert_eq!(ids(&result["woke"]).len(), 1, "{}", caller.name());
        }
        // The moment the watch ended (the reads of this engine take no time).
        assert_eq!(hidden.1, none.1, "{}", caller.name());
    }
    // A parent that is not hidden is seen by everybody: it answers, and the owner is not woken.
    for caller in [viewer(), cli()] {
        let (result, took, _) = watch_over_a_child(caller.clone(), Some(false)).await;
        assert!(took >= Duration::from_secs(20), "{}: {took:?}", caller.name());
        assert_eq!(result["woke"], json!([]), "{}", caller.name());
        assert_eq!(ids(&result["waiting"]).len(), 1, "but it is in the answer");
    }
}
