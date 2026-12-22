#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
//! The six read tools over the in-memory engine: inputs, defaults, ranges,
//! unknown keys and the shape of what comes back.

mod common;
mod watch_support;

use common::{Bench, HOST, acting_probe, app, at, cli, screen_token, stdio, viewer};
use serde_json::{Value, json};
use std::time::Duration;
use tenawa_core::{CallerKind, ErrorCode, ToolError};
use tenawa_engine::{EngineError, Refusal};
use tenawa_store::{AlertKind, HistoryEntry, Mark, NewAlert};
use watch_support::{Slow, clock_follows, watching};

fn code(result: &Result<Value, ToolError>) -> ErrorCode {
    result.as_ref().expect_err("the call should fail").code
}

fn ids(rows: &Value) -> Vec<&str> {
    rows.as_array().unwrap().iter().map(|row| row["id"].as_str().unwrap()).collect()
}

/// The keys of a JSON object, sorted.
fn keys(object: &Value) -> Vec<&str> {
    let mut keys: Vec<&str> = object.as_object().unwrap().keys().map(String::as_str).collect();
    keys.sort_unstable();
    keys
}

fn refused(kind: &str, message: &str) -> EngineError {
    EngineError::Refused(Refusal {
        code: -32000,
        kind: Some(kind.to_string()),
        message: message.to_string(),
        hint: None,
        raw: json!({}),
    })
}

/// Every key of a session row for an inside caller, in the order of the rule.
const ROW_KEYS: [&str; 18] = [
    "id",
    "host",
    "name",
    "title",
    "folder",
    "program",
    "agent",
    "state",
    "wait_kind",
    "msg",
    "turn",
    "unseen",
    "muted",
    "kept",
    "hidden",
    "origin",
    "parent",
    "since",
];

fn sorted(mut keys: Vec<&str>) -> Vec<&str> {
    keys.sort_unstable();
    keys
}

// ---------------------------------------------------------------- overview

#[tokio::test]
async fn overview_lists_the_agent_sessions_with_hosts_and_counts() {
    let bench = Bench::new();
    let working = bench.agent("api", Some("working"));
    let blocked = bench.agent("web", None);
    bench
        .engine
        .set_status(&blocked, Some(json!({"state": "blocked", "kind": "permission", "msg": "Allow?"})));
    let done = bench.agent("docs", Some("done"));
    bench.shell("box");
    let gone = bench.agent("old", Some("idle"));
    bench.engine.finish(&gone, 0);

    let result = bench.call(&cli(), "overview", json!({})).await.unwrap();
    assert_eq!(keys(&result), sorted(vec!["hosts", "sessions", "counts"]));
    assert_eq!(result["hosts"], json!([{"host": HOST, "connected": true}]));
    assert_eq!(ids(&result["sessions"]), [working.as_str(), blocked.as_str(), done.as_str()]);
    assert_eq!(
        result["counts"],
        json!({"working": 1, "blocked": 1, "error": 0, "done": 1, "idle": 0, "unknown": 0, "none": 0})
    );
    assert_eq!(
        result["sessions"][0],
        json!({
            "id": working, "host": HOST, "name": "api", "title": "api title", "folder": "/work/api",
            "program": "claude", "agent": "claude", "state": "working", "wait_kind": null, "msg": "",
            "turn": 0, "unseen": false, "muted": false, "kept": false, "hidden": false, "origin": "engine",
            "parent": null, "since": null
        })
    );
    assert_eq!(sorted(keys(&result["sessions"][1])), sorted(ROW_KEYS.to_vec()));
    assert_eq!(result["sessions"][1]["wait_kind"], "permission");
    assert_eq!(result["sessions"][1]["msg"], "Allow?");
    assert_eq!(
        (&result["sessions"][2]["state"], &result["sessions"][2]["unseen"]),
        (&json!("done"), &json!(true))
    );
}

#[tokio::test]
async fn overview_scope_is_agents_unless_all_is_asked_for() {
    let bench = Bench::new();
    let agent = bench.agent("api", Some("idle"));
    let quiet_agent = bench.agent("quiet", None);
    let shell = bench.shell("box");

    let agents = bench.call(&cli(), "overview", json!({"scope": "agents"})).await.unwrap();
    assert_eq!(ids(&agents["sessions"]), [agent.as_str(), quiet_agent.as_str()]);
    assert_eq!(agents, bench.call(&cli(), "overview", json!({})).await.unwrap(), "agents is the default");

    let all = bench.call(&cli(), "overview", json!({"scope": "all"})).await.unwrap();
    assert_eq!(ids(&all["sessions"]), [agent.as_str(), quiet_agent.as_str(), shell.as_str()]);
    assert_eq!(
        all["counts"],
        json!({"working": 0, "blocked": 0, "error": 0, "done": 0, "idle": 1, "unknown": 1, "none": 1})
    );
    assert_eq!(all["sessions"][2]["agent"], Value::Null);
    assert_eq!(all["sessions"][2]["program"], "zsh");
}

#[tokio::test]
async fn overview_filters_by_state_and_counts_what_it_returns() {
    let bench = Bench::new();
    bench.agent("a", Some("working"));
    let blocked = bench.agent("b", Some("blocked"));
    bench.agent("c", Some("error"));

    let result = bench.call(&cli(), "overview", json!({"state": "blocked"})).await.unwrap();
    assert_eq!(ids(&result["sessions"]), [blocked.as_str()]);
    assert_eq!(
        result["counts"],
        json!({"working": 0, "blocked": 1, "error": 0, "done": 0, "idle": 0, "unknown": 0, "none": 0})
    );
    for state in ["working", "blocked", "error", "done", "idle", "unknown", "none"] {
        assert!(bench.call(&cli(), "overview", json!({"state": state})).await.is_ok(), "{state}");
    }
    for state in ["exited", "BLOCKED", ""] {
        let result = bench.call(&cli(), "overview", json!({"state": state})).await;
        assert_eq!(code(&result), ErrorCode::InvalidInput, "{state:?}");
    }
}

#[tokio::test]
async fn overview_query_matches_name_folder_title_and_program_without_case() {
    let bench = Bench::new();
    let api = bench.agent("Api-Server", Some("idle"));
    let web = bench.agent("web", Some("idle"));
    let shell = bench.shell("box");
    let found =
        |result: Value| -> Vec<String> { ids(&result["sessions"]).iter().map(|id| id.to_string()).collect() };
    let caller = cli();
    let ask = |query: &str| bench.call(&caller, "overview", json!({"query": query, "scope": "all"}));

    assert_eq!(found(ask("api-s").await.unwrap()), [api.as_str()], "name, any case");
    assert_eq!(found(ask("WORK/WEB").await.unwrap()), [web.as_str()], "folder");
    assert_eq!(found(ask("web TITLE").await.unwrap()), [web.as_str()], "title");
    assert_eq!(found(ask("ZSH").await.unwrap()), [shell.as_str()], "program");
    assert_eq!(found(ask("claude").await.unwrap()), [api.clone(), web.clone()], "program of both agents");
    assert_eq!(found(ask("nothing-like-this").await.unwrap()), Vec::<String>::new());
    // The agent's name is not searched: only name, folder, title and program.
    assert_eq!(found(ask("box").await.unwrap()), [shell]);
}

#[tokio::test]
async fn overview_query_finds_korean_names_in_either_normalization_form() {
    let bench = Bench::new();
    let composed = "\u{d55c}\u{ae00}"; // 한글, composed (NFC)
    let decomposed = "\u{1112}\u{1161}\u{11ab}\u{1100}\u{1173}\u{11af}"; // the same, decomposed (NFD)
    let nfd_named = bench.agent(decomposed, Some("idle"));
    let nfc_named = bench.agent(composed, Some("idle"));
    for query in [composed, decomposed] {
        let result = bench.call(&cli(), "overview", json!({"query": query})).await.unwrap();
        assert_eq!(ids(&result["sessions"]), [nfd_named.as_str(), nfc_named.as_str()], "{query:?}");
    }
}

#[tokio::test]
async fn overview_refuses_unknown_keys_bad_words_and_unknown_hosts() {
    let bench = Bench::new();
    bench.agent("api", Some("idle"));
    assert_eq!(code(&bench.call(&cli(), "overview", json!({"limit": 5})).await), ErrorCode::InvalidInput);
    assert_eq!(
        code(&bench.call(&cli(), "overview", json!({"scope": "mine"})).await),
        ErrorCode::InvalidInput
    );
    assert_eq!(code(&bench.call(&cli(), "overview", json!({"query": ""})).await), ErrorCode::InvalidInput);
    assert_eq!(code(&bench.call(&cli(), "overview", json!({"query": 7})).await), ErrorCode::InvalidInput);

    let unknown = bench.call(&cli(), "overview", json!({"host": "nowhere"})).await.unwrap_err();
    assert_eq!(unknown.code, ErrorCode::HostUnknown);
    assert!(unknown.message.contains("nowhere"));
    assert_eq!(bench.last_line().host, None, "a name no computer has is not a target");

    let here = bench.call(&cli(), "overview", json!({"host": HOST})).await.unwrap();
    assert_eq!(here["sessions"].as_array().unwrap().len(), 1);
    assert_eq!(bench.last_line().host.as_deref(), Some(HOST));
}

#[tokio::test]
async fn overview_shows_marks_labels_and_parents() {
    let bench = Bench::new();
    let parent = bench.agent("lead", Some("working"));
    let child = bench.engine.add_terminal(json!({
        "name": "helper", "parent": parent, "labels": {"tenawa.origin": "opened", "tenawa.kept": "true"},
        "foreground": {"name": "codex", "argv": ["codex"], "cwd": "/now/here", "pid": 9}, "cwd": "/started/here"
    }));
    bench.store.set_mark(Mark::Muted, &child).unwrap();

    let result = bench.call(&cli(), "overview", json!({})).await.unwrap();
    let row = &result["sessions"][1];
    assert_eq!(row["id"], json!(child));
    assert_eq!((&row["muted"], &row["kept"], &row["origin"]), (&json!(true), &json!(true), &json!("opened")));
    assert_eq!(row["parent"], json!(parent));
    assert_eq!((&row["agent"], &row["program"]), (&json!("codex"), &json!("codex")));
    assert_eq!(row["folder"], "/now/here", "the program's folder now, not the one it started in");
    assert_eq!(row["state"], "unknown", "an agent that reports nothing");
    assert_eq!(result["sessions"][0]["muted"], false);
}

