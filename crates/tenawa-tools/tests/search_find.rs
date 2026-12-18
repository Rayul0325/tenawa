#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
//! `find_conversations` (product rule 13): words in the conversation logs of
//! every computer's agents, over synthetic logs.

mod common;
mod search_support;

use common::{HOST, cli, viewer};
use search_support::{Answer, Desk, claude_reply, claude_talk_in, claude_user, unavailable, write_log};
use serde_json::{Value, json};
use std::fs;
use std::time::Duration;
use tenawa_core::{ErrorCode, ToolError};
use tenawa_store::Mark;
use tenawa_tools::search::{self, Setup};
use tenawa_tools::{Dispatcher, ToolSet};

/// A user-defined agent without conversation logs.
const ROBO: (&str, &str) = ("robo.toml", "name = \"robo\"\nprograms = [\"robo\"]\ncommand = [\"robo\"]\n");
/// A user-defined agent that keeps logs in Claude Code's format in a folder of its own.
const MINI: (&str, &str) = (
    "mini.toml",
    "name = \"mini\"\nprograms = [\"mini\"]\ncommand = [\"mini\"]\n[history]\npath = \"{home}/mini-logs\"\nformat = \"claude\"\n",
);

fn ids(result: &Value) -> Vec<&str> {
    result["results"].as_array().unwrap().iter().map(|row| row["session_id"].as_str().unwrap()).collect()
}

async fn find(dispatcher: &Dispatcher, input: Value) -> Value {
    dispatcher.call(&cli(), "find_conversations", input).await.unwrap()
}

async fn refused(dispatcher: &Dispatcher, input: Value) -> ToolError {
    dispatcher.call(&cli(), "find_conversations", input).await.unwrap_err()
}

#[tokio::test]
async fn words_are_found_in_the_logs_of_both_agents_newest_first() {
    let desk = Desk::new();
    desk.claude_talk("sess-a", "2026-02-27T09:00:00Z", "Fix the login bug", "The login bug is in session.rs");
    desk.codex_talk("c0de-1", "2026-02-28T09:00:00.500Z", "Add a login retry", "The uploader retries now");
    desk.claude_talk("sess-b", "2026-02-26T09:00:00Z", "Water the plants", "Watered");
    let dispatcher = desk.dispatcher();

    let result = find(&dispatcher, json!({"query": "login"})).await;
    assert_eq!(
        result,
        json!({
            "results": [
                {"host": HOST, "agent": "codex", "session_id": "c0de-1", "folder": "/work/c0de-1",
                 "started_at": "2026-02-28T09:00:00.500Z", "updated_at": "2026-02-28T09:00:00.500Z",
                 "first_prompt": "Add a login retry", "snippet": "Add a login retry"},
                {"host": HOST, "agent": "claude", "session_id": "sess-a", "folder": "/work/sess-a",
                 "started_at": "2026-02-27T09:00:00Z", "updated_at": "2026-02-27T09:00:00Z",
                 "first_prompt": "Fix the login bug", "snippet": "Fix the login bug"}
            ],
            "hosts": [{"host": HOST, "ok": true, "count": 2}]
        })
    );

    // The limit holds across the agents of one computer.
    let one = find(&dispatcher, json!({"query": "login", "limit": 1})).await;
    assert_eq!(ids(&one), ["c0de-1"]);
    assert_eq!(one["hosts"], json!([{"host": HOST, "ok": true, "count": 1}]));

    // No hit is an answer too, not a failure.
    let nothing = find(&dispatcher, json!({"query": "kangaroo"})).await;
    assert_eq!(nothing, json!({"results": [], "hosts": [{"host": HOST, "ok": true, "count": 0}]}));
}

