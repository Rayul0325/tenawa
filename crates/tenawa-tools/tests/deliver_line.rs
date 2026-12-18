#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
//! One line per session: `say`, `press`, `stop_turn` and `end_session` for
//! the same session are handled one at a time in the order they arrived,
//! sessions do not wait for each other, and a call reads the session's
//! state, turn and screen when its own turn comes.
//!
//! The engine calls of a test are held back at a gate, so every order here
//! is decided by the test and not by luck.

mod common;
mod deliver_support;

use common::{app, cli, screen_token};
use deliver_support::{Desk, settle, soon};
use serde_json::{Value, json};
use std::time::Duration;
use tenawa_core::engine::LABEL_SEEN;
use tenawa_core::{ErrorCode, ToolError};

fn code(result: &Result<Value, ToolError>) -> ErrorCode {
    result.as_ref().expect_err("the call should fail").code
}

fn sent_texts(desk: &Desk) -> Vec<Value> {
    desk.engine.calls_of("terminal.send").into_iter().map(|call| call["text"].clone()).collect()
}

#[tokio::test]
async fn two_callers_of_one_session_are_lined_up_and_the_later_one_is_refused_when_the_screen_changed() {
    let desk = Desk::new();
    let address = desk.agent("api", Some("idle"));
    desk.engine.set_screen(&address, "prompt>");
    let seen = screen_token("prompt>");
    let gate = desk.gated.hold("terminal.send", Some(&address));

    // Both looked at the same screen and send at the same time.
    let first = desk.start(cli(), "say", json!({"id": address, "text": "first", "screen_token": seen}));
    let second = desk.start(app(), "say", json!({"id": "api", "text": "second", "screen_token": seen}));
    settle().await;
    assert_eq!(gate.waiting(), 1, "the first is at the engine; the second waits in line behind it");
    assert_eq!(desk.engine.calls_of("terminal.read").len(), 1, "the second has not read the screen yet");

    gate.open();
    assert_eq!(soon(first).await.unwrap()["ok"], true);
    let refused = soon(second).await.unwrap_err();
    assert_eq!(refused.code, ErrorCode::ScreenChanged);
    // What came back is the screen after the first caller's text.
    assert_eq!(refused.extra["screen"], "prompt>first");
    assert_eq!(refused.extra["screen_token"], json!(screen_token("prompt>first")));
    assert_eq!(sent_texts(&desk), ["first"], "the later caller's text was not sent");
}

#[tokio::test]
async fn calls_for_one_session_are_handled_one_at_a_time_in_the_order_they_arrived() {
    let desk = Desk::new();
    let address = desk.agent("api", Some("idle"));
    let gate = desk.gated.hold("terminal.send", Some(&address));

    // By id and by name, all four tools: one line.
    let one = desk.start(cli(), "say", json!({"id": address, "text": "one"}));
    let two = desk.start(app(), "say", json!({"id": "api", "text": "two"}));
    // The token of the screen as it will be once both texts are in.
    let after_both = screen_token("one\ntwo");
    let three = desk.start(cli(), "press", json!({"id": "api", "keys": ["y"], "screen_token": after_both}));
    let four = desk.start(app(), "stop_turn", json!({"id": address}));
    let five = desk.start(cli(), "end_session", json!({"id": "api"}));
    settle().await;
    assert_eq!(gate.waiting(), 1, "one call at the engine");
    assert!(desk.acts().is_empty(), "and nothing done yet: {:?}", desk.acts());

    gate.let_through(0);
    settle().await;
    assert_eq!(gate.waiting(), 1, "the next one only now");
    assert_eq!(desk.acts(), ["terminal.send", "terminal.label"]);

    gate.open();
    for call in [one, two, three, four] {
        assert_eq!(soon(call).await.unwrap()["ok"], true);
    }
    assert_eq!(soon(five).await.unwrap()["exit"]["reason"], "killed");
    assert_eq!(sent_texts(&desk), ["one", "two"]);
    assert_eq!(
        desk.acts(),
        [
            "terminal.send",
            "terminal.label",
            "terminal.send",
            "terminal.label",
            "terminal.keys",
            "terminal.label",
            "terminal.interrupt",
            "terminal.label",
            "terminal.kill",
            "terminal.rm"
        ]
    );
}

#[tokio::test]
async fn sessions_do_not_wait_for_each_other() {
    let desk = Desk::new();
    let slow = desk.agent("slow", Some("idle"));
    let other = desk.agent("other", Some("idle"));
    let gate = desk.gated.hold("terminal.send", Some(&slow));

    let held = desk.start(cli(), "say", json!({"id": slow, "text": "takes a while"}));
    settle().await;
    assert_eq!(gate.waiting(), 1);

    let quick = desk.start(app(), "say", json!({"id": other, "text": "right away"}));
    settle().await;
    assert!(quick.is_finished(), "a call for another session does not stand in this line");
    assert_eq!(soon(quick).await.unwrap()["ok"], true);
    assert!(!held.is_finished());

    gate.open();
    assert_eq!(soon(held).await.unwrap()["ok"], true);
    assert_eq!(sent_texts(&desk), ["right away", "takes a while"]);
}

