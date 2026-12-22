#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
//! The one thing the call history keeps of why a call failed: the engine's
//! own word for its refusal (`data.kind`), never its sentence. Where the word
//! comes from, which shape it must have, that no caller is ever sent it
//! inside an error, and who sees it in the `history` tool.

mod common;

use common::{Bench, app, cli, viewer};
use serde_json::{Value, json};
use tenawa_core::ErrorCode;
use tenawa_engine::{EngineError, Refusal};
use tenawa_store::{HistoryEntry, Mark};

const SENTENCE: &str = "t1 is working, not idle: zebra-quartz-77";

fn refusal(kind: Option<&str>) -> EngineError {
    EngineError::Refused(Refusal {
        code: -32000,
        kind: kind.map(str::to_string),
        message: SENTENCE.to_string(),
        hint: None,
        raw: json!({}),
    })
}

/// A shell session and a `look` at it that the engine refuses with `kind`.
async fn refused_look(bench: &Bench, caller: &tenawa_tools::Caller, kind: Option<&str>) -> (String, Value) {
    let address = bench.shell("box");
    bench.engine.fail_next("terminal.read", refusal(kind));
    let error = bench.call(caller, "look", json!({"id": address})).await.unwrap_err();
    (address, error.to_json())
}

fn kinds(lines: &[HistoryEntry]) -> Vec<Option<&str>> {
    lines.iter().map(|line| line.kind.as_deref()).collect()
}

#[tokio::test]
async fn the_word_of_the_engine_reaches_the_line_of_the_failed_call_and_its_sentence_does_not() {
    let bench = Bench::new();
    let (address, _) = refused_look(&bench, &cli(), Some("status_mismatch")).await;
    let line = bench.last_line();
    assert_eq!(
        (line.ok, line.error, line.kind.as_deref()),
        (false, Some(ErrorCode::EngineError), Some("status_mismatch"))
    );
    assert_eq!(line.session.as_deref(), Some(address.as_str()));
    // The file holds the word and nothing of what the engine said.
    let file = bench.history_file();
    assert!(file.contains("\"kind\":\"status_mismatch\""), "{file}");
    assert!(!file.contains("zebra") && !file.contains("not idle"), "{file}");
}

#[tokio::test]
async fn a_word_that_has_not_the_shape_of_one_is_not_kept() {
    let long = "x".repeat(41);
    for bad in ["Has Space", "UPPER", "with-dash", "", long.as_str(), "t1 is working, not idle", "ünï"] {
        let bench = Bench::new();
        refused_look(&bench, &cli(), Some(bad)).await;
        let line = bench.last_line();
        assert_eq!((line.error, line.kind.as_deref()), (Some(ErrorCode::EngineError), None), "{bad:?}");
        assert!(!bench.history_file().contains("\"kind\""), "{bad:?}: {}", bench.history_file());
    }
    // A word of 40 characters is kept; so is the engine's own `not_found`.
    let bench = Bench::new();
    let forty = "x".repeat(40);
    refused_look(&bench, &cli(), Some(&forty)).await;
    assert_eq!(bench.last_line().kind.as_deref(), Some(forty.as_str()));
}

#[tokio::test]
async fn a_call_that_failed_without_a_word_or_succeeded_has_no_kind() {
    let bench = Bench::new();
    // The engine gave no word.
    refused_look(&bench, &cli(), None).await;
    assert_eq!(bench.last_line().kind, None);
    // A failure of tenawa's own side: no engine, no word.
    let missing = bench.call(&cli(), "fly_away", json!({})).await.unwrap_err();
    assert_eq!(missing.code, ErrorCode::InvalidInput);
    assert_eq!(bench.last_line().kind, None);
    // A call that worked.
    let address = bench.shell("ok");
    bench.call(&cli(), "look", json!({"id": address})).await.unwrap();
    let line = bench.last_line();
    assert!(line.ok);
    assert_eq!(line.kind, None);
    assert!(!bench.history_file().lines().last().unwrap().contains("\"kind\":"));
}

