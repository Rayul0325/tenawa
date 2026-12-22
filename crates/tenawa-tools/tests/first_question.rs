#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
//! The first question of an agent that reports no status, told by its
//! screen: what reaches the callers, what is never read, how many screens a
//! call reads, and what is kept between two calls.
//!
//! The screens here are cut down to the lines of the question (the
//! definition of the built-in agent `codex` is what is asked).

mod common;
mod deliver_support;

use common::{app, cli, screen_token};
use deliver_support::{Desk, settle, soon};
use serde_json::{Value, json};
use std::time::Duration;
use tenawa_core::ErrorCode;
use tenawa_store::Mark;
use tenawa_tools::first_question::{QUESTIONS_BUDGET, QUESTIONS_PER_CALL};

/// The first question of `codex` in a folder it does not trust yet.
const TRUST: &str = "Folder access\n/work/example\n\nTrust this folder? Codex can read, edit, and run files here.\n\n› 1. Trust and continue\n  2. Back to Agent Command Center\n";
/// What the same program shows when it has been answered.
const PROMPT: &str =
    "OpenAI Codex\n/work/example\n\n› Ask Codex to do anything\n  ← for agents · ? for shortcuts\n";

fn reads(desk: &Desk) -> usize {
    desk.engine.calls_of("terminal.read").len()
}

/// A terminal running the built-in agent `codex` that reports no status.
fn codex(desk: &Desk, name: &str, screen: &str) -> String {
    let address = desk.engine.add_terminal(json!({
        "name": name, "cwd": format!("/work/{name}"),
        "foreground": {"name": "codex", "argv": ["codex"], "cwd": format!("/work/{name}"), "pid": 7}
    }));
    desk.engine.set_screen(&address, screen);
    address
}

async fn rows(desk: &Desk, caller: &tenawa_tools::Caller) -> Vec<Value> {
    let answer = desk.call(caller, "overview", json!({"scope": "all"})).await.unwrap();
    answer["sessions"].as_array().unwrap().clone()
}

fn row_of<'a>(rows: &'a [Value], id: &str) -> Option<&'a Value> {
    rows.iter().find(|row| row["id"] == json!(id))
}

#[tokio::test]
async fn a_first_question_on_the_screen_is_a_wait_for_every_caller() {
    let desk = Desk::new();
    let id = codex(&desk, "api", TRUST);
    for caller in [cli(), app()] {
        let all = rows(&desk, &caller).await;
        let row = row_of(&all, &id).unwrap();
        assert_eq!((row["state"].as_str(), row["wait_kind"].as_str()), (Some("blocked"), Some("permission")));
        assert_eq!(row["msg"], "", "no screen text on the row");
        // The inside mark is nobody's field.
        assert!(row.get("told_by_screen").is_none(), "{row}");
    }
    // `look` shows the row, with the screen it was told by.
    let looked = desk.call(&app(), "look", json!({"id": id})).await.unwrap();
    assert_eq!(
        (looked["state"].as_str(), looked["wait_kind"].as_str()),
        (Some("blocked"), Some("permission"))
    );
    // `my_turn` counts it, as it counts any wait.
    let turn = desk.call(&app(), "my_turn", json!({})).await.unwrap();
    assert!(turn.to_string().contains(&id), "{turn}");
    // And `say` is refused as it is for a wait the agent reported.
    let said = desk.call(&cli(), "say", json!({"id": id, "text": "y"})).await;
    assert_eq!(said.unwrap_err().code, ErrorCode::NeedsAnswer);
    assert!(desk.acts().is_empty(), "nothing was sent: {:?}", desk.acts());
}

#[tokio::test]
async fn the_wait_ends_when_the_question_is_gone_and_the_row_is_unknown_again() {
    let desk = Desk::new();
    let id = codex(&desk, "api", TRUST);
    assert_eq!(row_of(&rows(&desk, &cli()).await, &id).unwrap()["state"], "blocked");
    desk.engine.set_screen(&id, PROMPT);
    let all = rows(&desk, &cli()).await;
    let row = row_of(&all, &id).unwrap();
    assert_eq!((row["state"].as_str(), row["wait_kind"].clone()), (Some("unknown"), Value::Null));
    // `say` is possible again; `press` answered the question.
    assert_eq!(desk.call(&cli(), "say", json!({"id": id, "text": "hello"})).await.unwrap()["ok"], true);
}