#[tokio::test]
async fn since_is_the_time_the_service_saw_the_state_change() {
    let bench = Bench::new();
    let address = bench.agent("api", Some("working"));
    let since = |result: Value| result["sessions"][0]["since"].clone();

    assert_eq!(
        since(bench.call(&cli(), "overview", json!({})).await.unwrap()),
        Value::Null,
        "first seen like this"
    );
    bench.clock.advance(Duration::from_secs(90));
    assert_eq!(
        since(bench.call(&cli(), "overview", json!({})).await.unwrap()),
        Value::Null,
        "still the same state"
    );

    bench.engine.set_status(&address, Some(json!({"state": "blocked"})));
    bench.clock.advance(Duration::from_secs(30));
    assert_eq!(since(bench.call(&cli(), "overview", json!({})).await.unwrap()), "2026-03-01T10:02:00Z");
    bench.clock.advance(Duration::from_secs(600));
    // Whoever asks, and through whichever tool: the time stays.
    let later = bench.call(&viewer(), "look", json!({"id": address})).await.unwrap();
    assert_eq!(later["since"], "2026-03-01T10:02:00Z");
}

#[tokio::test]
async fn overview_with_the_engine_down_is_engine_down() {
    let bench = Bench::new();
    bench.engine.set_down(true);
    for tool in ["overview", "my_turn"] {
        assert_eq!(code(&bench.call(&cli(), tool, json!({})).await), ErrorCode::EngineDown, "{tool}");
    }
    assert_eq!(code(&bench.call(&cli(), "look", json!({"id": "t1"})).await), ErrorCode::EngineDown);
    assert_eq!(code(&bench.call(&cli(), "engine_functions", json!({})).await), ErrorCode::EngineDown);
}

// ----------------------------------------------------------------- my_turn

#[tokio::test]
async fn my_turn_lists_who_waits_longest_first_with_screens_and_who_finished() {
    let bench = Bench::new();
    let erring = bench.agent("erring", Some("working"));
    let asking = bench.agent("asking", Some("working"));
    let waiting_all_along = bench.agent("patient", None);
    bench.engine.set_status(&waiting_all_along, Some(json!({"state": "blocked", "kind": "question"})));
    let finished = bench.agent("finished", Some("done"));
    bench.agent("busy", Some("working"));
    bench.agent("resting", Some("idle"));
    bench.shell("box");
    bench.engine.set_screen(&asking, "May I?\n(y/n)  \n\n");

    // The service sees them first, then sees two of them start to wait.
    bench.call(&cli(), "overview", json!({})).await.unwrap();
    bench.engine.set_status(&asking, Some(json!({"state": "blocked", "kind": "permission"})));
    bench.clock.advance(Duration::from_secs(10));
    bench.call(&cli(), "overview", json!({})).await.unwrap();
    bench.engine.set_status(&erring, Some(json!({"state": "error", "msg": "boom"})));
    bench.clock.advance(Duration::from_secs(10));

    let result = bench.call(&cli(), "my_turn", json!({})).await.unwrap();
    assert_eq!(
        keys(&result),
        sorted(vec!["hosts", "waiting", "finished", "mark"]),
        "no `woke` without a `wait`"
    );
    assert_eq!(result["hosts"], json!([{"host": HOST, "connected": true}]));
    assert_eq!(
        ids(&result["waiting"]),
        [waiting_all_along.as_str(), asking.as_str(), erring.as_str()],
        "nobody saw the first one start to wait; then the oldest"
    );
    let since: Vec<&Value> = result["waiting"].as_array().unwrap().iter().map(|row| &row["since"]).collect();
    assert_eq!(since, [&Value::Null, &json!("2026-03-01T10:00:10Z"), &json!("2026-03-01T10:00:20Z")]);

    let asking_row = &result["waiting"][1];
    let mut expected = ROW_KEYS.to_vec();
    expected.extend(["screen", "screen_token"]);
    assert_eq!(sorted(keys(asking_row)), sorted(expected));
    assert_eq!(asking_row["screen"], "May I?\n(y/n)");
    assert_eq!(asking_row["screen_token"], json!(screen_token("May I?\n(y/n)")));
    assert_eq!((&asking_row["state"], &asking_row["wait_kind"]), (&json!("blocked"), &json!("permission")));
    assert_eq!(result["waiting"][2]["state"], "error");

    assert_eq!(ids(&result["finished"]), [finished.as_str()]);
    assert_eq!(
        sorted(keys(&result["finished"][0])),
        sorted(ROW_KEYS.to_vec()),
        "a finished one has no screen"
    );
}

#[tokio::test]
async fn my_turn_shows_the_bottom_forty_lines_and_the_token_of_the_whole_screen() {
    let bench = Bench::new();
    let address = bench.agent("asking", Some("blocked"));
    let screen: Vec<String> = (1..=50).map(|line| format!("line {line}")).collect();
    bench.engine.set_screen(&address, &screen.join("\n"));

    let result = bench.call(&cli(), "my_turn", json!({})).await.unwrap();
    let row = &result["waiting"][0];
    assert_eq!(row["screen"], json!(screen[10..].join("\n")));
    assert_eq!(row["screen"].as_str().unwrap().lines().count(), 40);
    assert_eq!(row["screen_token"], json!(screen_token(&screen.join("\n"))));
}

#[tokio::test]
async fn my_turn_takes_no_input() {
    let bench = Bench::new();
    assert_eq!(code(&bench.call(&cli(), "my_turn", json!({"host": HOST})).await), ErrorCode::InvalidInput);
    assert_eq!(code(&bench.call(&cli(), "my_turn", json!({"scope": "all"})).await), ErrorCode::InvalidInput);
    let empty = bench.call(&cli(), "my_turn", json!({})).await.unwrap();
    assert_eq!(
        empty,
        json!({"hosts": [{"host": HOST, "connected": true}], "waiting": [], "finished": [], "mark": "m"})
    );
}

#[tokio::test]
async fn my_turn_keeps_a_row_whose_screen_cannot_be_read() {
    let bench = Bench::new();
    let first = bench.agent("first", Some("blocked"));
    let second = bench.agent("second", Some("error"));
    bench.engine.set_screen(&second, "still here");
    bench.engine.fail_next("terminal.read", refused("unavailable", "the screen is not there right now"));

    let result = bench.call(&cli(), "my_turn", json!({})).await.unwrap();
    assert_eq!(ids(&result["waiting"]), [first.as_str(), second.as_str()]);
    assert_eq!(
        (&result["waiting"][0]["screen"], &result["waiting"][0]["screen_token"]),
        (&Value::Null, &Value::Null)
    );
    assert_eq!(result["waiting"][1]["screen"], "still here");
}

/// A terminal the engine's `attach` was started in (launch vector
/// `[hc, attach, <address>]`, not wrapped in a shell), which also runs it now.
/// It reports a waiting state, as the program in a terminal may.
fn viewer_terminal(bench: &Bench, name: &str, shown: &str) -> String {
    let address = bench.engine.add_terminal(json!({
        "name": name, "cwd": "/home/me", "argv": ["hc", "attach", shown],
        "foreground": {"name": "herdr-core", "argv": ["herdr-core", "attach", shown], "cwd": "/home/me", "pid": 9}
    }));
    bench.engine.set_status(&address, Some(json!({"state": "blocked", "kind": "question"})));
    address
}

#[tokio::test]
async fn b7_a_terminal_started_to_show_another_one_is_no_session_to_any_tool() {
    let bench = Bench::new();
    let shown = bench.agent("shown", Some("working"));
    let visible = bench.agent("visible", Some("blocked"));
    let attach_view = viewer_terminal(&bench, "viewer", &shown);

    for caller in [cli(), viewer()] {
        let overview = bench.call(&caller, "overview", json!({"scope": "all"})).await.unwrap();
        assert_eq!(ids(&overview["sessions"]), [shown.as_str(), visible.as_str()]);
        assert_eq!(
            overview["counts"],
            json!({"working": 1, "blocked": 1, "error": 0, "done": 0, "idle": 0, "unknown": 0, "none": 0}),
            "the viewer's own waiting state is not counted"
        );
        let turn = bench.call(&caller, "my_turn", json!({})).await.unwrap();
        assert_eq!(ids(&turn["waiting"]), [visible.as_str()]);
        for id in [attach_view.as_str(), "viewer"] {
            assert_eq!(
                code(&bench.call(&caller, "look", json!({"id": id})).await),
                ErrorCode::NotFound,
                "{id}"
            );
        }
    }
}

/// What is judged is the vector a terminal was started with, and the vector of
/// the program in front is not carried in its place: a shell somebody typed
/// `hc attach` into stays in the list and can be looked at. (Without the real engine:
/// the fake reports the two vectors apart.)
#[tokio::test]
async fn a_shell_that_only_runs_the_attach_now_stays_in_the_list_and_can_be_looked_at() {
    let bench = Bench::new();
    let shown = bench.agent("shown", Some("working"));
    let typed = bench.engine.add_terminal(json!({
        "name": "typed", "cwd": "/home/me", "argv": ["/bin/zsh"],
        "foreground": {"name": "herdr-core", "argv": ["herdr-core", "attach", shown], "cwd": "/home/me", "pid": 9}
    }));

    for caller in [cli(), viewer()] {
        let overview = bench.call(&caller, "overview", json!({"scope": "all"})).await.unwrap();
        assert_eq!(ids(&overview["sessions"]), [shown.as_str(), typed.as_str()], "{}", caller.name());
        let looked = bench.call(&caller, "look", json!({"id": "typed"})).await;
        assert!(looked.is_ok(), "{}: {looked:?}", caller.name());
    }
}

// ------------------------------------------------- my_turn keeping watch

/// A session that has stopped at a question, in the engine.
fn asking(bench: &Bench, name: &str) -> String {
    let address = bench.agent(name, Some("working"));
    bench.engine.set_status(&address, Some(json!({"state": "blocked", "kind": "question"})));
    address
}

fn woke(result: &Value) -> Vec<&str> {
    ids(&result["woke"])
}