#[tokio::test]
async fn a_broken_line_does_not_stop_the_search_and_both_normalization_forms_match() {
    let desk = Desk::new();
    // "로그인": composed in the log, decomposed in the query, and the other way round.
    let composed = "\u{B85C}\u{ADF8}\u{C778}";
    let decomposed = "\u{1105}\u{1169}\u{1100}\u{1173}\u{110B}\u{1175}\u{11AB}";
    let lines = [
        "{\"type\":\"user\",\"timestamp\":\"2026-02-27T09:00:00Z\",\"message\":{\"content\":\"cut off"
            .to_string(),
        claude_user("2026-02-27T09:00:00Z", "sess-a", "/work/alpha", &format!("{composed} 화면을 고쳐줘")),
        "not json".to_string(),
        claude_reply("2026-02-27T09:00:05Z", "sess-a", "/work/alpha", "Fixed The Screen"),
    ];
    write_log(&desk.claude_dir().join("-work-alpha/sess-a.jsonl"), &lines, "2026-02-27T09:00:06Z");
    desk.codex_talk("c0de-1", "2026-02-28T09:00:00Z", &format!("{decomposed} 다시"), "Done");
    let dispatcher = desk.dispatcher();

    for query in [composed, decomposed] {
        assert_eq!(ids(&find(&dispatcher, json!({"query": query})).await), ["c0de-1", "sess-a"], "{query:?}");
    }
    assert_eq!(ids(&find(&dispatcher, json!({"query": "fixed the SCREEN"})).await), ["sess-a"]);
}

#[tokio::test]
async fn the_input_is_checked_as_the_rules_say() {
    let desk = Desk::new();
    let dispatcher = desk.dispatcher();
    let long = "가".repeat(201);
    for bad in [
        json!({}),
        json!({"query": ""}),
        json!({"query": long}),
        json!({"query": 7}),
        json!({"query": "x", "limit": 0}),
        json!({"query": "x", "limit": 101}),
        json!({"query": "x", "limit": "many"}),
        json!({"query": "x", "since": 7}),
        json!({"query": "x", "agent": ["claude"]}),
        json!({"query": "x", "host": 1}),
        json!({"query": "x", "folder": "/work"}),
    ] {
        assert_eq!(refused(&dispatcher, bad.clone()).await.code, ErrorCode::InvalidInput, "{bad}");
    }
    for good in [
        json!({"query": "가".repeat(200)}),
        json!({"query": "x", "limit": 1}),
        json!({"query": "x", "limit": 100}),
        json!({"query": "x", "host": HOST, "agent": "claude", "since": "7d", "limit": 5}),
    ] {
        assert!(dispatcher.call(&cli(), "find_conversations", good.clone()).await.is_ok(), "{good}");
    }
}

#[tokio::test]
async fn at_most_limit_results_come_back_and_twenty_when_no_limit_is_given() {
    let desk = Desk::new();
    for number in 10..35 {
        let (session, time) = (format!("sess-{number}"), format!("2026-02-{:02}T09:00:00Z", number - 9));
        desk.claude_talk(&session, &time, "Feed the heron", "Fed");
    }
    let dispatcher = desk.dispatcher();

    let default = find(&dispatcher, json!({"query": "heron"})).await;
    assert_eq!(ids(&default).len(), 20);
    assert_eq!(ids(&default)[..2], ["sess-34", "sess-33"]);
    assert_eq!(default["hosts"], json!([{"host": HOST, "ok": true, "count": 20}]));

    let three = find(&dispatcher, json!({"query": "heron", "limit": 3})).await;
    assert_eq!(ids(&three), ["sess-34", "sess-33", "sess-32"]);
    assert_eq!(ids(&find(&dispatcher, json!({"query": "heron", "limit": 100})).await).len(), 25);
}