#[tokio::test]
async fn a_state_the_agent_reported_always_wins_and_its_screen_is_not_read() {
    let desk = Desk::new();
    for state in ["idle", "working", "done"] {
        let id = codex(&desk, state, TRUST);
        desk.engine.set_status(&id, Some(json!({"state": state})));
    }
    let all = rows(&desk, &cli()).await;
    let states: Vec<&str> = all.iter().map(|row| row["state"].as_str().unwrap()).collect();
    assert_eq!(states, ["idle", "working", "done"]);
    assert_eq!(reads(&desk), 0, "only an `unknown` row is ever read");
    // A bare shell and an agent without questions are not read either.
    let shell = desk.shell("sh");
    desk.engine.set_screen(&shell, TRUST);
    let claude = desk.agent("claude", None);
    desk.engine.set_screen(&claude, TRUST);
    let all = rows(&desk, &cli()).await;
    assert_eq!(row_of(&all, &shell).unwrap()["state"], "none");
    assert_eq!(row_of(&all, &claude).unwrap()["state"], "unknown");
    assert_eq!(reads(&desk), 0);
}

#[tokio::test]
async fn an_ordinary_screen_is_no_question() {
    let desk = Desk::new();
    let id = codex(&desk, "api", PROMPT);
    let all = rows(&desk, &cli()).await;
    assert_eq!(row_of(&all, &id).unwrap()["state"], "unknown");
    assert_eq!(reads(&desk), 1, "it was looked at, once");
}

#[tokio::test]
async fn the_screen_of_a_hidden_session_is_never_read_and_nothing_of_it_shows() {
    let desk = Desk::new();
    let shown = codex(&desk, "shown", TRUST);
    let secret = codex(&desk, "secretproject", TRUST);
    desk.store.set_mark(Mark::Hidden, &secret).unwrap();

    // An inside caller sees the hidden row as it is: unknown, hidden.
    let all = rows(&desk, &cli()).await;
    assert_eq!(row_of(&all, &shown).unwrap()["state"], "blocked");
    let hidden = row_of(&all, &secret).unwrap();
    assert_eq!((hidden["state"].as_str(), hidden["hidden"].as_bool()), (Some("unknown"), Some(true)));
    // An outside caller does not see it at all.
    let outside = rows(&desk, &app()).await;
    assert!(row_of(&outside, &secret).is_none());
    assert!(!serde_json::to_string(&outside).unwrap().contains("secretproject"));
    let reads_of = |address: &str| {
        desk.engine.calls_of("terminal.read").iter().filter(|call| call["terminal"] == json!(address)).count()
    };
    assert_eq!(reads_of(&secret), 0, "not read for either audience, however often it is asked");
    assert_eq!(reads_of(&shown), 2, "and the shown one is read at each call");

    // The same on the paths of the sending tools: the line reads the state.
    let said = desk.call(&cli(), "say", json!({"id": secret, "text": "hello"})).await.unwrap();
    assert_eq!(said["state_after"], "unknown");
    assert_eq!(reads_of(&secret), 0, "`say` read the state of a hidden session without its screen");
    let refused = desk.call(&cli(), "say", json!({"id": shown, "text": "hello"})).await;
    assert_eq!(refused.unwrap_err().code, ErrorCode::NeedsAnswer, "the same call on the shown one");
}

#[tokio::test]
async fn the_state_after_a_sending_is_told_by_the_screen_too() {
    let desk = Desk::new();
    let id = codex(&desk, "api", TRUST);
    let result = desk
        .call(&cli(), "press", json!({"id": id, "keys": ["down"], "screen_token": screen_token(TRUST)}))
        .await;
    assert_eq!(result.unwrap()["state_after"], "blocked", "the question is still on the screen");
    desk.engine.set_screen(&id, PROMPT);
    let result = desk
        .call(&cli(), "press", json!({"id": id, "keys": ["enter"], "screen_token": screen_token(PROMPT)}))
        .await;
    assert_eq!(result.unwrap()["state_after"], "unknown");
}