#[tokio::test(start_paused = true)]
async fn my_turn_wait_answers_at_once_when_a_session_that_waits_is_new() {
    let bench = Bench::new();
    let address = asking(&bench, "asking");
    bench.engine.set_screen(&address, "Title by speed or by price?\n1) speed\n2) price");
    bench.agent("busy", Some("working"));

    let (result, took) = watching(&bench, cli(), json!({"wait": 30})).await.unwrap();
    let result = result.unwrap();
    assert!(took < Duration::from_secs(1), "{took:?}: nothing was waited for");
    assert_eq!(woke(&result), [address.as_str()]);
    assert_eq!(result["woke"][0]["state"], "blocked");
    // The answer is the one of an ordinary call, with the question on the screen.
    assert_eq!(ids(&result["waiting"]), [address.as_str()]);
    assert_eq!(result["waiting"][0]["screen"], "Title by speed or by price?\n1) speed\n2) price");
    let plain = bench.call(&cli(), "my_turn", json!({})).await.unwrap();
    assert_eq!(result["mark"], plain["mark"]);
    assert_ne!(result["mark"], "m", "it names the session that waits");
    assert_eq!(result["hosts"], plain["hosts"]);
    assert_eq!(result["finished"], plain["finished"]);
}

#[tokio::test(start_paused = true)]
async fn my_turn_wait_answers_when_a_session_starts_to_wait_while_the_call_is_open() {
    let bench = Bench::new();
    let address = bench.agent("api", Some("working"));
    let call = watching(&bench, cli(), json!({"wait": 50}));

    tokio::time::sleep(Duration::from_secs(7)).await;
    assert!(!call.is_finished(), "nothing waits yet");
    bench.engine.set_status(&address, Some(json!({"state": "blocked", "kind": "permission"})));
    let (result, took) = call.await.unwrap();
    let result = result.unwrap();
    assert!(
        took >= Duration::from_secs(7) && took <= Duration::from_secs(10),
        "{took:?}: it ended soon after the session began to wait, far before the 50 s"
    );
    assert_eq!(woke(&result), [address.as_str()]);
    assert_eq!(ids(&result["waiting"]), [address.as_str()]);
}

#[tokio::test(start_paused = true)]
async fn my_turn_wait_is_over_when_the_time_is_over_with_the_ordinary_answer_and_no_woke() {
    let bench = Bench::new();
    let working = bench.agent("api", Some("working"));
    let done = bench.agent("docs", Some("done"));

    let (result, took) = watching(&bench, cli(), json!({"wait": 5})).await.unwrap();
    let result = result.expect("the time running out is no failure");
    assert!(took >= Duration::from_secs(5) && took < Duration::from_secs(6), "{took:?}");
    assert_eq!(result["woke"], json!([]), "nothing new: it is there, and empty");
    assert_eq!(result["waiting"], json!([]));
    assert_eq!(ids(&result["finished"]), [done.as_str()], "what an ordinary call says");
    assert_eq!(result["mark"], "m");
    assert_eq!(bench.last_line().error, None, "not a `timeout`");
    let _ = working;
}

#[tokio::test(start_paused = true)]
async fn my_turn_wait_does_not_end_for_a_session_named_in_after_and_ends_when_it_stops_at_another_question() {
    let bench = Bench::new();
    let address = asking(&bench, "asking");
    let first = watching(&bench, cli(), json!({"wait": 30})).await.unwrap().0.unwrap();
    assert_eq!(woke(&first), [address.as_str()]);
    let mark = first["mark"].as_str().unwrap().to_string();

    // It still waits, and it was told: the watch runs out its time.
    let (again, took) = watching(&bench, cli(), json!({"wait": 6, "after": mark})).await.unwrap();
    let again = again.unwrap();
    assert!(took >= Duration::from_secs(6), "{took:?}");
    assert_eq!(again["woke"], json!([]));
    assert_eq!(ids(&again["waiting"]), [address.as_str()], "still in the answer");
    assert_eq!(again["mark"], json!(mark), "the same sessions wait");

    // The owner answers, and the session stops at the next question: it is new.
    bench.clock.advance(Duration::from_secs(60));
    bench.engine.set_status(&address, Some(json!({"state": "working"})));
    bench.call(&cli(), "overview", json!({})).await.unwrap();
    bench.clock.advance(Duration::from_secs(60));
    bench.engine.set_status(&address, Some(json!({"state": "blocked", "kind": "question"})));
    let (next, _) = watching(&bench, cli(), json!({"wait": 30, "after": mark})).await.unwrap();
    let next = next.unwrap();
    assert_eq!(woke(&next), [address.as_str()]);
    assert_ne!(next["mark"], json!(mark), "it waits since another moment");
}

#[tokio::test(start_paused = true)]
async fn my_turn_wait_wakes_once_for_a_session_that_was_first_seen_already_waiting() {
    let bench = Bench::new();
    let address = bench.agent("patient", Some("blocked"));
    let first = watching(&bench, cli(), json!({"wait": 30})).await.unwrap().0.unwrap();
    assert_eq!(woke(&first), [address.as_str()]);
    assert_eq!(first["woke"][0]["since"], Value::Null, "nobody saw it start to wait");

    let mark = first["mark"].as_str().unwrap();
    let (second, took) = watching(&bench, cli(), json!({"wait": 6, "after": mark})).await.unwrap();
    let second = second.unwrap();
    assert!(took >= Duration::from_secs(6), "{took:?}: not woken a second time");
    assert_eq!(second["woke"], json!([]));
}

#[tokio::test(start_paused = true)]
async fn my_turn_wait_tells_a_session_that_starts_to_wait_in_the_last_interval_before_the_time_is_over() {
    // The reading of a watch is every 2 s: with 5 s there are readings at 0, 2 and 4 s, and a
    // session that starts to wait at 4.5 s is seen only by the reading made when the time is over.
    // It is then in `woke` as it is in `mark`: nothing is named by a mark that was not told once.
    for caller in [viewer(), cli()] {
        let bench = Bench::new();
        let address = bench.agent("api", Some("working"));
        let call = watching(&bench, caller.clone(), json!({"wait": 5}));
        tokio::time::sleep(Duration::from_millis(4500)).await;
        bench.engine.set_status(&address, Some(json!({"state": "blocked", "kind": "question"})));
        let (result, took) = call.await.unwrap();
        let result = result.unwrap();
        assert!(took >= Duration::from_secs(5), "{}: {took:?}", caller.name());
        assert_eq!(
            woke(&result),
            [address.as_str()],
            "{}: it ended the wait, at the very end",
            caller.name()
        );
        assert_ne!(result["mark"], "m", "{}: and the mark names it", caller.name());
        assert_eq!(ids(&result["waiting"]), [address.as_str()]);

        // The mark it gave is what the next watch is given: that session is told, not told again.
        let mark = result["mark"].as_str().unwrap();
        let (next, took) = watching(&bench, caller.clone(), json!({"wait": 6, "after": mark})).await.unwrap();
        let next = next.unwrap();
        assert!(took >= Duration::from_secs(6), "{}: {took:?}", caller.name());
        assert_eq!(next["woke"], json!([]), "{}", caller.name());
    }
}

#[tokio::test(start_paused = true)]
async fn my_turn_wait_names_in_woke_every_waiting_session_that_the_mark_names_and_after_does_not() {
    let bench = Bench::new();
    let first = asking(&bench, "first");
    let plain = bench.call(&cli(), "my_turn", json!({})).await.unwrap();
    let mark = plain["mark"].as_str().unwrap().to_string();
    let second = asking(&bench, "second");
    for after in [None, Some(mark)] {
        for caller in [viewer(), cli()] {
            let input = match &after {
                Some(mark) => json!({"wait": 3, "after": mark}),
                None => json!({"wait": 3}),
            };
            let result = watching(&bench, caller, input).await.unwrap().0.unwrap();
            let named = result["mark"].as_str().unwrap().matches('.').count();
            let told = woke(&result).len();
            let known = usize::from(after.is_some());
            assert_eq!(named - known, told, "{after:?}: {result}");
        }
    }
    let _ = (first, second);
}

#[tokio::test(start_paused = true)]
async fn my_turn_wait_is_not_ended_at_once_by_the_waiting_sessions_beyond_the_bound_of_a_mark() {
    // More sessions wait than a mark names (200). Those beyond the bound are in `waiting` but end
    // no watch: else every watch would answer at once, again and again.
    let bench = Bench::new();
    for number in 0..205 {
        asking(&bench, &format!("s{number}"));
    }
    for caller in [viewer(), cli()] {
        let first = watching(&bench, caller.clone(), json!({"wait": 5})).await.unwrap().0.unwrap();
        assert_eq!(first["waiting"].as_array().unwrap().len(), 205, "{}", caller.name());
        assert_eq!(woke(&first).len(), 200, "{}: the ones the mark names", caller.name());
        let mark = first["mark"].as_str().unwrap().to_string();

        let (again, took) =
            watching(&bench, caller.clone(), json!({"wait": 6, "after": mark})).await.unwrap();
        let again = again.unwrap();
        assert!(took >= Duration::from_secs(6), "{}: {took:?}: runs its time", caller.name());
        assert_eq!(again["woke"], json!([]), "{}", caller.name());
        assert_eq!(again["mark"], json!(mark), "{}: the same ones are named", caller.name());
        assert_eq!(again["waiting"].as_array().unwrap().len(), 205);
    }
    // A new session among the first 200 by name still wakes a watch that has the mark.
    let mark = bench.call(&cli(), "my_turn", json!({})).await.unwrap()["mark"].as_str().unwrap().to_string();
    let mut woken = 0;
    for number in 0..6 {
        let late = asking(&bench, &format!("late{number}"));
        let result = watching(&bench, cli(), json!({"wait": 3, "after": mark})).await.unwrap().0.unwrap();
        if woke(&result) == [late.as_str()] {
            woken += 1;
        }
        bench.engine.finish(&late, 0);
    }
    assert!(woken >= 4, "{woken} of 6 woke the watch");
}