#[tokio::test]
async fn since_takes_a_span_back_from_now_or_a_date() {
    let desk = Desk::new();
    // The clock stands at 2026-03-01T10:00:00Z.
    desk.claude_talk("sess-old", "2026-02-20T09:00:00Z", "Feed the heron", "Fed");
    desk.claude_talk("sess-week", "2026-02-23T12:00:00Z", "Feed the heron", "Fed");
    desk.codex_talk("c0de-day", "2026-02-28T12:00:00Z", "Feed the heron", "Fed");
    desk.claude_talk("sess-hour", "2026-03-01T09:30:00Z", "Feed the heron", "Fed");
    let dispatcher = desk.dispatcher();
    let since = async |since: &str| {
        let result = find(&dispatcher, json!({"query": "heron", "since": since})).await;
        ids(&result).into_iter().map(str::to_string).collect::<Vec<_>>()
    };

    assert_eq!(since("7d").await, ["sess-hour", "c0de-day", "sess-week"]);
    assert_eq!(since("1w").await, ["sess-hour", "c0de-day", "sess-week"]);
    assert_eq!(since("24h").await, ["sess-hour", "c0de-day"]);
    assert_eq!(since("1h").await, ["sess-hour"]);
    assert_eq!(since("30m").await, ["sess-hour"]);
    assert_eq!(since("29m").await, [""; 0]);
    assert_eq!(since("365d").await.len(), 4);
    // A date is the start of that day (UTC); a full time is that time.
    assert_eq!(since("2026-02-23").await, ["sess-hour", "c0de-day", "sess-week"]);
    assert_eq!(since("2026-02-24").await, ["sess-hour", "c0de-day"]);
    assert_eq!(since("2026-02-28T12:00:00Z").await, ["sess-hour", "c0de-day"]);
    assert_eq!(since("2026-02-28T21:00:01+09:00").await, ["sess-hour"]);

    for bad in ["soon", "7", "d", "7x", "-1d", "1.5d", "7 d", "2026-02-30", "2026-02", "99999999999d", ""] {
        let error = refused(&dispatcher, json!({"query": "heron", "since": bad})).await;
        assert_eq!(error.code, ErrorCode::InvalidInput, "{bad:?}");
        assert!(error.message.contains("`since`"), "{}", error.message);
    }
}

#[tokio::test]
async fn agent_narrows_the_search_to_one_definition() {
    let desk = Desk::with_agents(&[ROBO, MINI]);
    desk.claude_talk("sess-a", "2026-02-27T09:00:00Z", "Feed the heron", "Fed");
    desk.codex_talk("c0de-1", "2026-02-28T09:00:00Z", "Feed the heron", "Fed");
    claude_talk_in(&desk.home.join("mini-logs"), "mini-1", "2026-02-26T09:00:00Z", "Feed the heron", "Fed");
    let dispatcher = desk.dispatcher();

    assert_eq!(ids(&find(&dispatcher, json!({"query": "heron", "agent": "claude"})).await), ["sess-a"]);
    assert_eq!(ids(&find(&dispatcher, json!({"query": "heron", "agent": "codex"})).await), ["c0de-1"]);
    // A user-defined agent that names one of the two formats is searched the same way.
    let mini = find(&dispatcher, json!({"query": "heron", "agent": "mini"})).await;
    assert_eq!(ids(&mini), ["mini-1"]);
    assert_eq!(mini["results"][0]["agent"], "mini");
    // Without `agent`: every definition that has logs.
    assert_eq!(ids(&find(&dispatcher, json!({"query": "heron"})).await), ["c0de-1", "sess-a", "mini-1"]);

    // A definition without a log format cannot be searched.
    let unsupported = refused(&dispatcher, json!({"query": "heron", "agent": "robo"})).await;
    assert_eq!(unsupported.code, ErrorCode::Unsupported);
    assert!(unsupported.message.contains("robo"), "{}", unsupported.message);
    // A name no definition has.
    let unknown = refused(&dispatcher, json!({"query": "heron", "agent": "nonesuch"})).await;
    assert_eq!(unknown.code, ErrorCode::UnknownAgent);
}