#[tokio::test]
async fn a_call_reads_at_most_so_many_screens_and_a_session_not_read_keeps_what_was_found() {
    let desk = Desk::new();
    let all: Vec<String> =
        (0..QUESTIONS_PER_CALL + 4).map(|n| codex(&desk, &format!("s{n}"), TRUST)).collect();
    let blocked = |rows: &[Value]| rows.iter().filter(|row| row["state"] == "blocked").count();

    let first = rows(&desk, &cli()).await;
    assert_eq!(reads(&desk), QUESTIONS_PER_CALL, "never more than the cap");
    assert_eq!(blocked(&first), QUESTIONS_PER_CALL, "the rest were not looked at: unknown");

    // The next call reads the ones never read first; the others keep what
    // was found for them, so that no row goes back to unknown for want of a read.
    let second = rows(&desk, &cli()).await;
    assert_eq!(reads(&desk), 2 * QUESTIONS_PER_CALL);
    assert_eq!(blocked(&second), all.len(), "every session is told, whichever of them were read");
    for id in &all {
        assert_eq!(row_of(&second, id).unwrap()["state"], "blocked");
    }

    // One that was answered is read again as soon as its turn comes, and goes back.
    desk.engine.set_screen(&all[0], PROMPT);
    for _ in 0..3 {
        rows(&desk, &cli()).await;
    }
    let last = rows(&desk, &cli()).await;
    assert_eq!(row_of(&last, &all[0]).unwrap()["state"], "unknown");
    assert_eq!(blocked(&last), all.len() - 1);
}

#[tokio::test]
async fn what_is_remembered_is_dropped_when_the_session_reports_a_state_or_is_hidden_or_gone() {
    let desk = Desk::new();
    let id = codex(&desk, "api", TRUST);
    assert_eq!(row_of(&rows(&desk, &cli()).await, &id).unwrap()["state"], "blocked");
    // It reports a state: that state, and nothing is read.
    desk.engine.set_status(&id, Some(json!({"state": "working"})));
    let before = reads(&desk);
    assert_eq!(row_of(&rows(&desk, &cli()).await, &id).unwrap()["state"], "working");
    // It reports nothing again (the status was taken away): it is read afresh,
    // never answered from what was found before it reported.
    desk.engine.set_status(&id, None);
    desk.engine.set_screen(&id, PROMPT);
    assert_eq!(row_of(&rows(&desk, &cli()).await, &id).unwrap()["state"], "unknown");
    assert_eq!(reads(&desk), before + 1);
    // Hidden after it was read: it is not blocked for anybody any more.
    desk.engine.set_screen(&id, TRUST);
    assert_eq!(row_of(&rows(&desk, &cli()).await, &id).unwrap()["state"], "blocked");
    desk.store.set_mark(Mark::Hidden, &id).unwrap();
    assert_eq!(row_of(&rows(&desk, &cli()).await, &id).unwrap()["state"], "unknown");
    desk.store.clear_mark(Mark::Hidden, &id).unwrap();
    // Shown again: not answered from the memory of before it was hidden.
    desk.engine.set_screen(&id, PROMPT);
    assert_eq!(row_of(&rows(&desk, &cli()).await, &id).unwrap()["state"], "unknown");
}

#[tokio::test(start_paused = true)]
async fn a_read_that_takes_longer_than_the_budget_is_given_up_and_keeps_what_was_found() {
    let desk = Desk::new();
    let slow = codex(&desk, "slow", TRUST);
    let all = rows(&desk, &cli()).await;
    assert_eq!(row_of(&all, &slow).unwrap()["state"], "blocked");

    // The engine answers no read from now on. The call is not held up by
    // more than the budget, and what was found is kept.
    let gate = desk.gated.hold("terminal.read", Some(&slow));
    let started = tokio::time::Instant::now();
    let all = rows(&desk, &cli()).await;
    assert!(
        started.elapsed() >= QUESTIONS_BUDGET
            && started.elapsed() < QUESTIONS_BUDGET + Duration::from_secs(1)
    );
    assert_eq!(row_of(&all, &slow).unwrap()["state"], "blocked", "the last result stands");
    gate.open();

    // Never read, and the read is cut: unknown, and the row is still there.
    let never = codex(&desk, "never", TRUST);
    let gate = desk.gated.hold("terminal.read", Some(&never));
    let all = rows(&desk, &cli()).await;
    assert_eq!(row_of(&all, &never).unwrap()["state"], "unknown");
    gate.open();
}