#[tokio::test(start_paused = true)]
async fn my_turn_wait_is_not_ended_by_a_session_that_another_session_started() {
    let bench = Bench::new();
    let parent = bench.agent("lead", Some("working"));
    let child = bench.engine.add_terminal(json!({
        "name": "helper", "parent": parent,
        "foreground": {"name": "claude", "argv": ["claude"], "cwd": "/work", "pid": 9}
    }));
    bench.engine.set_status(&child, Some(json!({"state": "blocked", "kind": "question"})));

    let (result, took) = watching(&bench, cli(), json!({"wait": 6})).await.unwrap();
    let result = result.unwrap();
    assert!(took >= Duration::from_secs(6), "{took:?}: its parent answers it, not the owner");
    assert_eq!(result["woke"], json!([]));
    assert_eq!(ids(&result["waiting"]), [child.as_str()], "but the answer lists it");
    assert_eq!(result["mark"], "m");
}

#[tokio::test(start_paused = true)]
async fn my_turn_wait_ends_for_an_error_as_it_does_for_a_question() {
    let bench = Bench::new();
    let address = bench.agent("api", Some("working"));
    let call = watching(&bench, cli(), json!({"wait": 30}));
    tokio::time::sleep(Duration::from_secs(3)).await;
    bench.engine.set_status(&address, Some(json!({"state": "error", "msg": "boom"})));
    let (result, _) = call.await.unwrap();
    assert_eq!(woke(&result.unwrap()), [address.as_str()]);
}

#[tokio::test(start_paused = true)]
async fn my_turn_wait_is_not_ended_by_a_session_that_finishes() {
    let bench = Bench::new();
    let address = bench.agent("api", Some("working"));
    let call = watching(&bench, cli(), json!({"wait": 10}));
    tokio::time::sleep(Duration::from_secs(3)).await;
    bench.engine.set_status(&address, Some(json!({"state": "done"})));
    let (result, took) = call.await.unwrap();
    let result = result.unwrap();
    assert!(took >= Duration::from_secs(10), "{took:?}: an end is no question");
    assert_eq!(result["woke"], json!([]));
    assert_eq!(ids(&result["finished"]), [address.as_str()]);
}

#[tokio::test(start_paused = true)]
async fn my_turn_wait_asks_for_the_sessions_no_oftener_than_every_two_seconds() {
    let bench = Bench::new();
    bench.agent("api", Some("working"));
    watching(&bench, viewer(), json!({"wait": 10})).await.unwrap().0.unwrap();
    let reads = bench.engine.calls_of("terminal.list").len();
    // At 0, 2, 4, 6 and 8 s while it watches, and once more when the time is over.
    assert!((5..=7).contains(&reads), "{reads} readings in 10 s");

    // An inside caller is answered for its own eyes and the rule is given those of an outside
    // caller: two readings each time.
    let before = reads;
    watching(&bench, cli(), json!({"wait": 10})).await.unwrap().0.unwrap();
    let inside = bench.engine.calls_of("terminal.list").len() - before;
    assert!((10..=14).contains(&inside), "{inside} readings in 10 s");
}

#[tokio::test(start_paused = true)]
async fn my_turn_wait_takes_only_a_whole_number_of_seconds_from_1_to_50_and_a_mark_it_wrote() {
    let bench = Bench::new();
    for wait in [json!(0), json!(-1), json!(51), json!(1000), json!(2.5), json!("10"), json!(true)] {
        let error = bench.call(&cli(), "my_turn", json!({"wait": wait})).await.unwrap_err();
        assert_eq!(error.code, ErrorCode::InvalidInput, "{wait}");
        assert!(error.message.contains("wait"), "{}", error.message);
    }
    for after in
        [json!(""), json!("m."), json!("nonsense"), json!("m.xyz"), json!(7), json!("m.0123456789abcdef.")]
    {
        for wait in [None, Some(5)] {
            let input = match wait {
                Some(wait) => json!({"wait": wait, "after": after}),
                None => json!({"after": after}),
            };
            let error = bench.call(&cli(), "my_turn", input).await.unwrap_err();
            assert_eq!(error.code, ErrorCode::InvalidInput, "{after} {wait:?}");
            assert!(error.message.contains("after"), "{}", error.message);
        }
    }
    let too_long = format!("m{}", ".0123456789abcdef".repeat(201));
    let error = bench.call(&cli(), "my_turn", json!({"after": too_long})).await.unwrap_err();
    assert_eq!(error.code, ErrorCode::InvalidInput);
    assert!(bench.engine.calls_of("terminal.list").is_empty(), "nothing was read for input that is no good");
    // The edges are fine.
    for wait in [1, 50] {
        bench.call(&cli(), "my_turn", json!({"wait": wait})).await.unwrap();
    }
    bench.call(&cli(), "my_turn", json!({"after": "m"})).await.unwrap();
    let alone = bench.call(&cli(), "my_turn", json!({"after": "m.0123456789abcdef"})).await.unwrap();
    assert!(alone.get("woke").is_none(), "`woke` comes with `wait` only");
}

#[tokio::test(start_paused = true)]
async fn my_turn_wait_fails_at_once_when_no_computer_answers_as_a_call_does() {
    let bench = Bench::new();
    bench.engine.set_down(true);
    let (result, took) = watching(&bench, cli(), json!({"wait": 30})).await.unwrap();
    assert_eq!(code(&result), ErrorCode::EngineDown);
    assert!(took < Duration::from_secs(1), "{took:?}: not after the time");
}

#[tokio::test(start_paused = true)]
async fn my_turn_wait_goes_on_while_the_engine_is_gone_and_ends_with_the_ordinary_answer() {
    let bench = Bench::new();
    let address = bench.agent("api", Some("working"));
    // Back before the time is over: the ordinary answer.
    let call = watching(&bench, cli(), json!({"wait": 10}));
    tokio::time::sleep(Duration::from_secs(3)).await;
    bench.engine.set_down(true);
    tokio::time::sleep(Duration::from_secs(3)).await;
    bench.engine.set_down(false);
    let (result, took) = call.await.unwrap();
    let result = result.expect("a reading that fails on the way is no failure");
    assert!(took >= Duration::from_secs(10), "{took:?}");
    assert_eq!(result["woke"], json!([]));

    // Gone to the end: what an ordinary call answers then.
    let call = watching(&bench, cli(), json!({"wait": 10}));
    tokio::time::sleep(Duration::from_secs(3)).await;
    bench.engine.set_down(true);
    bench.engine.set_status(&address, Some(json!({"state": "blocked"})));
    let (result, took) = call.await.unwrap();
    assert_eq!(code(&result), ErrorCode::EngineDown, "no computer answers: that is the error");
    assert!(took >= Duration::from_secs(10), "{took:?}: only after the time");
}

#[tokio::test(start_paused = true)]
async fn my_turn_wait_leaves_a_call_without_wait_the_limit_of_every_read_tool() {
    let slow = Slow::new();
    slow.agent("api", "working");
    slow.stall.hold("terminal.list", Duration::from_secs(40));
    let started = tokio::time::Instant::now();
    let error = slow.call(&cli(), "my_turn", json!({})).await.unwrap_err();
    assert_eq!(error.code, ErrorCode::Timeout);
    assert!(error.message.contains("within 30 s"), "{}", error.message);
    assert_eq!(started.elapsed(), Duration::from_secs(30), "not the limit of a call that keeps watch");
}

#[tokio::test(start_paused = true)]
async fn my_turn_wait_makes_the_answer_after_the_wait_within_the_time_the_tool_keeps() {
    let slow = Slow::new();
    slow.agent("api", "working");
    let started = tokio::time::Instant::now();
    let call = calling_slow(&slow, json!({"wait": 5}));
    tokio::time::sleep(Duration::from_secs(1)).await;
    // From now on the engine takes 40 s to say what the sessions are.
    slow.stall.hold("terminal.list", Duration::from_secs(40));
    let result = call.await.unwrap();
    assert_eq!(code(&result), ErrorCode::Timeout);
    let message = &result.as_ref().unwrap_err().message;
    assert!(message.contains("within 30 s"), "{message}: the call ended 5 s + 25 s in");
    assert_eq!(started.elapsed(), Duration::from_secs(5 + 25), "the answer was given 25 s, not 75 s");
}

#[tokio::test(start_paused = true)]
async fn my_turn_wait_gives_up_the_screens_a_slow_computer_does_not_give_and_not_the_news() {
    let slow = Slow::new();
    let address = slow.agent("asking", "blocked");
    slow.stall.hold("terminal.read", Duration::from_secs(40));
    let started = tokio::time::Instant::now();
    let result = calling_slow(&slow, json!({"wait": 5})).await.unwrap().unwrap();
    assert_eq!(woke(&result), [address.as_str()], "the news that ended the wait is not lost");
    assert_eq!(result["waiting"][0]["screen"], Value::Null);
    assert_eq!(result["waiting"][0]["screen_token"], Value::Null);
    assert_eq!(started.elapsed(), Duration::from_secs(10), "the screens were given 10 s");
    // A call without `wait` is as it was: a screen that is slow is the call's `timeout`.
    let error = slow.call(&cli(), "my_turn", json!({})).await.unwrap_err();
    assert_eq!(error.code, ErrorCode::Timeout);
}

#[tokio::test]
async fn my_turn_wait_is_told_in_the_description_and_the_input_schema() {
    let bench = Bench::new();
    let list = bench.dispatcher.tool_list(&viewer());
    let tool = list.iter().find(|tool| tool.name == "my_turn").unwrap();
    for word in ["`wait`", "`after`", "`mark`", "`woke`"] {
        assert!(tool.about.contains(word), "{word}: {}", tool.about);
    }
    let properties = &tool.input_schema["properties"];
    assert_eq!((&properties["wait"]["minimum"], &properties["wait"]["maximum"]), (&json!(1), &json!(50)));
    assert_eq!(properties["wait"]["type"], "integer");
    assert_eq!(properties["after"]["type"], "string");
    assert_eq!(properties["after"]["maxLength"], json!(tenawa_session::MARK_MAX_CHARS));
    assert!(tool.input_schema.get("required").is_none(), "both inputs may be left out");
    // The level and the hints are those of a read tool still.
    assert_eq!(tool.level, tenawa_core::Level::View);
    assert!(tool.hints.read_only);
}

fn calling_slow(slow: &Slow, input: Value) -> tokio::task::JoinHandle<Result<Value, ToolError>> {
    let dispatcher = slow.dispatcher.clone();
    tokio::spawn(async move { dispatcher.call(&cli(), "my_turn", input).await })
}

// ---- how many watches an outside caller may hold open