#[tokio::test]
async fn no_account_folder_and_no_file_path_is_in_a_result() {
    let desk = Desk::with_agents(&[MINI]);
    desk.claude_talk("sess-a", "2026-02-27T09:00:00Z", "Feed the heron", "Fed");
    desk.codex_talk("c0de-1", "2026-02-28T09:00:00Z", "Feed the heron", "Fed");
    claude_talk_in(&desk.home.join("mini-logs"), "mini-1", "2026-02-26T09:00:00Z", "Feed the heron", "Fed");
    let dispatcher = desk.dispatcher();

    for caller in [cli(), viewer()] {
        let result = dispatcher.call(&caller, "find_conversations", json!({"query": "heron"})).await.unwrap();
        assert_eq!(ids(&result).len(), 3);
        let shown = result.to_string();
        let home = desk.home.to_string_lossy().into_owned();
        let scratch = desk.scratch.root.to_string_lossy().into_owned();
        for part in [
            home.as_str(),
            scratch.as_str(),
            ".claude",
            ".codex",
            "projects",
            "sessions",
            "mini-logs",
            "-work-",
            "rollout",
            ".jsonl",
        ] {
            assert!(!shown.contains(part), "{part} in {shown}");
        }
        // `folder` is where the conversation ran, as the log says.
        let folders: Vec<&str> =
            result["results"].as_array().unwrap().iter().map(|row| row["folder"].as_str().unwrap()).collect();
        assert_eq!(folders, ["/work/c0de-1", "/work/sess-a", "/work/mini-1"]);
    }
}

#[tokio::test]
async fn what_leaves_the_computer_is_redacted_and_a_redacted_secret_cannot_be_searched_for() {
    let desk = Desk::new();
    let padding = "p".repeat(300);
    desk.claude_talk(
        "sess-a",
        "2026-02-27T09:00:00Z",
        &format!("Deploy with API_KEY=sk-fake-abcdef123456 and then {padding}"),
        &format!("{padding} I used the key sk-fake-abcdef123456 for the deploy"),
    );
    let dispatcher = desk.dispatcher();

    // Inside: as the log has it.
    let inside = find(&dispatcher, json!({"query": "deploy"})).await;
    assert!(inside["results"][0]["first_prompt"].as_str().unwrap().contains("sk-fake-abcdef123456"));
    assert_eq!(ids(&find(&dispatcher, json!({"query": "sk-fake-abcdef"})).await), ["sess-a"]);

    // Outside: redacted, also where the cut would have split the secret.
    let outside =
        dispatcher.call(&viewer(), "find_conversations", json!({"query": "for the deploy"})).await.unwrap();
    assert_eq!(ids(&outside), ["sess-a"]);
    let shown = outside.to_string();
    assert!(!shown.contains("abcdef") && !shown.contains("123456"), "{shown}");
    assert!(
        outside["results"][0]["first_prompt"].as_str().unwrap().starts_with("Deploy with API_KEY=[redacted]")
    );
    assert!(outside["results"][0]["snippet"].as_str().unwrap().contains("I used the key [redacted] for"));

    // A search cannot be used to probe for what is redacted.
    for probe in ["sk-fake-abcdef", "abcdef123456", "sk-fake-a"] {
        let result = dispatcher.call(&viewer(), "find_conversations", json!({"query": probe})).await.unwrap();
        assert!(ids(&result).is_empty(), "{probe}");
    }
}

#[tokio::test]
async fn hiding_does_not_apply_to_past_conversations() {
    let desk = Desk::new();
    desk.claude_talk("sess-a", "2026-02-27T09:00:00Z", "Feed the heron", "Fed");
    // A running session in the same folder is hidden: the past conversation is still found.
    let address = desk.engine.add_terminal(json!({
        "name": "sess-a", "cwd": "/work/sess-a",
        "foreground": {"name": "claude", "argv": ["claude"], "cwd": "/work/sess-a", "pid": 7}
    }));
    desk.store.set_mark(Mark::Hidden, &address).unwrap();
    desk.store.set_mark(Mark::Hidden, "sess-a").unwrap();
    let dispatcher = desk.dispatcher();

    for caller in [viewer(), cli()] {
        let result = dispatcher.call(&caller, "find_conversations", json!({"query": "heron"})).await.unwrap();
        assert_eq!(ids(&result), ["sess-a"], "{}", caller.name());
    }
}

fn mb_row(session: &str, updated: &str) -> Value {
    json!({"host": "mb", "agent": "claude", "session_id": session, "folder": "/mb/work",
        "started_at": updated, "updated_at": updated, "first_prompt": "Feed the heron on mb", "snippet": "the heron on mb"})
}