#[tokio::test]
async fn mute_and_keep_alive_do_not_stand_in_the_line() {
    let desk = Desk::new();
    let address = desk.agent("api", Some("idle"));
    let gate = desk.gated.hold("terminal.send", Some(&address));
    let held = desk.start(cli(), "say", json!({"id": address, "text": "takes a while"}));
    settle().await;

    let muted = desk.start(app(), "mute", json!({"id": address, "on": true}));
    let kept = desk.start(app(), "keep_alive", json!({"id": address, "on": true}));
    settle().await;
    assert!(muted.is_finished() && kept.is_finished());
    assert_eq!(soon(muted).await.unwrap()["muted"], true);
    assert_eq!(soon(kept).await.unwrap()["kept"], true);

    gate.open();
    soon(held).await.unwrap();
}

#[tokio::test]
async fn the_state_is_read_when_the_calls_own_turn_comes() {
    let desk = Desk::new();
    let address = desk.agent("api", Some("idle"));
    let gate = desk.gated.hold("terminal.send", Some(&address));

    let first = desk.start(cli(), "say", json!({"id": address, "text": "one"}));
    let second = desk.start(app(), "say", json!({"id": address, "text": "two"}));
    settle().await;
    assert_eq!(gate.waiting(), 1);
    // When the second call arrived the session rested. While it waits, the session starts to ask.
    desk.engine.set_status(&address, Some(json!({"state": "blocked", "kind": "question"})));
    gate.open();

    // The first was already on its way: the engine itself refuses it.
    assert_eq!(code(&soon(first).await), ErrorCode::NeedsAnswer);
    // The second sees it at its own turn and does not even try.
    assert_eq!(code(&soon(second).await), ErrorCode::NeedsAnswer);
    assert_eq!(sent_texts(&desk), ["one"], "only the first call got as far as the engine");
}

#[tokio::test]
async fn the_turn_number_of_the_seen_mark_is_read_when_the_calls_own_turn_comes() {
    let desk = Desk::new();
    let address = desk.agent("api", Some("idle"));
    let gate = desk.gated.hold("terminal.send", Some(&address));

    let first = desk.start(cli(), "say", json!({"id": address, "text": "one"}));
    let second = desk.start(app(), "say", json!({"id": address, "text": "two"}));
    settle().await;
    assert_eq!(gate.waiting(), 1);
    // While the second call waits, the session works through a whole turn.
    desk.engine.set_status(&address, Some(json!({"state": "working"})));
    desk.engine.set_status(&address, Some(json!({"state": "done"})));
    gate.open();

    soon(first).await.unwrap();
    assert_eq!(soon(second).await.unwrap()["seen_marked"], true);
    let marks: Vec<Value> = desk
        .engine
        .calls_of("terminal.label")
        .into_iter()
        .map(|call| call["labels"][LABEL_SEEN].clone())
        .collect();
    assert_eq!(marks, ["0", "1"], "the turn each call found right before it sent");
}

#[tokio::test]
async fn a_session_that_ended_while_a_call_waited_gets_nothing_from_that_call() {
    for (tool, input) in [
        ("say", json!({"text": "two"})),
        ("press", json!({"keys": ["y"], "screen_token": screen_token("")})),
        ("stop_turn", json!({})),
        ("end_session", json!({})),
    ] {
        let desk = Desk::new();
        let address = desk.agent("api", Some("idle"));
        let gate = desk.gated.hold("terminal.send", Some(&address));
        let mut input = input;
        input["id"] = json!(address);

        let first = desk.start(cli(), "say", json!({"id": address, "text": "one"}));
        let waiter = desk.start(app(), tool, input);
        settle().await;
        assert_eq!(gate.waiting(), 1, "{tool}");
        desk.engine.finish(&address, 0);
        gate.open();

        assert_eq!(code(&soon(first).await), ErrorCode::NotRunning, "the engine says so");
        assert_eq!(code(&soon(waiter).await), ErrorCode::NotRunning, "{tool}");
        assert_eq!(desk.acts(), ["terminal.send"], "{tool}: the waiting call asked nothing of the engine");
    }
}