fn connection(name: &str) -> tenawa_tools::Caller {
    tenawa_tools::Caller::connection(name, tenawa_core::Level::View)
}

#[tokio::test(start_paused = true)]
async fn my_turn_wait_lets_a_connection_hold_two_and_tells_the_third_to_slow_down() {
    let bench = Bench::new();
    bench.agent("api", Some("working"));
    let _following = clock_follows(&bench.clock);
    let first = watching(&bench, viewer(), json!({"wait": 40}));
    let second = watching(&bench, viewer(), json!({"wait": 20}));
    tokio::time::sleep(Duration::from_secs(5)).await;

    let started = tokio::time::Instant::now();
    let refused = bench.call(&viewer(), "my_turn", json!({"wait": 10})).await.unwrap_err();
    assert_eq!(refused.code, ErrorCode::SlowDown);
    assert_eq!(started.elapsed(), Duration::ZERO, "it is not made to wait");
    let retry = refused.extra["retry_after_s"].as_u64().unwrap();
    assert!((14..=15).contains(&retry), "when the one that ends first is over (20 s, 5 s gone): {refused:?}");
    // No watch, no place: reading is not refused.
    bench.call(&viewer(), "my_turn", json!({})).await.unwrap();
    // Another connection has its own two.
    let other = watching(&bench, app(), json!({"wait": 10}));
    // A place is free again when the shorter one is over.
    let (second, _) = second.await.unwrap();
    second.unwrap();
    let third = bench.call(&viewer(), "my_turn", json!({"wait": 1})).await;
    assert!(third.is_ok(), "{third:?}");
    first.await.unwrap().0.unwrap();
    other.await.unwrap().0.unwrap();
}

#[tokio::test(start_paused = true)]
async fn my_turn_wait_counts_the_watches_of_a_connection_by_its_id_and_not_by_the_name_it_shows() {
    let bench = Bench::new();
    bench.agent("api", Some("working"));
    let named = |id: &str| connection("same name").with_connection_id(id);
    let (one, other) = (named("c_1"), named("c_2"));
    // Two connections that show the same name hold two watches each.
    let held: Vec<_> = [&one, &one, &other, &other]
        .into_iter()
        .map(|caller| watching(&bench, caller.clone(), json!({"wait": 40})))
        .collect();
    tokio::time::sleep(Duration::from_secs(1)).await;
    assert!(held.iter().all(|call| !call.is_finished()), "four open, none refused");
    // The third of one is refused, and so is the third of the other: each has its own two.
    for caller in [&one, &other] {
        let refused = bench.call(caller, "my_turn", json!({"wait": 5})).await.unwrap_err();
        assert_eq!(refused.code, ErrorCode::SlowDown, "{}", caller.connection_id().unwrap());
    }
    // A third connection with the same name is not refused.
    let third = named("c_3");
    let allowed = bench.call(&third, "my_turn", json!({"wait": 1})).await;
    assert!(allowed.is_ok(), "{allowed:?}");
    for call in held {
        call.await.unwrap().0.unwrap();
    }
}

#[tokio::test(start_paused = true)]
async fn my_turn_wait_lets_every_outside_caller_together_hold_sixteen() {
    let bench = Bench::new();
    bench.agent("api", Some("working"));
    let mut held = Vec::new();
    for number in 0..8 {
        for _ in 0..2 {
            held.push(watching(&bench, connection(&format!("app-{number}")), json!({"wait": 40})));
        }
    }
    tokio::time::sleep(Duration::from_secs(1)).await;
    assert!(held.iter().all(|call| !call.is_finished()));

    let refused = bench.call(&connection("one-too-many"), "my_turn", json!({"wait": 5})).await.unwrap_err();
    assert_eq!(refused.code, ErrorCode::SlowDown, "the seventeenth watch of all");
    assert!(refused.extra["retry_after_s"].as_u64().unwrap() >= 1);
    // Not for a call that keeps no watch, and not for another tool.
    bench.call(&connection("one-too-many"), "my_turn", json!({})).await.unwrap();
    bench.call(&connection("one-too-many"), "overview", json!({})).await.unwrap();
    for call in held {
        call.await.unwrap().0.unwrap();
    }
    bench.call(&connection("one-too-many"), "my_turn", json!({"wait": 1})).await.unwrap();
}

#[tokio::test(start_paused = true)]
async fn my_turn_wait_does_not_count_the_watches_of_inside_callers() {
    let bench = Bench::new();
    bench.agent("api", Some("working"));
    let mut held = Vec::new();
    for number in 0..24 {
        let caller = if number % 2 == 0 { cli() } else { stdio() };
        held.push(watching(&bench, caller, json!({"wait": 40})));
    }
    tokio::time::sleep(Duration::from_secs(1)).await;
    assert!(held.iter().all(|call| !call.is_finished()), "twenty-four open, none refused");
    // And they take no place from the outside callers.
    let outside = bench.call(&viewer(), "my_turn", json!({"wait": 1})).await;
    assert!(outside.is_ok(), "{outside:?}");
    for call in held {
        call.await.unwrap().0.unwrap();
    }
}

#[tokio::test(start_paused = true)]
async fn my_turn_wait_gives_the_place_back_when_the_call_fails() {
    let bench = Bench::new();
    bench.engine.set_down(true);
    for _ in 0..5 {
        let error = bench.call(&viewer(), "my_turn", json!({"wait": 30})).await.unwrap_err();
        assert_eq!(error.code, ErrorCode::EngineDown, "not `slow_down`: the place of a failed call is back");
    }
    bench.engine.set_down(false);
    bench.call(&viewer(), "my_turn", json!({"wait": 1})).await.unwrap();
}

#[tokio::test(start_paused = true)]
async fn my_turn_wait_records_one_line_with_the_time_it_took() {
    let bench = Bench::new();
    bench.agent("api", Some("working"));
    let _following = clock_follows(&bench.clock);
    watching(&bench, cli(), json!({"wait": 8})).await.unwrap().0.unwrap();
    let line = bench.last_line();
    assert_eq!((line.tool.as_str(), line.ok, line.error), ("my_turn", true, None));
    assert!((7000..9000).contains(&line.ms), "{} ms", line.ms);
    assert_eq!(bench.history().iter().filter(|line| line.tool == "my_turn").count(), 1);
}

// -------------------------------------------------------------------- look

#[tokio::test]
async fn look_shows_the_row_the_screen_and_its_token() {
    let bench = Bench::new();
    let address = bench.agent("api", Some("working"));
    bench.engine.set_screen(&address, "building...\n42% done   \n");

    let result = bench.call(&cli(), "look", json!({"id": address})).await.unwrap();
    let mut expected = ROW_KEYS.to_vec();
    expected.extend(["screen", "screen_token"]);
    assert_eq!(sorted(keys(&result)), sorted(expected));
    assert_eq!(result["id"], json!(address));
    assert_eq!(
        (&result["name"], &result["state"], &result["host"]),
        (&json!("api"), &json!("working"), &json!(HOST))
    );
    assert_eq!(result["screen"], "building...\n42% done");
    assert_eq!(result["screen_token"], json!(screen_token("building...\n42% done")));
    let token = result["screen_token"].as_str().unwrap();
    assert!(token.len() == 16 && token.chars().all(|c| c.is_ascii_hexdigit()), "{token}");

    // By name and by `<host>/<address>` it is the same session.
    assert_eq!(bench.call(&cli(), "look", json!({"id": "api"})).await.unwrap(), result);
    assert_eq!(bench.call(&cli(), "look", json!({"id": format!("{HOST}/{address}")})).await.unwrap(), result);

    let line = bench.last_line();
    assert_eq!((line.host.as_deref(), line.session.as_deref()), (Some(HOST), Some(address.as_str())));
    // Looking changes nothing in the engine.
    let methods: Vec<String> = bench.engine.calls().into_iter().map(|call| call.method).collect();
    assert!(
        methods.iter().all(|method| method == "terminal.list" || method == "terminal.read"),
        "{methods:?}"
    );
}

#[tokio::test]
async fn look_reads_eighty_lines_unless_told_and_one_to_four_hundred_when_told() {
    let bench = Bench::new();
    let address = bench.agent("api", Some("working"));
    let screen: Vec<String> = (1..=450).map(|line| format!("line {line}")).collect();
    bench.engine.set_screen(&address, &screen.join("\n"));
    let lines =
        |result: Value| result["screen"].as_str().unwrap().lines().map(str::to_string).collect::<Vec<_>>();

    let default = bench.call(&cli(), "look", json!({"id": address})).await.unwrap();
    assert_eq!(lines(default.clone()), screen[370..], "the bottom 80");
    for (asked, from) in [(1, 449), (80, 370), (400, 50)] {
        let result = bench.call(&cli(), "look", json!({"id": address, "lines": asked})).await.unwrap();
        assert_eq!(lines(result.clone()), screen[from..], "{asked} lines");
        assert_eq!(result["screen_token"], default["screen_token"], "the token does not depend on the lines");
    }
    for bad in [json!(0), json!(401), json!(-3), json!("80"), json!(1.5)] {
        let result = bench.call(&cli(), "look", json!({"id": address, "lines": bad})).await;
        assert_eq!(code(&result), ErrorCode::InvalidInput, "{bad}");
    }
}

#[tokio::test]
async fn look_refuses_a_missing_id_and_unknown_keys() {
    let bench = Bench::new();
    let address = bench.agent("api", Some("working"));
    assert_eq!(code(&bench.call(&cli(), "look", json!({})).await), ErrorCode::InvalidInput);
    assert_eq!(code(&bench.call(&cli(), "look", json!({"id": ""})).await), ErrorCode::InvalidInput);
    assert_eq!(
        code(&bench.call(&cli(), "look", json!({"id": address, "host": HOST})).await),
        ErrorCode::InvalidInput
    );
}