fn mb_answer(rows: &[Value]) -> Value {
    json!({"results": rows, "hosts": [{"host": "mb", "ok": true, "count": rows.len()}]})
}

#[tokio::test]
async fn every_computer_is_asked_and_one_that_fails_is_listed_while_the_rest_comes() {
    let desk = Desk::new();
    desk.claude_talk("sess-a", "2026-02-27T09:00:00Z", "Feed the heron", "Fed");
    desk.codex_talk("c0de-1", "2026-02-25T09:00:00Z", "Feed the heron", "Fed");
    let fleet = desk.fleet();
    fleet.says(
        "mb",
        "find_conversations",
        mb_answer(&[mb_row("mb-new", "2026-02-28T09:00:00Z"), mb_row("mb-old", "2026-02-26T09:00:00Z")]),
    );
    // `air` has no answer set: it is not reachable.
    let dispatcher = desk.dispatcher_over(fleet.clone());

    let result =
        find(&dispatcher, json!({"query": "heron", "since": "30d", "agent": "claude", "limit": 3})).await;
    // Merged newest first across computers.
    assert_eq!(ids(&result), ["mb-new", "sess-a", "mb-old"]);
    assert_eq!(
        result["hosts"],
        json!([
            {"host": HOST, "ok": true, "count": 1},
            {"host": "mb", "ok": true, "count": 2},
            {"host": "air", "ok": false}
        ])
    );
    assert_eq!(result["results"][0], mb_row("mb-new", "2026-02-28T09:00:00Z"));

    // Each other computer was asked once, for itself, with the same search;
    // `since` goes as a time so that every computer means the same moment.
    let handed = fleet.handed();
    assert_eq!(handed.iter().map(|call| call.host.as_str()).collect::<Vec<_>>(), ["mb", "air"]);
    for call in &handed {
        assert_eq!((call.tool.as_str(), call.caller.as_str()), ("find_conversations", "cli"));
        assert_eq!(
            call.input,
            json!({"query": "heron", "host": call.host, "agent": "claude", "limit": 3,
                "since": "2026-01-30T10:00:00Z"})
        );
    }

    // The limit holds across computers, and `count` says how many of a computer's are in the answer.
    let two = find(&dispatcher, json!({"query": "heron", "limit": 2})).await;
    assert_eq!(ids(&two), ["mb-new", "sess-a"]);
    assert_eq!(two["hosts"][0], json!({"host": HOST, "ok": true, "count": 1}));
    assert_eq!(two["hosts"][1], json!({"host": "mb", "ok": true, "count": 1}));

    // One computer alone, its name typed in another letter case: this
    // computer searches itself, and another is asked under the name it is
    // known by.
    let asked_before = fleet.handed().len();
    let here = find(&dispatcher, json!({"query": "heron", "host": HOST.to_uppercase()})).await;
    assert_eq!(here, find(&dispatcher, json!({"query": "heron", "host": HOST})).await);
    assert_eq!(here["hosts"], json!([{"host": HOST, "ok": true, "count": 2}]));
    assert_eq!(fleet.handed().len(), asked_before, "nobody else was asked");
    let there = find(&dispatcher, json!({"query": "heron", "host": "MB"})).await;
    assert_eq!(there["hosts"][0]["host"], "mb");
    let handed = fleet.handed().pop().unwrap();
    assert_eq!((handed.host.as_str(), &handed.input["host"]), ("mb", &json!("mb")));
}