#[tokio::test]
async fn the_second_of_two_end_sessions_finds_the_session_gone() {
    let desk = Desk::new();
    let address = desk.agent("api", Some("working"));
    let gate = desk.gated.hold("terminal.kill", Some(&address));

    let first = desk.start(cli(), "end_session", json!({"id": address}));
    let second = desk.start(app(), "end_session", json!({"id": "api"}));
    settle().await;
    assert_eq!(gate.waiting(), 1);
    gate.open();

    assert_eq!(soon(first).await.unwrap()["ok"], true);
    assert_eq!(code(&soon(second).await), ErrorCode::NotRunning);
    assert_eq!(desk.acts(), ["terminal.kill", "terminal.rm"], "ended once");
}

#[tokio::test]
async fn a_call_that_arrived_later_does_not_overtake_one_that_is_still_finding_its_session() {
    let desk = Desk::new();
    let address = desk.agent("api", Some("idle"));
    let finding = desk.gated.hold("terminal.list", None);

    let first = desk.start(cli(), "say", json!({"id": address, "text": "first"}));
    let second = desk.start(app(), "say", json!({"id": "api", "text": "second"}));
    settle().await;
    assert_eq!(finding.waiting(), 2, "both are looking their session up");

    // The later call finds its session first. The line is free, and still it waits:
    // the earlier call may be about to stand in the same line.
    finding.let_through(1);
    settle().await;
    assert!(sent_texts(&desk).is_empty(), "the later call did not go ahead");
    assert!(!second.is_finished());

    finding.open();
    soon(first).await.unwrap();
    soon(second).await.unwrap();
    assert_eq!(sent_texts(&desk), ["first", "second"]);
}

#[tokio::test]
async fn a_call_handed_to_another_computer_does_not_hold_up_the_calls_after_it() {
    let (desk, fleet) = Desk::with_fleet();
    desk.agent("local-agent", Some("idle"));
    fleet.stop_answering();

    let away = desk.start(cli(), "say", json!({"id": "mb/t1", "text": "to the other computer"}));
    settle().await;
    assert_eq!(fleet.handed().len(), 1);
    assert!(!away.is_finished(), "the other computer has not answered");

    let here = desk.start(app(), "say", json!({"id": "local-agent", "text": "to this one"}));
    settle().await;
    assert!(here.is_finished(), "a call that left for another computer keeps no place here");
    assert_eq!(soon(here).await.unwrap()["ok"], true);
    away.abort();
}

#[tokio::test]
async fn a_call_that_was_refused_or_found_no_session_leaves_the_line_free() {
    let desk = Desk::new();
    let address = desk.agent("api", Some("blocked"));
    let seen = screen_token("");

    let refused = desk.call(&cli(), "say", json!({"id": address, "text": "y"})).await;
    assert_eq!(code(&refused), ErrorCode::NeedsAnswer);
    let nobody = desk.call(&cli(), "say", json!({"id": "nobody", "text": "y"})).await;
    assert_eq!(code(&nobody), ErrorCode::NotFound);
    let stale = json!({"id": address, "keys": ["y"], "screen_token": screen_token("another screen")});
    assert_eq!(code(&desk.call(&cli(), "press", stale).await), ErrorCode::ScreenChanged);

    let next = desk.start(app(), "press", json!({"id": address, "keys": ["y"], "screen_token": seen}));
    settle().await;
    assert!(next.is_finished(), "nobody is left standing in the line");
    assert_eq!(soon(next).await.unwrap()["ok"], true);
}

#[tokio::test(start_paused = true)]
async fn the_four_tools_may_take_ninety_seconds_and_a_call_out_of_time_frees_the_line() {
    for (tool, function, input) in [
        ("say", "terminal.send", json!({"text": "one"})),
        ("press", "terminal.keys", json!({"keys": ["y"], "screen_token": screen_token("")})),
        ("stop_turn", "terminal.interrupt", json!({})),
        ("end_session", "terminal.kill", json!({})),
    ] {
        let desk = Desk::new();
        let address = desk.agent("api", Some("idle"));
        let gate = desk.gated.hold(function, Some(&address));
        let mut input = input;
        input["id"] = json!(address);

        // The engine holds a send back for up to a minute while a person is typing there.
        let slow = desk.start(cli(), tool, input.clone());
        tokio::time::sleep(Duration::from_secs(60)).await;
        assert!(!slow.is_finished(), "{tool} is still waited for after a minute");
        assert_eq!(gate.waiting(), 1);

        let next = desk.start(app(), tool, input);
        tokio::time::sleep(Duration::from_secs(31)).await;
        assert_eq!(code(&soon(slow).await), ErrorCode::Timeout, "{tool} after 90 s");
        settle().await;
        assert_eq!(gate.waiting(), 1, "{tool}: the line is free and the next call is at the engine");

        gate.open();
        assert_eq!(soon(next).await.unwrap()["ok"], true, "{tool}");
    }
}