/// When the marks cannot be read nobody can tell what is hidden, so no screen
/// is read: the state after a sending is what the row says, without the screen.
#[tokio::test]
async fn when_the_marks_cannot_be_read_no_screen_is_read_for_the_state_after_a_sending() {
    let desk = Desk::new();
    let id = codex(&desk, "api", PROMPT);
    let gate = desk.gated.hold("terminal.send", Some(&id));
    let said = desk.start(cli(), "say", json!({"id": id, "text": "go"}));
    settle().await;
    assert_eq!(gate.waiting(), 1, "the text is at the engine");
    let before = reads(&desk);
    // The marks go bad while the text is on its way, and the screen asks its question.
    desk.engine.set_screen(&id, TRUST);
    std::fs::write(desk.scratch.dirs().data.join("marks.json"), "{ not the marks").unwrap();
    gate.open();
    let answer = soon(said).await.unwrap();
    assert_eq!(answer["ok"], true, "it was sent");
    assert_eq!(answer["state_after"], "unknown", "the question on the screen was not read");
    assert_eq!(reads(&desk), before, "no screen was read to tell it");
}

/// What is remembered of a session that stops being a candidate is gone, not
/// held back for the day it is one again: a session that was hidden and is
/// shown again is told by its screen when that is read, and the call that
/// does not get to read it (the cap went to sessions never read) says nothing
/// of it, rather than what was found before it was hidden.
#[tokio::test]
async fn a_session_that_was_hidden_is_not_answered_from_what_was_found_before() {
    let desk = Desk::new();
    let id = codex(&desk, "api", TRUST);
    assert_eq!(row_of(&rows(&desk, &cli()).await, &id).unwrap()["state"], "blocked");
    desk.store.set_mark(Mark::Hidden, &id).unwrap();
    assert_eq!(row_of(&rows(&desk, &cli()).await, &id).unwrap()["state"], "unknown");

    // Shown again, and answered meanwhile; the cap goes to sessions never read.
    desk.store.clear_mark(Mark::Hidden, &id).unwrap();
    desk.engine.set_screen(&id, PROMPT);
    for n in 0..QUESTIONS_PER_CALL {
        codex(&desk, &format!("other{n}"), TRUST);
    }
    let all = rows(&desk, &cli()).await;
    assert!(all.iter().filter(|row| row["state"] == "blocked").count() >= QUESTIONS_PER_CALL - 1);
    assert_ne!(row_of(&all, &id).unwrap()["state"], "blocked", "nothing of before it was hidden is said");
}

/// A read that never answers is a try like any other: the session goes to the
/// back of the line and keeps what was found for it, so the call after it
/// reads the others instead of waiting for the same screen again.
#[tokio::test(start_paused = true)]
async fn a_screen_that_never_answers_does_not_keep_the_others_from_being_read() {
    let desk = Desk::new();
    let stuck = codex(&desk, "a-stuck", TRUST);
    let others: Vec<String> = (0..3).map(|n| codex(&desk, &format!("b-other{n}"), TRUST)).collect();
    let all = rows(&desk, &cli()).await;
    assert!(all.iter().all(|row| row["state"] == "blocked"), "all four were read once");

    // The others are answered; the engine stops answering reads of the first.
    for id in &others {
        desk.engine.set_screen(id, PROMPT);
    }
    let gate = desk.gated.hold("terminal.read", Some(&stuck));
    let first = rows(&desk, &cli()).await;
    assert_eq!(row_of(&first, &stuck).unwrap()["state"], "blocked", "what was found stands");
    let second = rows(&desk, &cli()).await;
    assert_eq!(row_of(&second, &stuck).unwrap()["state"], "blocked", "and still does");
    for id in &others {
        assert_eq!(row_of(&second, id).unwrap()["state"], "unknown", "{id} was read on the second call");
    }
    gate.open();
}