#[tokio::test]
async fn a_log_folder_that_cannot_be_read_is_passed_over_and_the_computer_says_it_is_partial() {
    let desk = Desk::new();
    // Something that is no folder stands where the Claude logs should be.
    fs::create_dir_all(desk.home.join(".claude")).unwrap();
    fs::write(desk.claude_dir(), "not a folder").unwrap();
    desk.codex_talk("c0de-1", "2026-02-25T09:00:00Z", "Feed the heron", "Fed");
    let dispatcher = desk.dispatcher();

    let result = find(&dispatcher, json!({"query": "heron"})).await;
    assert_eq!(ids(&result), ["c0de-1"]);
    assert_eq!(result["hosts"], json!([{"host": HOST, "ok": true, "count": 1, "partial": true}]));
    let said = result.to_string();
    assert!(!said.contains(desk.home.to_string_lossy().as_ref()) && !said.contains(".claude"), "{said}");

    // Asked for the agent whose logs can be read, the unreadable log folder of the other one does not matter.
    let codex = find(&dispatcher, json!({"query": "heron", "agent": "codex"})).await;
    assert_eq!(ids(&codex), ["c0de-1"]);
    assert_eq!(codex["hosts"], json!([{"host": HOST, "ok": true, "count": 1}]));
}

#[tokio::test]
async fn this_computer_failing_does_not_fail_the_search_but_every_computer_failing_does() {
    let desk = Desk::new();
    // Something that is no folder stands where the logs of each agent should be.
    fs::create_dir_all(desk.home.join(".claude")).unwrap();
    fs::write(desk.claude_dir(), "not a folder").unwrap();
    fs::create_dir_all(desk.home.join(".codex")).unwrap();
    fs::write(desk.codex_dir(), "not a folder either").unwrap();
    let fleet = desk.fleet();
    fleet.says("mb", "find_conversations", mb_answer(&[mb_row("mb-new", "2026-02-28T09:00:00Z")]));
    let dispatcher = desk.dispatcher_over(fleet.clone());

    let result = find(&dispatcher, json!({"query": "heron"})).await;
    assert_eq!(ids(&result), ["mb-new"]);
    assert_eq!(
        result["hosts"],
        json!([{"host": HOST, "ok": false}, {"host": "mb", "ok": true, "count": 1}, {"host": "air", "ok": false}])
    );

    // Now `mb` fails as well: nobody could search.
    fleet.answer("mb", "find_conversations", Answer::Says(Err(unavailable("mb"))));
    let failed = refused(&dispatcher, json!({"query": "heron"})).await;
    assert_eq!(failed.code, ErrorCode::SearchFailed);
    let said = failed.to_json().to_string();
    assert!(!said.contains(desk.home.to_string_lossy().as_ref()) && !said.contains(".claude"), "{said}");

    // One computer alone: its failure is the failure of the search.
    let alone = desk.dispatcher();
    assert_eq!(refused(&alone, json!({"query": "heron"})).await.code, ErrorCode::SearchFailed);
    // Asked for one agent whose logs cannot be read, it is the one source there is: a failure too.
    assert_eq!(
        refused(&alone, json!({"query": "heron", "agent": "codex"})).await.code,
        ErrorCode::SearchFailed
    );
}

#[tokio::test]
async fn an_answer_that_is_no_search_result_counts_as_that_computer_failing() {
    let desk = Desk::new();
    desk.claude_talk("sess-a", "2026-02-27T09:00:00Z", "Feed the heron", "Fed");
    let fleet = desk.fleet();
    let dispatcher = desk.dispatcher_over(fleet.clone());
    let failed_line = json!({"host": "mb", "ok": false});

    for odd in [
        json!("fine"),
        json!({"results": "many"}),
        json!({"hosts": [{"host": "mb", "ok": true, "count": 0}]}),
        json!({"results": [mb_row("mb-x", "2026-02-28T09:00:00Z"), "loose"], "hosts": []}),
        // It says itself that it failed.
        json!({"results": [], "hosts": [{"host": "mb", "ok": false}]}),
    ] {
        fleet.says("mb", "find_conversations", odd.clone());
        let result = find(&dispatcher, json!({"query": "heron"})).await;
        assert_eq!(ids(&result), ["sess-a"], "{odd}");
        assert_eq!(result["hosts"][1], failed_line, "{odd}");
    }

    // A row is listed under the name this computer knows the other one by.
    let mut renamed = mb_row("mb-x", "2026-02-28T09:00:00Z");
    renamed["host"] = json!("localhost");
    fleet.says(
        "mb",
        "find_conversations",
        json!({"results": [renamed], "hosts": [{"host": "localhost", "ok": true}]}),
    );
    let result = find(&dispatcher, json!({"query": "heron"})).await;
    assert_eq!(result["results"][0]["host"], "mb");
    assert_eq!(result["hosts"][1], json!({"host": "mb", "ok": true, "count": 1}));

    // Its rows are sorted in with the others, and what it says about being cut short is passed on.
    let rows: Vec<Value> =
        (10..20).map(|day| mb_row(&format!("mb-{day}"), &format!("2026-02-{day}T09:00:00Z"))).collect();
    fleet.says(
        "mb",
        "find_conversations",
        json!({"results": rows, "hosts": [{"host": "mb", "ok": true, "count": 10, "partial": true}]}),
    );
    let result = find(&dispatcher, json!({"query": "heron", "limit": 2})).await;
    assert_eq!(ids(&result), ["sess-a", "mb-19"]);
    assert_eq!(result["hosts"][1], json!({"host": "mb", "ok": true, "count": 1, "partial": true}));
}