#[tokio::test]
async fn an_id_can_be_not_found_ambiguous_not_running_or_on_an_unknown_host() {
    let bench = Bench::new();
    let first = bench.agent("twin", Some("idle"));
    let second = bench.agent("twin", Some("working"));
    let ended = bench.agent("ended", Some("idle"));
    bench.engine.finish(&ended, 0);

    let missing = bench.call(&cli(), "look", json!({"id": "nobody"})).await.unwrap_err();
    assert_eq!(missing.code, ErrorCode::NotFound);
    assert_eq!((bench.last_line().host, bench.last_line().session), (None, None), "nothing found, no target");

    let ambiguous = bench.call(&cli(), "look", json!({"id": "twin"})).await.unwrap_err();
    assert_eq!(ambiguous.code, ErrorCode::Ambiguous);
    assert_eq!(ids(&ambiguous.extra["candidates"]), [first.as_str(), second.as_str()]);
    assert_eq!(
        sorted(keys(&ambiguous.extra["candidates"][0])),
        sorted(ROW_KEYS.to_vec()),
        "candidates are rows"
    );

    // A finished session is in no list: for a tool that only reads it is not there.
    for id in [ended.clone(), "ended".to_string(), format!("{HOST}/{ended}")] {
        let finished = bench.call(&cli(), "look", json!({"id": id})).await.unwrap_err();
        assert_eq!(finished.code, ErrorCode::NotFound, "{id}");
        assert_eq!(
            finished.message,
            missing.message.replace("nobody", &id),
            "the same words as for any unknown id"
        );
        assert_eq!((bench.last_line().host, bench.last_line().session), (None, None));
    }

    let elsewhere = bench.call(&cli(), "look", json!({"id": format!("nowhere/{first}")})).await.unwrap_err();
    assert_eq!(elsewhere.code, ErrorCode::HostUnknown);
    assert!(elsewhere.message.contains("nowhere"));
    // A known host with an address it does not have is simply not found.
    assert_eq!(
        code(&bench.call(&cli(), "look", json!({"id": format!("{HOST}/t99")})).await),
        ErrorCode::NotFound
    );
}

#[tokio::test]
async fn a_tool_that_acts_on_a_session_says_not_running_for_a_finished_one() {
    let bench = Bench::with_tools(tenawa_tools::read::tools().into_iter().chain([acting_probe("say")]));
    let running = bench.agent("running", Some("idle"));
    let ended = bench.agent("ended", Some("idle"));
    bench.engine.finish(&ended, 0);

    assert_eq!(bench.call(&cli(), "say", json!({"id": "running"})).await.unwrap(), json!({"id": running}));
    for id in [ended.clone(), "ended".to_string(), format!("{HOST}/{ended}")] {
        let finished = bench.call(&cli(), "say", json!({"id": id})).await.unwrap_err();
        assert_eq!(finished.code, ErrorCode::NotRunning, "{id}");
        let line = bench.last_line();
        assert_eq!((line.host.as_deref(), line.session.as_deref()), (Some(HOST), Some(ended.as_str())));
        // The read tool, asked for the same id, does not know it.
        assert_eq!(code(&bench.call(&cli(), "look", json!({"id": id})).await), ErrorCode::NotFound, "{id}");
    }
    assert_eq!(code(&bench.call(&cli(), "say", json!({"id": "nobody"})).await), ErrorCode::NotFound);
}

#[tokio::test]
async fn a_private_key_above_the_lines_asked_for_does_not_leave_through_look_or_my_turn() {
    let bench = Bench::new();
    let address = bench.agent("keys", Some("blocked"));
    let body: Vec<String> =
        (0..60).map(|line| format!("MIIEvQIBADANBgkqhkiG9w0BAQEFAASC{line:04}")).collect();
    let leaks = |answer: &Value| answer.to_string().contains("MIIEvQIBADAN");

    // The BEGIN line is far above the bottom lines and the END line is not on the screen yet.
    let paging = format!("$ less id_rsa\n-----BEGIN RSA PRIVATE KEY-----\n{}", body.join("\n"));
    bench.engine.set_screen(&address, &paging);
    let look = bench.call(&viewer(), "look", json!({"id": address, "lines": 10})).await.unwrap();
    assert!(!leaks(&look), "{look}");
    assert_eq!(look["screen"], "$ less id_rsa\n[redacted]", "redacted before it is cut to ten lines");
    let turn = bench.call(&viewer(), "my_turn", json!({})).await.unwrap();
    assert!(!leaks(&turn), "{turn}");
    assert_eq!(turn["waiting"][0]["screen"], "$ less id_rsa\n[redacted]");

    // The whole block is on the screen; the bottom lines hold its end only.
    let whole = format!("{paging}\n-----END RSA PRIVATE KEY-----\n$ ");
    bench.engine.set_screen(&address, &whole);
    let look = bench.call(&viewer(), "look", json!({"id": address, "lines": 10})).await.unwrap();
    assert!(!leaks(&look) && !look.to_string().contains("PRIVATE KEY"), "{look}");
    let turn = bench.call(&viewer(), "my_turn", json!({})).await.unwrap();
    assert!(!leaks(&turn) && !turn.to_string().contains("PRIVATE KEY"), "{turn}");

    // An inside caller gets the lines as they are, and both get the token of the same screen.
    let inside = bench.call(&cli(), "look", json!({"id": address, "lines": 10})).await.unwrap();
    let expected: Vec<&str> = whole.lines().map(str::trim_end).collect();
    assert_eq!(inside["screen"], json!(expected[expected.len() - 10..].join("\n")));
    assert_eq!(inside["screen_token"], look["screen_token"]);
    assert_eq!(look["screen_token"], json!(screen_token(&whole)));
}

/// The token names the screen as it is, also what a connection gets
/// redacted. A connection that sees `PIN: [redacted]` knows every other
/// character of the screen: were the token a plain hash of the screen, it
/// could try PINs until the token fits.
#[tokio::test]
async fn a_token_does_not_let_a_connection_test_a_guess_of_what_was_redacted() {
    let bench = Bench::new();
    let (first, second) = (bench.agent("first", Some("blocked")), bench.agent("second", Some("blocked")));
    let screen = |secret: &str| format!("deploy key {secret}\nAllow? (y/n)");
    bench.engine.set_screen(&first, &screen("sk-test-1111aaaa2222"));
    bench.engine.set_screen(&second, &screen("sk-test-3333bbbb4444"));
    let seen_first = bench.call(&viewer(), "look", json!({"id": first})).await.unwrap();
    let seen_second = bench.call(&viewer(), "look", json!({"id": second})).await.unwrap();
    // The two screens differ only in what is redacted: the texts a
    // connection gets are equal, the tokens are not.
    assert_eq!(seen_first["screen"], "deploy key [redacted]\nAllow? (y/n)");
    assert_eq!(seen_first["screen"], seen_second["screen"]);
    assert_ne!(seen_first["screen_token"], seen_second["screen_token"]);
    // The right guess, hashed the way anybody can hash it, is not the token:
    // not as a plain hash, and not under any key but this computer's.
    let guess = screen("sk-test-1111aaaa2222");
    let token = seen_first["screen_token"].as_str().unwrap();
    // (the first 8 bytes of the SHA-256 of that text)
    assert_ne!(token, "57be8ee257d0314e");
    for key in [&b""[..], b"tenawa", guess.as_bytes()] {
        assert_ne!(token, tenawa_session::screen_token(key, &guess));
    }
    assert_eq!(token, screen_token(&guess), "with this computer's key it is the token");
}

/// The key is this computer's and stays: a token handed out before the
/// service was started again still names the same screen afterwards.
#[tokio::test]
async fn a_token_handed_out_before_a_restart_names_the_same_screen_after_it() {
    // A computer that never made a token: no key is there yet.
    let scratch = common::Scratch::new();
    let engine = tenawa_engine::fake::FakeEngine::new();
    let service = |engine: &tenawa_engine::fake::FakeEngine| {
        let store = tenawa_store::Store::open(&scratch.dirs()).unwrap();
        let shared: std::sync::Arc<dyn tenawa_engine::Engine> = std::sync::Arc::new(engine.clone());
        let clock = std::sync::Arc::new(tenawa_tools::ManualClock::new(at(common::START)));
        let context =
            tenawa_tools::ToolContext::new(shared, store, tenawa_agents::AgentSet::builtin(), HOST, clock);
        tenawa_tools::Dispatcher::new(context, tenawa_tools::builtin_tools([]).unwrap())
    };
    let address = engine.add_terminal(json!({"name": "api"}));
    engine.set_screen(&address, "Allow? (y/n)");
    let key_file = scratch.dirs().data.join(tenawa_store::SCREEN_KEY_FILE);

    let before = service(&engine);
    assert!(!key_file.exists());
    let first = before.call(&cli(), "look", json!({"id": address})).await.unwrap();
    let key = std::fs::read_to_string(&key_file).expect("the first token made the key");
    assert_eq!(first["screen_token"], json!(tenawa_session::screen_token(key.as_bytes(), "Allow? (y/n)")));
    assert_eq!(
        before.call(&viewer(), "look", json!({"id": address})).await.unwrap()["screen_token"],
        first["screen_token"]
    );
    drop(before);

    // The service starts again: the same key, the same token, and the
    // token from before is taken for the screen it named.
    let after = service(&engine);
    let again = after.call(&cli(), "look", json!({"id": address})).await.unwrap();
    assert_eq!(again["screen_token"], first["screen_token"]);
    assert_eq!(std::fs::read_to_string(&key_file).unwrap(), key, "the key was not made anew");
    let pressed = json!({"id": address, "keys": ["y"], "screen_token": first["screen_token"]});
    after.call(&cli(), "press", pressed).await.unwrap();
    assert_eq!(engine.calls_of("terminal.keys").len(), 1);
}

#[tokio::test]
async fn a_name_with_a_slash_is_still_found_by_name() {
    let bench = Bench::new();
    let address = bench.agent("feature/login", Some("idle"));
    assert_eq!(
        bench.call(&cli(), "look", json!({"id": "feature/login"})).await.unwrap()["id"],
        json!(address)
    );
}

#[tokio::test]
async fn look_hands_up_what_the_engine_says_about_the_screen() {
    let bench = Bench::new();
    let address = bench.agent("api", Some("working"));
    bench.engine.fail_next("terminal.read", refused("not_found", "no terminal \"t1\""));
    let vanished = bench.call(&cli(), "look", json!({"id": address})).await.unwrap_err();
    assert_eq!((vanished.code, vanished.message.as_str()), (ErrorCode::NotFound, "no terminal \"t1\""));

    bench.engine.fail_next("terminal.read", refused("unavailable", "the screen is not there right now"));
    let refusal = bench.call(&cli(), "look", json!({"id": address})).await.unwrap_err();
    assert_eq!(
        (refusal.code, refusal.message.as_str()),
        (ErrorCode::EngineError, "the screen is not there right now")
    );
}