/// No caller is sent the word: the error object an inside caller and an
/// outside caller get is `{error, message}` and nothing more.
#[tokio::test]
async fn the_word_is_in_no_error_object_a_caller_gets() {
    for caller in [cli(), app(), viewer()] {
        let bench = Bench::new();
        let (_, error) = refused_look(&bench, &caller, Some("status_mismatch")).await;
        let mut keys: Vec<&str> = error.as_object().unwrap().keys().map(String::as_str).collect();
        keys.sort_unstable();
        assert_eq!(keys, ["error", "message"], "{error}");
        assert!(!error.to_string().contains("status_mismatch"), "{error}");
        // And it was kept all the same.
        assert_eq!(bench.last_line().kind.as_deref(), Some("status_mismatch"));
    }
}

#[tokio::test]
async fn the_history_tool_shows_the_word_to_whoever_sees_the_line() {
    let bench = Bench::new();
    refused_look(&bench, &app(), Some("status_mismatch")).await;
    for caller in [cli(), app()] {
        let answer = bench.call(&caller, "history", json!({})).await.unwrap();
        let lines = answer["entries"].as_array().unwrap();
        let failed = lines.iter().find(|line| line["tool"] == "look").unwrap();
        assert_eq!(failed["kind"], "status_mismatch");
        assert!(!answer.to_string().contains("zebra"), "{answer}");
        // The lines that have no word say nothing of one.
        assert!(lines.iter().filter(|line| line["tool"] != "look").all(|line| line.get("kind").is_none()));
    }
}

/// A call that concerned a session that is hidden now is no line to an outside
/// caller, and so its word is not either; an inside caller sees both.
#[tokio::test]
async fn an_outside_caller_gets_neither_the_line_nor_the_word_of_a_call_about_a_hidden_session() {
    let bench = Bench::new();
    let (address, _) = refused_look(&bench, &app(), Some("secretive_word")).await;
    bench.store.set_mark(Mark::Hidden, &address).unwrap();

    for caller in [app(), viewer()] {
        let answer = bench.call(&caller, "history", json!({})).await.unwrap();
        let text = answer.to_string();
        assert!(!text.contains("secretive_word") && !text.contains(&address), "{text}");
        assert!(answer["entries"].as_array().unwrap().iter().all(|line| line["tool"] != "look"), "{text}");
    }
    let inside = bench.call(&cli(), "history", json!({})).await.unwrap();
    let lines = inside["entries"].as_array().unwrap();
    assert!(lines.iter().any(|line| line["tool"] == "look" && line["kind"] == "secretive_word"), "{inside}");
}

/// The new field changes nothing about which lines are kept back: the same
/// lines with and without a word are hidden and shown alike.
#[tokio::test]
async fn a_word_in_a_line_changes_nothing_about_which_lines_are_kept_back() {
    let bench = Bench::new();
    let hidden = bench.shell("secret");
    let shown = bench.shell("shown");
    bench.store.set_mark(Mark::Hidden, &hidden).unwrap();
    let mut second = 0;
    let mut put = |session: &str, kind: Option<&str>| {
        second += 1;
        let at = common::at(&format!("2026-03-01T10:00:{second:02}Z"));
        bench
            .store
            .append_history(&HistoryEntry {
                at,
                caller: "bot".to_string(),
                caller_kind: tenawa_core::CallerKind::Connection,
                tool: "say".to_string(),
                host: None,
                session: Some(session.to_string()),
                ok: kind.is_none(),
                error: kind.map(|_| ErrorCode::EngineError),
                ms: 1,
                kind: kind.map(str::to_string),
            })
            .unwrap();
    };
    for kind in [None, Some("blocked")] {
        put(&hidden, kind);
        put(&shown, kind);
    }
    let answer = bench.call(&app(), "history", json!({"limit": 100})).await.unwrap();
    let lines: Vec<&Value> =
        answer["entries"].as_array().unwrap().iter().filter(|line| line["tool"] == "say").collect();
    assert_eq!(lines.len(), 2, "{answer}");
    assert!(lines.iter().all(|line| line["session"] == json!(shown)), "{answer}");
    let words: Vec<Option<&str>> = lines.iter().map(|line| line["kind"].as_str()).collect();
    assert_eq!(words.iter().filter(|word| word.is_some()).count(), 1);
    // The stored lines carry what was written, the hidden one's word included.
    let stored = bench.history();
    assert_eq!(kinds(&stored).iter().filter(|word| word.is_some()).count(), 2);
}