#[tokio::test(start_paused = true)]
async fn a_computer_that_does_not_answer_in_time_is_listed_as_failed() {
    let desk = Desk::new();
    desk.claude_talk("sess-a", "2026-02-27T09:00:00Z", "Feed the heron", "Fed");
    let fleet = desk.fleet();
    fleet.answer("mb", "find_conversations", Answer::Silent);
    let dispatcher = desk.dispatcher_over(fleet.clone());

    let result = find(&dispatcher, json!({"query": "heron"})).await;
    assert_eq!(ids(&result), ["sess-a"]);
    assert_eq!(
        result["hosts"],
        json!([{"host": HOST, "ok": true, "count": 1}, {"host": "mb", "ok": false}, {"host": "air", "ok": false}])
    );
}

#[tokio::test]
async fn host_asks_one_computer_only() {
    let desk = Desk::new();
    desk.claude_talk("sess-a", "2026-02-27T09:00:00Z", "Feed the heron", "Fed");
    let fleet = desk.fleet();
    fleet.says("mb", "find_conversations", mb_answer(&[mb_row("mb-new", "2026-02-28T09:00:00Z")]));
    let dispatcher = desk.dispatcher_over(fleet.clone());

    // This computer: nobody else is asked.
    let here = find(&dispatcher, json!({"query": "heron", "host": HOST})).await;
    assert_eq!(ids(&here), ["sess-a"]);
    assert_eq!(here["hosts"], json!([{"host": HOST, "ok": true, "count": 1}]));
    assert!(fleet.handed().is_empty());

    // Another computer: the call is handed over as it came and its answer is the answer.
    let there = find(&dispatcher, json!({"query": "heron", "host": "mb", "since": "7d", "limit": 4})).await;
    assert_eq!(there, mb_answer(&[mb_row("mb-new", "2026-02-28T09:00:00Z")]));
    assert_eq!(fleet.handed().len(), 1);
    assert_eq!(
        fleet.handed()[0].input,
        json!({"query": "heron", "host": "mb", "since": "2026-02-22T10:00:00Z", "limit": 4})
    );

    // One that cannot be reached, and a name nobody has.
    let asleep = refused(&dispatcher, json!({"query": "heron", "host": "air"})).await;
    assert_eq!(asleep.code, ErrorCode::HostUnavailable);
    let nowhere = refused(&dispatcher, json!({"query": "heron", "host": "nowhere"})).await;
    assert_eq!(nowhere.code, ErrorCode::HostUnknown);
}