// --------------------------------------------------------------- whats_new

fn alert(time: &str, id: &str, kind: AlertKind) -> NewAlert {
    NewAlert {
        at: at(time),
        kind,
        wait_kind: None,
        id: id.to_string(),
        host: HOST.to_string(),
        name: Some(format!("name of {id}")),
        title: None,
        msg: Some("Allow?".to_string()),
        turn: Some(2),
        reminder: false,
        after_restart: false,
    }
}

fn seqs(result: &Value) -> Vec<u64> {
    result["alerts"].as_array().unwrap().iter().map(|alert| alert["seq"].as_u64().unwrap()).collect()
}

#[tokio::test]
async fn whats_new_without_a_cursor_gives_the_newest_of_the_last_day_oldest_first() {
    let bench = Bench::new();
    bench.clock.set(at("2026-03-02T10:00:00Z"));
    for time in
        ["2026-03-01T09:00:00Z", "2026-03-01T12:00:00Z", "2026-03-02T08:00:00Z", "2026-03-02T09:00:00Z"]
    {
        bench.store.append_alert(alert(time, "t1", AlertKind::NeedsYou)).unwrap();
    }
    let result = bench.call(&cli(), "whats_new", json!({})).await.unwrap();
    assert_eq!(keys(&result), sorted(vec!["alerts", "cursor"]));
    assert_eq!(seqs(&result), [2, 3, 4], "the one from more than 24 hours ago is left out");
    assert_eq!(result["cursor"], 4);
    assert_eq!(
        result["alerts"][0],
        json!({
            "seq": 2, "at": "2026-03-01T12:00:00Z", "kind": "needs_you", "wait_kind": null, "id": "t1",
            "host": HOST, "name": "name of t1", "title": null, "msg": "Allow?", "turn": 2, "reminder": false,
            "after_restart": false
        })
    );

    let newest = bench.call(&cli(), "whats_new", json!({"limit": 2})).await.unwrap();
    assert_eq!(seqs(&newest), [3, 4], "the newest two, oldest first");
    assert_eq!(newest["cursor"], 4);
}

#[tokio::test]
async fn whats_new_with_a_cursor_gives_what_came_after_it_oldest_first() {
    let bench = Bench::new();
    for second in 0..6 {
        bench
            .store
            .append_alert(alert(&format!("2026-02-01T10:00:0{second}Z"), "t1", AlertKind::Done))
            .unwrap();
    }
    let page = bench.call(&cli(), "whats_new", json!({"cursor": 1, "limit": 3})).await.unwrap();
    assert_eq!(seqs(&page), [2, 3, 4], "also older than a day: the cursor decides");
    assert_eq!(page["cursor"], 4);
    let rest = bench.call(&cli(), "whats_new", json!({"cursor": 4})).await.unwrap();
    assert_eq!((seqs(&rest), &rest["cursor"]), (vec![5, 6], &json!(6)));
    let nothing = bench.call(&cli(), "whats_new", json!({"cursor": 6})).await.unwrap();
    assert_eq!(nothing, json!({"alerts": [], "cursor": 6}), "nothing new: the cursor stays");
    assert_eq!(
        seqs(&bench.call(&cli(), "whats_new", json!({"cursor": 0})).await.unwrap()),
        [1, 2, 3, 4, 5, 6]
    );
}

#[tokio::test]
async fn whats_new_with_nothing_recent_hands_out_a_cursor_to_continue_from() {
    let bench = Bench::new();
    assert_eq!(bench.call(&cli(), "whats_new", json!({})).await.unwrap(), json!({"alerts": [], "cursor": 0}));
    bench.store.append_alert(alert("2026-01-01T00:00:00Z", "t1", AlertKind::Done)).unwrap();
    bench.store.append_alert(alert("2026-01-01T00:00:01Z", "t1", AlertKind::Done)).unwrap();
    assert_eq!(bench.call(&cli(), "whats_new", json!({})).await.unwrap(), json!({"alerts": [], "cursor": 2}));
}

#[tokio::test]
async fn whats_new_limits_default_to_fifty_and_range_from_one_to_two_hundred() {
    let bench = Bench::new();
    for _ in 0..210 {
        bench.store.append_alert(alert("2026-03-01T09:59:00Z", "t1", AlertKind::Done)).unwrap();
    }
    let count = |result: Value| result["alerts"].as_array().unwrap().len();
    assert_eq!(count(bench.call(&cli(), "whats_new", json!({})).await.unwrap()), 50);
    assert_eq!(count(bench.call(&cli(), "whats_new", json!({"cursor": 0})).await.unwrap()), 50);
    assert_eq!(count(bench.call(&cli(), "whats_new", json!({"limit": 1})).await.unwrap()), 1);
    assert_eq!(count(bench.call(&cli(), "whats_new", json!({"limit": 200})).await.unwrap()), 200);
    for bad in [
        json!({"limit": 0}),
        json!({"limit": 201}),
        json!({"cursor": -1}),
        json!({"cursor": "3"}),
        json!({"since": 1}),
    ] {
        assert_eq!(
            code(&bench.call(&cli(), "whats_new", bad.clone()).await),
            ErrorCode::InvalidInput,
            "{bad}"
        );
    }
}

// ----------------------------------------------------------------- history

fn line(time: &str, caller: &str, tool: &str, session: Option<&str>) -> HistoryEntry {
    HistoryEntry {
        at: at(time),
        caller: caller.to_string(),
        caller_kind: if caller == "cli" { CallerKind::Cli } else { CallerKind::Connection },
        tool: tool.to_string(),
        host: session.map(|_| HOST.to_string()),
        session: session.map(str::to_string),
        ok: tool != "press",
        error: (tool == "press").then_some(ErrorCode::ScreenChanged),
        ms: 12,
        kind: None,
    }
}

fn tools_of(result: &Value) -> Vec<&str> {
    result["entries"].as_array().unwrap().iter().map(|entry| entry["tool"].as_str().unwrap()).collect()
}

fn fill_history(bench: &Bench) {
    for entry in [
        line("2026-03-01T09:00:00Z", "cli", "overview", None),
        line("2026-03-01T09:00:01Z", "bot", "say", Some("t1")),
        line("2026-03-01T09:00:02Z", "bot", "press", Some("t2")),
        line("2026-03-01T09:00:03Z", "cli", "say", Some("t2")),
    ] {
        bench.store.append_history(&entry).unwrap();
    }
}

#[tokio::test]
async fn history_gives_the_calls_newest_first() {
    let bench = Bench::new();
    fill_history(&bench);
    let result = bench.call(&cli(), "history", json!({})).await.unwrap();
    assert_eq!(keys(&result), sorted(vec!["count", "entries"]));
    assert_eq!(result["count"], 4);
    assert_eq!(tools_of(&result), ["say", "press", "say", "overview"]);
    assert_eq!(
        result["entries"][1],
        json!({
            "at": "2026-03-01T09:00:02Z", "caller": "bot", "caller_kind": "connection", "tool": "press",
            "host": HOST, "session": "t2", "ok": false, "error": "screen_changed", "ms": 12
        })
    );
    assert_eq!(result["entries"][3]["session"], Value::Null);

    // The call that asked is recorded too, after it answered.
    let again = bench.call(&cli(), "history", json!({})).await.unwrap();
    assert_eq!(again["count"], 5);
    assert_eq!(again["entries"][0]["tool"], "history");
    assert_eq!(again["entries"][0]["caller"], "cli");
}

#[tokio::test]
async fn history_filters_by_tool_caller_and_time() {
    let bench = Bench::new();
    fill_history(&bench);
    let caller = app();
    let ask = |input: Value| bench.call(&caller, "history", input);
    assert_eq!(tools_of(&ask(json!({"tool": "say"})).await.unwrap()), ["say", "say"]);
    assert_eq!(tools_of(&ask(json!({"caller": "bot"})).await.unwrap()), ["press", "say"]);
    let recent = ask(json!({"since": "2026-03-01T09:00:02Z"})).await.unwrap();
    let recent: Vec<&str> = tools_of(&recent).into_iter().filter(|tool| *tool != "history").collect();
    assert_eq!(recent, ["say", "press"], "at or after that moment (besides the calls of this test)");
    let narrow =
        ask(json!({"tool": "say", "caller": "cli", "since": "2026-03-01T09:00:00+00:00"})).await.unwrap();
    assert_eq!((tools_of(&narrow), &narrow["count"]), (vec!["say"], &json!(1)));
    assert_eq!(narrow["entries"][0]["session"], "t2");
    for bad in
        [json!({"since": "yesterday"}), json!({"since": 5}), json!({"tool": ""}), json!({"host": HOST})]
    {
        assert_eq!(code(&ask(bad.clone()).await), ErrorCode::InvalidInput, "{bad}");
    }
}

#[tokio::test]
async fn history_limits_default_to_fifty_and_range_from_one_to_five_hundred() {
    let bench = Bench::new();
    for _ in 0..510 {
        bench.store.append_history(&line("2026-03-01T09:00:00Z", "bot", "look", None)).unwrap();
    }
    let count =
        |result: Value| (result["count"].as_u64().unwrap(), result["entries"].as_array().unwrap().len());
    let only = json!({"tool": "look"});
    assert_eq!(count(bench.call(&cli(), "history", only.clone()).await.unwrap()), (50, 50));
    assert_eq!(
        count(bench.call(&cli(), "history", json!({"tool": "look", "limit": 1})).await.unwrap()),
        (1, 1)
    );
    assert_eq!(
        count(bench.call(&cli(), "history", json!({"tool": "look", "limit": 500})).await.unwrap()),
        (500, 500)
    );
    for bad in [0, 501, -1] {
        let result = bench.call(&cli(), "history", json!({"limit": bad})).await;
        assert_eq!(code(&result), ErrorCode::InvalidInput, "{bad}");
    }
}

/// A line written by hand: who (`caller`, of `kind`), which tool, and how
/// long it took.
fn line_by(second: u32, caller: &str, kind: CallerKind, tool: &str, ms: u64) -> HistoryEntry {
    HistoryEntry {
        at: at(&format!("2026-03-01T09:00:{second:02}Z")),
        caller: caller.to_string(),
        caller_kind: kind,
        tool: tool.to_string(),
        host: None,
        session: None,
        ok: true,
        error: None,
        ms,
        kind: None,
    }
}