#[tokio::test]
async fn a_search_that_runs_out_of_time_gives_what_it_has_and_says_it_is_partial() {
    let desk = Desk::new();
    // Much to read: a search of one millisecond cannot get through it.
    let filler = "lorem ipsum dolor sit amet ".repeat(40);
    let mut lines = vec![claude_user("2026-02-27T09:00:00Z", "sess-big", "/work/big", "Start the long job")];
    for number in 0..15_000 {
        lines.push(claude_reply(
            "2026-02-27T09:00:01Z",
            "sess-big",
            "/work/big",
            &format!("{filler}{number}"),
        ));
    }
    lines.push(claude_reply("2026-02-27T09:30:00Z", "sess-big", "/work/big", "The long job found a tapir"));
    write_log(&desk.claude_dir().join("-work-big/sess-big.jsonl"), &lines, "2026-02-27T09:30:01Z");

    let hurried = desk.dispatcher_with(desk.setup().search_time(Duration::from_millis(1)));
    let result = find(&hurried, json!({"query": "tapir"})).await;
    assert_eq!(
        result,
        json!({"results": [], "hosts": [{"host": HOST, "ok": true, "count": 0, "partial": true}]})
    );

    // With time enough the same search is complete and says nothing of the kind.
    let patient = desk.dispatcher();
    let result = find(&patient, json!({"query": "tapir"})).await;
    assert_eq!(ids(&result), ["sess-big"]);
    assert_eq!(result["hosts"], json!([{"host": HOST, "ok": true, "count": 1}]));
}

#[tokio::test]
async fn without_a_home_folder_only_definitions_with_a_full_path_can_be_searched() {
    let desk = Desk::with_agents(&[MINI]);
    desk.claude_talk("sess-a", "2026-02-27T09:00:00Z", "Feed the heron", "Fed");
    claude_talk_in(&desk.home.join("mini-logs"), "mini-1", "2026-02-26T09:00:00Z", "Feed the heron", "Fed");
    // The tools as they come without a setup: no home folder is known.
    let bare = Dispatcher::new(desk.context.clone(), ToolSet::new(search::tools()).unwrap());

    let failed = refused(&bare, json!({"query": "heron"})).await;
    assert_eq!(failed.code, ErrorCode::SearchFailed);
    assert_eq!(ids(&find(&bare, json!({"query": "heron", "agent": "mini"})).await), ["mini-1"]);
    // With the home folder passed in, `~` is that folder.
    let set_up = Dispatcher::new(
        desk.context.clone(),
        ToolSet::new(search::tools_with(Setup::new().home(&desk.home))).unwrap(),
    );
    assert_eq!(ids(&find(&set_up, json!({"query": "heron"})).await), ["sess-a", "mini-1"]);
}

#[tokio::test]
async fn the_history_names_the_tool_and_the_computer_but_not_what_was_searched_for() {
    let desk = Desk::new();
    desk.claude_talk("sess-a", "2026-02-27T09:00:00Z", "Feed the heron", "Fed");
    let dispatcher = desk.dispatcher();
    find(&dispatcher, json!({"query": "heron", "host": HOST})).await;
    let history = desk.history_file();
    assert!(history.contains("\"tool\":\"find_conversations\"") && history.contains(HOST), "{history}");
    assert!(!history.contains("heron") && !history.contains("sess-a"), "{history}");
}

#[tokio::test]
async fn both_tools_are_read_tools_every_level_sees() {
    let desk = Desk::new();
    let dispatcher = desk.dispatcher();
    let listed = dispatcher.tool_list(&viewer());
    let names: Vec<&str> = listed.iter().map(|tool| tool.name).collect();
    assert_eq!(names, ["find_conversations", "accounts"]);
    let find = &listed[0].input_schema;
    assert_eq!(find["required"], json!(["query"]));
    assert_eq!(find["properties"]["query"]["minLength"], 1);
    assert_eq!(find["properties"]["query"]["maxLength"], 200);
    assert_eq!(find["properties"]["limit"]["minimum"], 1);
    assert_eq!(find["properties"]["limit"]["maximum"], 100);
    let mut keys: Vec<&str> = find["properties"].as_object().unwrap().keys().map(String::as_str).collect();
    keys.sort_unstable();
    assert_eq!(keys, ["agent", "host", "limit", "query", "since"]);
    let accounts = &listed[1].input_schema;
    assert_eq!(accounts["properties"].as_object().unwrap().keys().collect::<Vec<_>>(), ["host"]);
    // The module's own list is what the built-in set holds.
    assert_eq!(search::tools().iter().map(|tool| tool.name()).collect::<Vec<_>>(), names);
}