/// The `(tool, ms)` of every line of an answer, newest first.
fn durations(result: &Value) -> Vec<(&str, &Value)> {
    result["entries"]
        .as_array()
        .unwrap()
        .iter()
        .map(|entry| (entry["tool"].as_str().unwrap(), &entry["ms"]))
        .collect()
}

#[tokio::test]
async fn history_ms_is_a_number_on_the_callers_own_lines_and_null_on_every_other() {
    let bench = Bench::new();
    for entry in [
        // Another connection, an inside caller's act, and two lines that only
        // look like the reader's own: the name of a connection written by an
        // inside caller, and a connection that has the name `cli`.
        line_by(1, "app", CallerKind::Connection, "mute", 11),
        line_by(2, "cli", CallerKind::Cli, "say", 22),
        line_by(3, "viewer", CallerKind::Cli, "press", 33),
        line_by(4, "viewer", CallerKind::Connection, "end_session", 44),
        line_by(5, "cli", CallerKind::Connection, "keep_alive", 55),
    ] {
        bench.store.append_history(&entry).unwrap();
    }
    // `viewer` and `cli` (as a connection) read: what is theirs carries a
    // number, whatever is not does not.
    for reader in [viewer(), tenawa_tools::Caller::connection("cli", tenawa_core::Level::View)] {
        let result = bench.call(&reader, "history", json!({})).await.unwrap();
        let own = reader.name();
        for entry in result["entries"].as_array().unwrap() {
            let theirs = entry["caller"] == own && entry["caller_kind"] == "connection";
            assert_eq!(entry["ms"].is_number(), theirs, "{} read by {own}: {entry}", entry["tool"]);
            assert_eq!(entry["ms"].is_null(), !theirs, "{} read by {own}: {entry}", entry["tool"]);
        }
        // Every line of an act is among them (the field stays, its value is cut).
        let tools: Vec<&str> = tools_of(&result).into_iter().filter(|tool| *tool != "history").collect();
        assert_eq!(tools, ["keep_alive", "end_session", "press", "say", "mute"], "for {own}");
    }
    // Which of them are the reader's own is told by name and kind together.
    let result = bench.call(&viewer(), "history", json!({"caller": "viewer"})).await.unwrap();
    let ms: Vec<(&str, &Value)> =
        durations(&result).into_iter().filter(|(tool, _)| *tool != "history").collect();
    assert_eq!(ms, [("end_session", &json!(44)), ("press", &Value::Null)]);
}

#[tokio::test]
async fn history_ms_is_cut_on_the_way_out_and_an_inside_reader_gets_every_line_as_it_was_recorded() {
    let bench = Bench::new();
    let recorded = [
        line_by(1, "bot", CallerKind::Connection, "mute", 11),
        line_by(2, "cli", CallerKind::Cli, "say", 22),
        line_by(3, "cli", CallerKind::Cli, "overview", 3_033),
        line_by(4, "stdio", CallerKind::Stdio, "my_turn", 4_044),
        line_by(5, "mb:cli", CallerKind::Cli, "look", 5_055),
    ];
    for entry in &recorded {
        bench.store.append_history(entry).unwrap();
    }
    // An outside reader is shown what it may and with nobody's duration.
    let outside = bench.call(&app(), "history", json!({"limit": 500})).await.unwrap();
    assert_eq!(durations(&outside), [("say", &Value::Null), ("mute", &Value::Null)]);
    // Nothing was written back: the file holds the numbers.
    let stored: Vec<(String, u64)> = bench.history().into_iter().map(|line| (line.tool, line.ms)).collect();
    assert_eq!(
        &stored[..5],
        [("mute", 11), ("say", 22), ("overview", 3_033), ("my_turn", 4_044), ("look", 5_055)]
            .map(|(tool, ms)| (tool.to_string(), ms))
    );
    // An inside reader is shown every line, every one with its number.
    for reader in [cli(), stdio()] {
        let inside = bench.call(&reader, "history", json!({"limit": 500})).await.unwrap();
        let shown: Vec<(&str, u64)> = durations(&inside)
            .into_iter()
            .filter(|(tool, _)| !matches!(*tool, "history"))
            .map(|(tool, ms)| (tool, ms.as_u64().expect("a number for an inside reader")))
            .collect();
        assert_eq!(
            shown,
            [("look", 5_055), ("my_turn", 4_044), ("overview", 3_033), ("say", 22), ("mute", 11)],
            "for {}",
            reader.name()
        );
        assert!(inside["entries"].as_array().unwrap().iter().all(|entry| entry["ms"].is_number()));
    }
}

// -------------------------------------------------------- engine_functions

fn describe(bench: &Bench) {
    bench.engine.set_description(json!({"openrpc": "1.3.2", "methods": [
        {"name": "terminal.send", "description": "Paste text and press Enter.",
         "params": [{"name": "terminal", "required": true}, {"name": "text", "required": true},
                    {"name": "force", "required": false}]},
        {"name": "terminal.list", "description": "Live terminals.", "params": [{"name": "all", "required": false}]},
        {"name": "server.stop", "description": "Stop the core and its programs.", "params": []},
        {"name": "events.subscribe", "description": "Snapshot, then every change.", "params": []},
        {"name": "terminal.attach", "description": "Open a raw stream.", "params": []},
        {"name": "brand.new", "description": "Something a newer engine can do.", "params": []}
    ]}));
}

#[tokio::test]
async fn engine_functions_lists_what_the_engine_offers_with_changes_and_excluded() {
    let bench = Bench::new();
    describe(&bench);
    let result = bench.call(&viewer(), "engine_functions", json!({})).await.unwrap();
    assert_eq!(keys(&result), sorted(vec!["host", "functions"]));
    assert_eq!(result["host"], HOST);
    let functions = result["functions"].as_array().unwrap();
    let names: Vec<&str> = functions.iter().map(|function| function["function"].as_str().unwrap()).collect();
    assert_eq!(
        names,
        ["terminal.send", "terminal.list", "server.stop", "events.subscribe", "terminal.attach", "brand.new"]
    );
    assert_eq!(
        functions[0],
        json!({
            "function": "terminal.send", "about": "Paste text and press Enter.",
            "args": [{"name": "terminal", "required": true}, {"name": "text", "required": true},
                     {"name": "force", "required": false}],
            "changes": true
        }),
        "a function that can be called has no `excluded`"
    );
    assert_eq!(functions[1]["changes"], false);
    assert_eq!(functions[1]["args"], json!([{"name": "all", "required": false}]));
    for (index, changes) in [(2, true), (3, false), (4, true)] {
        let function = &functions[index];
        assert_eq!(sorted(keys(function)), ["about", "args", "changes", "excluded", "function"]);
        assert_eq!(function["changes"], changes, "{}", function["function"]);
        assert!(function["excluded"].as_str().unwrap().ends_with('.'), "a sentence saying why");
    }
    assert_ne!(functions[2]["excluded"], functions[3]["excluded"], "stopping the engine is not a stream");
    assert_eq!(functions[5]["changes"], true, "unknown to tenawa: taken to change something");
}

#[tokio::test]
async fn engine_functions_query_matches_name_and_description_without_case() {
    let bench = Bench::new();
    describe(&bench);
    let names = |result: Value| -> Vec<String> {
        result["functions"]
            .as_array()
            .unwrap()
            .iter()
            .map(|f| f["function"].as_str().unwrap().to_string())
            .collect()
    };
    let caller = cli();
    let ask = |query: &str| bench.call(&caller, "engine_functions", json!({"query": query}));
    assert_eq!(names(ask("TERMINAL.").await.unwrap()), ["terminal.send", "terminal.list", "terminal.attach"]);
    assert_eq!(names(ask("press enter").await.unwrap()), ["terminal.send"]);
    assert_eq!(names(ask("no such thing").await.unwrap()), Vec::<String>::new());
}

#[tokio::test]
async fn engine_functions_refuses_unknown_keys_and_unknown_hosts() {
    let bench = Bench::new();
    assert_eq!(
        code(&bench.call(&cli(), "engine_functions", json!({"refresh": true})).await),
        ErrorCode::InvalidInput
    );
    assert_eq!(
        code(&bench.call(&cli(), "engine_functions", json!({"query": ""})).await),
        ErrorCode::InvalidInput
    );
    assert_eq!(
        code(&bench.call(&cli(), "engine_functions", json!({"host": "nowhere"})).await),
        ErrorCode::HostUnknown
    );
    let here = bench.call(&cli(), "engine_functions", json!({"host": HOST})).await.unwrap();
    assert_eq!(here["host"], HOST);
    assert_eq!(bench.last_line().host.as_deref(), Some(HOST));
    assert!(!here["functions"].as_array().unwrap().is_empty());
}

// ---------------------------------------------------------- the tool list

#[tokio::test]
async fn the_six_read_tools_are_in_every_tool_list_with_their_inputs() {
    let bench = Bench::new();
    // Other modules add their own view tools to the built-in set; this test is about the read tools.
    let read: Vec<&str> = tenawa_tools::read::tools().iter().map(|tool| tool.name()).collect();
    let mut list = bench.dispatcher.tool_list(&viewer());
    list.retain(|tool| read.contains(&tool.name));
    let names: Vec<&str> = list.iter().map(|tool| tool.name).collect();
    assert_eq!(names, ["overview", "my_turn", "look", "whats_new", "history", "engine_functions"]);
    let inputs: Vec<Vec<&str>> = list
        .iter()
        .map(|tool| tool.input_schema["properties"].as_object().unwrap().keys().map(String::as_str).collect())
        .collect();
    assert_eq!(
        inputs,
        [
            sorted(vec!["host", "state", "query", "scope"]),
            sorted(vec!["wait", "after"]),
            sorted(vec!["id", "lines"]),
            sorted(vec!["cursor", "limit"]),
            sorted(vec!["since", "limit", "tool", "caller"]),
            sorted(vec!["query", "host"]),
        ]
    );
    assert_eq!(list[2].input_schema["required"], json!(["id"]));
    for tool in &list {
        assert!(tool.about.len() > 20 && tool.about.ends_with('.'), "{}: {}", tool.name, tool.about);
    }
}
