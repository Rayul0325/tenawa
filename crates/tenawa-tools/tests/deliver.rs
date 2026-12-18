#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
//! The sending tools (`say`, `press`, `stop_turn`, `end_session`, `mute`,
//! `keep_alive`) over the in-memory engine: the rules in their order, the
//! seen mark, and what a call does and does not ask of the engine.
//!
//! The line every session has is in `deliver_line.rs`.

mod common;
mod deliver_support;

use common::{HOST, app, cli, screen_token};
use deliver_support::{Desk, Handed, OTHER, refused};
use serde_json::{Value, json};
use std::time::Duration;
use tenawa_core::engine::{LABEL_KEPT, LABEL_SEEN};
use tenawa_core::{ErrorCode, ToolError};
use tenawa_engine::EngineError;
use tenawa_store::{HistoryQuery, Mark};
use tenawa_tools::redact::REDACTED;

/// The key names `press` knows besides one-character keys.
const NAMED_KEYS: [&str; 12] = [
    "enter",
    "esc",
    "up",
    "down",
    "left",
    "right",
    "tab",
    "shift+tab",
    "space",
    "backspace",
    "ctrl+c",
    "ctrl+u",
];

fn code(result: &Result<Value, ToolError>) -> ErrorCode {
    result.as_ref().expect_err("the call should fail").code
}

/// The keys of a JSON object, sorted.
fn keys(object: &Value) -> Vec<&str> {
    let mut keys: Vec<&str> = object.as_object().unwrap().keys().map(String::as_str).collect();
    keys.sort_unstable();
    keys
}

fn sends(desk: &Desk) -> Vec<Value> {
    desk.engine.calls_of("terminal.send")
}

/// The state the session's row shows now.
async fn state_of(desk: &Desk, address: &str) -> Value {
    let overview = desk.call(&cli(), "overview", json!({"scope": "all"})).await.unwrap();
    let rows = overview["sessions"].as_array().unwrap();
    rows.iter().find(|row| row["id"] == json!(address)).unwrap()["state"].clone()
}

// ------------------------------------------------------------- the inputs

/// A tool's input schema without the sentences for people.
fn input_of(desk: &Desk, tool: &str) -> Value {
    let listed = desk.dispatcher.tool_list(&cli());
    let mut schema =
        listed.iter().find(|info| info.name == tool).expect("the tool is listed").input_schema.clone();
    for property in schema["properties"].as_object_mut().unwrap().values_mut() {
        property.as_object_mut().unwrap().remove("description");
    }
    schema
}

#[tokio::test]
async fn the_six_tools_declare_their_inputs() {
    let desk = Desk::new();
    let id = json!({"type": "string", "minLength": 1, "maxLength": 200});
    let token = json!({"type": "string", "minLength": 1, "maxLength": 64});
    let flag = json!({"type": "boolean"});
    let object = |properties: Value, required: Value| json!({"type": "object", "properties": properties, "required": required, "additionalProperties": false});

    assert_eq!(
        input_of(&desk, "say"),
        object(
            json!({"id": id, "text": {"type": "string", "minLength": 1, "maxLength": 20000},
                "force": flag, "screen_token": token}),
            json!(["id", "text"])
        )
    );
    assert_eq!(
        input_of(&desk, "press"),
        object(
            json!({"id": id, "screen_token": token, "keys": {"type": "array", "minItems": 1, "maxItems": 20,
                "items": {"type": "string", "maxLength": 16}}}),
            json!(["id", "keys", "screen_token"])
        )
    );
    for tool in ["stop_turn", "end_session"] {
        assert_eq!(input_of(&desk, tool), object(json!({"id": id}), json!(["id"])), "{tool}");
    }
    for tool in ["mute", "keep_alive"] {
        assert_eq!(
            input_of(&desk, tool),
            object(json!({"id": id, "on": flag}), json!(["id", "on"])),
            "{tool}"
        );
    }
}

#[tokio::test]
async fn a_key_the_tool_does_not_declare_is_refused() {
    let desk = Desk::new();
    let address = desk.agent("api", Some("idle"));
    for (tool, input) in [
        ("say", json!({"id": address, "text": "x", "lines": 3})),
        ("press", json!({"id": address, "keys": ["y"], "screen_token": screen_token(""), "force": true})),
        ("stop_turn", json!({"id": address, "force": true})),
        ("end_session", json!({"id": address, "force": true})),
        ("mute", json!({"id": address, "on": true, "minutes": 5})),
        ("keep_alive", json!({"id": address, "on": true, "minutes": 5})),
    ] {
        assert_eq!(code(&desk.call(&cli(), tool, input).await), ErrorCode::InvalidInput, "{tool}");
    }
    assert!(desk.engine.calls().is_empty(), "nothing was asked of the engine");
}

// ------------------------------------------------------- say: the five rules

#[tokio::test]
async fn say_rule_1_a_finished_session_is_not_running() {
    let desk = Desk::new();
    let address = desk.agent("api", Some("idle"));
    desk.engine.finish(&address, 0);

    for id in [address.as_str(), "api"] {
        let result = desk.call(&cli(), "say", json!({"id": id, "text": "hello", "force": true})).await;
        assert_eq!(code(&result), ErrorCode::NotRunning, "{id}");
    }
    assert!(desk.acts().is_empty(), "nothing was sent: {:?}", desk.acts());
    let line = &desk.store.history(&HistoryQuery::newest(1)).unwrap()[0];
    assert_eq!((line.host.as_deref(), line.session.as_deref()), (Some(HOST), Some(address.as_str())));
    assert_eq!(line.error, Some(ErrorCode::NotRunning));
}

#[tokio::test]
async fn say_rule_2_a_waiting_session_needs_an_answer_unless_forced() {
    let desk = Desk::new();
    let address = desk.agent("api", Some("blocked"));
    desk.engine.set_screen(&address, "Allow this? (y/n)");
    let seen = screen_token("Allow this? (y/n)");

    for input in [
        json!({"id": address, "text": "yes please"}),
        json!({"id": address, "text": "yes please", "force": false}),
        json!({"id": address, "text": "yes please", "screen_token": seen}),
        // Rule 2 comes before rule 4: a token of another screen changes nothing.
        json!({"id": address, "text": "yes please", "force": false, "screen_token": "0000000000000000"}),
    ] {
        let result = desk.call(&cli(), "say", input.clone()).await;
        assert_eq!(code(&result), ErrorCode::NeedsAnswer, "{input}");
    }
    assert!(desk.acts().is_empty(), "nothing was sent: {:?}", desk.acts());
}

#[tokio::test]
async fn say_rule_3_forcing_a_waiting_session_needs_the_screen_token() {
    let desk = Desk::new();
    let address = desk.agent("api", Some("blocked"));

    let error =
        desk.call(&cli(), "say", json!({"id": address, "text": "1", "force": true})).await.unwrap_err();
    assert_eq!(error.code, ErrorCode::InvalidInput);
    assert!(error.message.contains("`screen_token`"), "{}", error.message);
    assert!(desk.acts().is_empty(), "nothing was sent: {:?}", desk.acts());
}

#[tokio::test]
async fn say_rule_4_a_token_of_another_screen_sends_nothing_and_brings_the_screen_as_it_is_now() {
    let desk = Desk::new();
    // Not only a waiting session: whenever a token is given, it must be the screen's.
    for (name, state, force) in
        [("waits", "blocked", true), ("rests", "idle", false), ("works", "working", true)]
    {
        let address = desk.agent(name, Some(state));
        desk.engine.set_screen(&address, "line one\nAllow this? (y/n)   \n\n");
        let error = desk
            .call(
                &cli(),
                "say",
                json!({"id": address, "text": "y", "force": force, "screen_token": screen_token("what I saw")}),
            )
            .await
            .unwrap_err();
        assert_eq!(error.code, ErrorCode::ScreenChanged, "{name}");
        assert_eq!(error.extra["screen"], "line one\nAllow this? (y/n)", "{name}");
        assert_eq!(error.extra["screen_token"], json!(screen_token("line one\nAllow this? (y/n)")), "{name}");
        assert_eq!(keys(&error.to_json()), ["error", "message", "screen", "screen_token"]);
    }
    assert!(desk.acts().is_empty(), "nothing was sent: {:?}", desk.acts());
}

#[tokio::test]
async fn say_rule_5_everything_else_is_sent_as_text_and_enter_in_one_call() {
    let desk = Desk::new();
    let working = desk.agent("working", Some("working"));
    let idle = desk.agent("idle", Some("idle"));
    let done = desk.agent("done", Some("done"));
    let error = desk.agent("error", Some("error"));
    let other = desk.agent("other", Some("pondering"));
    let unknown = desk.agent("unknown", None);
    let none = desk.shell("none");

    // (session, its state before, its state after: a finished turn has now been answered)
    for (address, before, after) in [
        (&working, "working", "working"),
        (&idle, "idle", "idle"),
        (&done, "done", "idle"),
        (&error, "error", "error"),
        (&other, "pondering", "pondering"),
        (&unknown, "unknown", "unknown"),
        (&none, "none", "none"),
    ] {
        assert_eq!(state_of(&desk, address).await, before);
        let result = desk.call(&cli(), "say", json!({"id": address, "text": "go on"})).await.unwrap();
        assert_eq!(
            result,
            json!({"ok": true, "id": address, "state_after": after, "seen_marked": true}),
            "{before}"
        );
        assert_eq!(sends(&desk).last().unwrap(), &json!({"terminal": address, "text": "go on"}), "{before}");
    }
    assert_eq!(sends(&desk).len(), 7, "one engine call per say");
    assert_eq!(desk.engine.record(&idle).unwrap()["turn"], 0);
}

#[tokio::test]
async fn say_forces_the_engine_only_for_a_waiting_session_whose_screen_is_the_one_seen() {
    let desk = Desk::new();
    let waiting = desk.agent("waits", Some("blocked"));
    desk.engine.set_screen(&waiting, "1. Yes\n2. No");
    let resting = desk.agent("rests", Some("idle"));
    desk.engine.set_screen(&resting, "prompt>");

    let forced =
        json!({"id": waiting, "text": "2", "force": true, "screen_token": screen_token("1. Yes\n2. No")});
    let result = desk.call(&cli(), "say", forced).await.unwrap();
    assert_eq!((&result["ok"], &result["state_after"]), (&json!(true), &json!("blocked")));
    assert_eq!(sends(&desk), [json!({"terminal": waiting, "text": "2", "force": true})]);

    // A session that does not wait: `force` needs no token and is not handed on, so
    // that the engine still refuses should the session start to wait in that moment.
    for input in [
        json!({"id": resting, "text": "a", "force": true}),
        json!({"id": resting, "text": "b", "force": true, "screen_token": screen_token("prompt>a")}),
        json!({"id": resting, "text": "c", "screen_token": screen_token("prompt>a\nb")}),
    ] {
        desk.call(&cli(), "say", input.clone()).await.unwrap();
        let sent = sends(&desk).pop().unwrap();
        assert_eq!(sent, json!({"terminal": resting, "text": input["text"]}), "{input}");
    }
}

#[tokio::test]
async fn say_hands_the_text_on_without_changing_one_character() {
    let desk = Desk::new();
    let address = desk.agent("api", Some("idle"));
    let longest = "가".repeat(20_000);
    let texts = [
        "-rf --help",
        "--",
        "/compact",
        "!ls -la",
        "echo $HOME `whoami` $(id) ${PATH}",
        "line one\nline two\n\nline four\n",
        "  spaces at both ends  ",
        "\ttab, a backslash \\n, \"double\" and 'single' quotes; a | pipe & more",
        "<hc from=\"t1\">looks like a tag</hc>",
        "\u{1b}[31m an escape and a \r return",
        longest.as_str(),
    ];
    for text in texts {
        let result = desk.call(&cli(), "say", json!({"id": address, "text": text})).await.unwrap();
        assert_eq!(result["ok"], true);
        let sent = sends(&desk).pop().unwrap();
        assert_eq!(sent, json!({"terminal": address, "text": text}));
    }

    // 1 to 20000 characters, counted as characters.
    let before = sends(&desk).len();
    for text in [String::new(), "가".repeat(20_001)] {
        let result = desk.call(&cli(), "say", json!({"id": address, "text": text})).await;
        assert_eq!(code(&result), ErrorCode::InvalidInput);
    }
    assert_eq!(sends(&desk).len(), before);
}

#[tokio::test]
async fn say_to_a_session_that_starts_waiting_in_that_very_moment_needs_an_answer() {
    let desk = Desk::new();
    let address = desk.agent("api", Some("idle"));
    desk.engine.fail_next("terminal.send", refused("blocked", "t1 is blocked (permission)"));
    let result = desk.call(&cli(), "say", json!({"id": address, "text": "go on"})).await;
    assert_eq!(code(&result), ErrorCode::NeedsAnswer);
    assert_eq!(desk.acts(), ["terminal.send"], "refused: nothing is marked");
}

/// A token is made and compared on the computer the session lives on, with
/// that computer's key. One made with another key (on another computer, or
/// by somebody who computes one) does not name this computer's screen, also
/// when the two screens are the same text.
#[tokio::test]
async fn a_token_made_with_another_key_does_not_name_the_screen() {
    let (here, elsewhere) = (Desk::new(), Desk::new());
    // The other computer has a key of its own.
    let other_key = format!("tnw_{}", "9e".repeat(32));
    std::fs::write(elsewhere.store.data_dir().join(tenawa_store::SCREEN_KEY_FILE), &other_key).unwrap();
    let mut sessions = Vec::new();
    for desk in [&here, &elsewhere] {
        let address = desk.agent("api", Some("blocked"));
        desk.engine.set_screen(&address, "Allow this? (y/n)");
        sessions.push(address);
    }
    let made_here = screen_token("Allow this? (y/n)");
    let made_elsewhere = tenawa_session::screen_token(other_key.as_bytes(), "Allow this? (y/n)");
    assert_ne!(made_here, made_elsewhere);

    // Each computer takes its own token ...
    for (desk, address, token) in
        [(&here, &sessions[0], &made_here), (&elsewhere, &sessions[1], &made_elsewhere)]
    {
        let input = json!({"id": address, "keys": ["y"], "screen_token": token});
        desk.call(&cli(), "press", input).await.unwrap();
    }
    // ... and refuses the other one's, although the screen is the same text.
    for (desk, address, token, own) in [
        (&here, &sessions[0], &made_elsewhere, &made_here),
        (&elsewhere, &sessions[1], &made_here, &made_elsewhere),
    ] {
        let input = json!({"id": address, "keys": ["y"], "screen_token": token});
        let error = desk.call(&cli(), "press", input).await.unwrap_err();
        assert_eq!(error.code, ErrorCode::ScreenChanged);
        assert_eq!(error.extra["screen_token"], json!(own), "the token it names its screen with");
        assert_eq!(desk.engine.calls_of("terminal.keys").len(), 1, "no key was pressed");
    }
}

#[tokio::test]
async fn the_engine_saying_finished_or_gone_is_not_running() {
    let desk = Desk::new();
    let address = desk.agent("api", Some("idle"));
    desk.engine.set_screen(&address, "prompt>");
    let seen = screen_token("prompt>");
    let calls = [
        ("say", "terminal.send", json!({"id": address, "text": "go on"})),
        ("press", "terminal.keys", json!({"id": address, "keys": ["y"], "screen_token": seen})),
        ("stop_turn", "terminal.interrupt", json!({"id": address})),
        ("end_session", "terminal.kill", json!({"id": address})),
    ];
    for (tool, function, input) in calls {
        for kind in ["finished", "not_found"] {
            desk.engine.fail_next(function, refused(kind, "the engine's own words"));
            let result = desk.call(&cli(), tool, input.clone()).await;
            assert_eq!(code(&result), ErrorCode::NotRunning, "{tool} {kind}");
        }
    }
    assert!(!desk.acts().contains(&"terminal.label".to_string()), "nothing is marked");
}

#[tokio::test]
async fn any_other_refusal_of_the_engine_is_passed_up_in_its_own_words() {
    let desk = Desk::new();
    let address = desk.agent("api", Some("idle"));
    desk.engine.set_screen(&address, "prompt>");
    let seen = screen_token("prompt>");
    let calls = [
        ("say", "terminal.send", json!({"id": address, "text": "go on"})),
        ("press", "terminal.keys", json!({"id": address, "keys": ["y"], "screen_token": seen})),
        ("stop_turn", "terminal.interrupt", json!({"id": address})),
        ("end_session", "terminal.kill", json!({"id": address})),
        ("keep_alive", "terminal.label", json!({"id": address, "on": true})),
    ];
    for (tool, function, input) in calls {
        desk.engine.fail_next(function, refused("unavailable", "the engine's own words"));
        let error = desk.call(&cli(), tool, input.clone()).await.unwrap_err();
        assert_eq!((error.code, error.message.as_str()), (ErrorCode::EngineError, "the engine's own words"));

        let slow = EngineError::Timeout { method: function.to_string(), limit: Duration::from_secs(75) };
        desk.engine.fail_next(function, slow);
        assert_eq!(code(&desk.call(&cli(), tool, input).await), ErrorCode::Timeout, "{tool}");
    }
    desk.engine.set_down(true);
    let result = desk.call(&cli(), "say", json!({"id": address, "text": "go on"})).await;
    assert_eq!(code(&result), ErrorCode::EngineDown);
}

// ------------------------------------------------------------ the seen mark

#[tokio::test]
async fn a_successful_say_press_or_stop_turn_marks_the_session_seen_at_the_turn_it_had() {
    let desk = Desk::new();
    let calls = [
        ("say", "terminal.send", json!({"text": "next"})),
        ("press", "terminal.keys", json!({"keys": ["enter"], "screen_token": screen_token("")})),
        ("stop_turn", "terminal.interrupt", json!({})),
    ];
    for (tool, function, mut input) in calls {
        // Two finished turns nobody has answered: `done` at turn 2.
        let address = desk.agent(tool, Some("working"));
        desk.engine.set_status(&address, Some(json!({"state": "done"})));
        desk.engine.set_status(&address, Some(json!({"state": "working"})));
        desk.engine.set_status(&address, Some(json!({"state": "done"})));
        assert_eq!(state_of(&desk, &address).await, "done");
        let before = desk.engine.calls().len();

        input["id"] = json!(address);
        let result = desk.call(&cli(), tool, input).await.unwrap();
        assert_eq!((&result["ok"], &result["seen_marked"]), (&json!(true), &json!(true)), "{tool}");
        assert_eq!(result["state_after"], "idle", "{tool}: read after the mark, the turn has been answered");
        assert_eq!(desk.labels(&address), json!({LABEL_SEEN: "2"}), "{tool}");
        assert_eq!(
            desk.engine.calls_of("terminal.label").pop().unwrap(),
            json!({"terminal": address, "labels": {LABEL_SEEN: "2"}}),
            "{tool}"
        );
        // Sent first, marked after.
        let acted: Vec<String> = desk.acts().split_off(desk.acts().len() - 2);
        assert_eq!(acted, [function, "terminal.label"], "{tool}");
        assert!(desk.engine.calls().len() > before);
        assert_eq!(state_of(&desk, &address).await, "idle");
    }
}

#[tokio::test]
async fn the_send_is_still_a_success_when_the_seen_mark_cannot_be_written() {
    let desk = Desk::new();
    let address = desk.agent("api", Some("done"));
    let calls = [
        ("say", "terminal.send", json!({"id": address, "text": "next"})),
        (
            "press",
            "terminal.keys",
            json!({"id": address, "keys": ["enter"], "screen_token": screen_token("next")}),
        ),
        ("stop_turn", "terminal.interrupt", json!({"id": address})),
    ];
    for (tool, function, input) in calls {
        desk.engine.fail_next("terminal.label", refused("unavailable", "labels cannot be written now"));
        let result = desk.call(&cli(), tool, input).await.unwrap();
        assert_eq!(
            (&result["ok"], &result["seen_marked"], &result["state_after"]),
            (&json!(true), &json!(false), &json!("done")),
            "{tool}"
        );
        assert_eq!(desk.engine.calls_of(function).len(), 1, "{tool} did send");
        assert_eq!(desk.labels(&address), json!({}), "{tool}");
    }
}

#[tokio::test]
async fn nothing_is_marked_seen_when_nothing_was_sent_or_when_a_session_is_ended() {
    let desk = Desk::new();
    let waiting = desk.agent("waits", Some("blocked"));
    let done = desk.agent("done", Some("done"));
    let stale = screen_token("another screen");

    let refused_calls = [
        ("say", json!({"id": waiting, "text": "y"}), ErrorCode::NeedsAnswer),
        ("say", json!({"id": waiting, "text": "y", "force": true}), ErrorCode::InvalidInput),
        ("say", json!({"id": done, "text": "y", "screen_token": stale}), ErrorCode::ScreenChanged),
        ("press", json!({"id": done, "keys": ["y"], "screen_token": stale}), ErrorCode::ScreenChanged),
    ];
    for (tool, input, expected) in refused_calls {
        assert_eq!(code(&desk.call(&cli(), tool, input.clone()).await), expected, "{tool} {input}");
    }
    assert!(desk.acts().is_empty(), "{:?}", desk.acts());
    assert_eq!(state_of(&desk, &done).await, "done", "still not answered");

    desk.call(&cli(), "end_session", json!({"id": done})).await.unwrap();
    assert_eq!(desk.acts(), ["terminal.kill", "terminal.rm"], "ending a session marks nothing");
}

#[tokio::test]
async fn state_after_is_null_when_the_session_cannot_be_read_after_the_send() {
    let desk = Desk::new();
    let address = desk.agent("api", Some("idle"));
    // The read at the call's own turn answers; the one after the send does not.
    desk.engine.answer_next("terminal.get", desk.engine.record(&address).unwrap());
    desk.engine.fail_next("terminal.get", EngineError::Down { reason: "the engine went away".to_string() });

    let result = desk.call(&cli(), "say", json!({"id": address, "text": "go on"})).await.unwrap();
    assert_eq!(result, json!({"ok": true, "id": address, "state_after": null, "seen_marked": true}));
    assert_eq!(sends(&desk).len(), 1);
}

// -------------------------------------------------------------------- press

#[tokio::test]
async fn press_presses_the_keys_in_the_given_order_in_one_engine_call() {
    let desk = Desk::new();
    let address = desk.agent("api", Some("blocked"));
    desk.engine.set_screen(&address, "1. Yes\n2. No");

    // Every named key, then one-character keys: 17 in all.
    let mut pressed: Vec<&str> = NAMED_KEYS.to_vec();
    pressed.extend(["y", "1", "/", ";", "-"]);
    let input = json!({"id": "api", "keys": pressed, "screen_token": screen_token("1. Yes\n2. No")});
    let result = desk.call(&cli(), "press", input).await.unwrap();
    // A waiting session is what keys are for: no `needs_answer` here.
    assert_eq!(result, json!({"ok": true, "id": address, "state_after": "blocked", "seen_marked": true}));
    assert_eq!(desk.engine.calls_of("terminal.keys"), [json!({"terminal": address, "keys": pressed})]);
    assert_eq!(desk.acts(), ["terminal.keys", "terminal.label"]);
}

/// The keys of the last `terminal.keys` call, as the engine got them.
fn keys_pressed(desk: &Desk) -> Vec<String> {
    let call = desk.engine.calls_of("terminal.keys").pop().expect("a terminal.keys call");
    call["keys"].as_array().unwrap().iter().map(|key| key.as_str().unwrap().to_string()).collect()
}

#[tokio::test]
async fn press_presses_a_capital_letter_with_shift_and_never_as_its_small_letter() {
    let desk = Desk::new();
    let address = desk.agent("api", Some("idle"));
    let seen = screen_token("");

    // In a full-screen program `G` and `g` are different commands. The engine reads
    // a key name without regard to case, so a capital is asked for as shift + letter.
    let input = json!({"id": address, "keys": ["G", "g", "B", "enter", "Z"], "screen_token": seen});
    assert_eq!(desk.call(&cli(), "press", input).await.unwrap()["ok"], true);
    assert_eq!(keys_pressed(&desk), ["shift+g", "g", "shift+b", "enter", "shift+z"]);

    // Every capital letter, none passed on as it is.
    let capitals: Vec<String> = ('A'..='Z').map(String::from).collect();
    for letters in capitals.chunks(20) {
        desk.call(&cli(), "press", json!({"id": address, "keys": letters, "screen_token": seen}))
            .await
            .unwrap();
        let expected: Vec<String> =
            letters.iter().map(|letter| format!("shift+{}", letter.to_lowercase())).collect();
        assert_eq!(keys_pressed(&desk), expected);
    }
    for call in desk.engine.calls_of("terminal.keys") {
        let names = call["keys"].to_string();
        assert!(!names.chars().any(|character| character.is_ascii_uppercase()), "{names}");
    }
}

#[tokio::test]
async fn press_passes_on_the_one_character_keys_the_engine_has_as_they_are() {
    let desk = Desk::new();
    let address = desk.agent("api", Some("idle"));
    let seen = screen_token("");

    let characters: Vec<String> =
        ('a'..='z').chain('0'..='9').chain(r"`-=[]\;',./".chars()).map(String::from).collect();
    assert_eq!(characters.len(), 47);
    for keys in characters.chunks(20) {
        desk.call(&cli(), "press", json!({"id": address, "keys": keys, "screen_token": seen})).await.unwrap();
        assert_eq!(keys_pressed(&desk), keys);
    }
}

#[tokio::test]
async fn press_refuses_a_character_no_single_key_types_and_points_to_say() {
    let desk = Desk::new();
    let address = desk.agent("api", Some("idle"));
    let seen = screen_token("");

    // What a keyboard types with shift and another key, and characters the engine has no key for.
    let unreachable: Vec<String> = "~!@#$%^&*()_+{}|:\"<>?"
        .chars()
        .chain("가é\u{c9}ß\u{ff21}\u{ff11}\u{3b1}".chars())
        .map(String::from)
        .collect();
    assert_eq!(unreachable.len(), 28);
    for character in &unreachable {
        let input = json!({"id": address, "keys": ["y", character, "enter"], "screen_token": seen});
        let error = desk.call(&cli(), "press", input).await.unwrap_err();
        assert_eq!(error.code, ErrorCode::InvalidInput, "{character}");
        let told = ["`keys`", "single key", "`say`"].iter().all(|word| error.message.contains(word));
        assert!(told, "{character}: {}", error.message);
    }
    assert!(
        desk.engine.calls().is_empty(),
        "nothing was asked of the engine: no key of those calls was pressed"
    );
}

#[tokio::test]
async fn press_presses_no_key_at_all_when_the_screen_is_not_the_one_seen() {
    let desk = Desk::new();
    let address = desk.agent("api", Some("blocked"));
    desk.engine.set_screen(&address, "Overwrite the file?\n1. Yes\n2. No");

    let input = json!({"id": address, "keys": ["1", "enter"], "screen_token": screen_token("1. Yes\n2. No")});
    let error = desk.call(&cli(), "press", input).await.unwrap_err();
    assert_eq!(error.code, ErrorCode::ScreenChanged);
    assert_eq!(error.extra["screen"], "Overwrite the file?\n1. Yes\n2. No");
    assert_eq!(error.extra["screen_token"], json!(screen_token("Overwrite the file?\n1. Yes\n2. No")));
    assert!(desk.engine.calls_of("terminal.keys").is_empty(), "no key was pressed");
    assert!(desk.acts().is_empty(), "{:?}", desk.acts());

    // With the token that came back the same keys go in.
    let again = json!({"id": address, "keys": ["1", "enter"], "screen_token": error.extra["screen_token"]});
    desk.call(&cli(), "press", again).await.unwrap();
    assert_eq!(desk.engine.calls_of("terminal.keys"), [json!({"terminal": address, "keys": ["1", "enter"]})]);
}

#[tokio::test]
async fn press_needs_a_screen_token_and_one_to_twenty_keys() {
    let desk = Desk::new();
    let address = desk.agent("api", Some("idle"));
    let seen = screen_token("");
    let twenty = vec!["y"; 20];
    let twenty_one = vec!["y"; 21];

    for input in [
        json!({"id": address, "keys": ["enter"]}),
        json!({"id": address, "keys": [], "screen_token": seen}),
        json!({"id": address, "keys": twenty_one, "screen_token": seen}),
        json!({"id": address, "keys": "enter", "screen_token": seen}),
        json!({"id": address, "screen_token": seen}),
    ] {
        assert_eq!(
            code(&desk.call(&cli(), "press", input.clone()).await),
            ErrorCode::InvalidInput,
            "{input}"
        );
    }
    assert!(desk.engine.calls().is_empty(), "nothing was asked of the engine");

    desk.call(&cli(), "press", json!({"id": address, "keys": twenty, "screen_token": seen})).await.unwrap();
    assert_eq!(desk.engine.calls_of("terminal.keys")[0]["keys"].as_array().unwrap().len(), 20);
}

#[tokio::test]
async fn press_refuses_a_key_name_outside_its_list_before_anything_is_asked() {
    let desk = Desk::new();
    let address = desk.agent("api", Some("idle"));
    let seen = screen_token("");

    let outside = [
        "f5", "alt+x", "ctrl+z", "return", "escape", "Enter", "ctrl+C", "ab", "", " ", "\n", "\t", "\u{1b}",
        "\u{3000}",
    ];
    for name in outside {
        let input = json!({"id": address, "keys": ["enter", name, "y"], "screen_token": seen});
        let error = desk.call(&cli(), "press", input).await.unwrap_err();
        assert_eq!(error.code, ErrorCode::InvalidInput, "{name:?}");
        assert!(error.message.contains("`keys`"), "{}", error.message);
    }
    assert!(desk.engine.calls().is_empty(), "nothing was asked of the engine");
}

// ---------------------------------------------------------------- stop_turn

#[tokio::test]
async fn stop_turn_presses_the_stop_key_once_and_reports_what_was_seen() {
    let desk = Desk::new();
    let working = desk.agent("working", Some("working"));
    let resting = desk.agent("resting", Some("idle"));
    let shell = desk.shell("shell");

    // The in-memory engine: a working program keeps working, any other reporting
    // program has stopped, and of a program that reports nothing it cannot tell.
    for (address, state, outcome) in
        [(&working, "working", "still_working"), (&resting, "idle", "stopped"), (&shell, "none", "unknown")]
    {
        let result = desk.call(&cli(), "stop_turn", json!({"id": address})).await.unwrap();
        assert_eq!(
            result,
            json!({"ok": true, "id": address, "state_after": state, "seen_marked": true, "outcome": outcome}),
            "the engine's `key` is not part of the result"
        );
    }
    assert_eq!(
        desk.engine.calls_of("terminal.interrupt"),
        [json!({"terminal": working}), json!({"terminal": resting}), json!({"terminal": shell})]
    );
    // Still working after the stop key: reported, and nothing harder is tried.
    assert_eq!(desk.acts(), ["terminal.interrupt", "terminal.label"].repeat(3));
}

// -------------------------------------------------------------- end_session

#[tokio::test]
async fn end_session_ends_the_program_and_removes_the_session() {
    let desk = Desk::new();
    let address = desk.agent("api", Some("working"));

    let result = desk.call(&cli(), "end_session", json!({"id": "api"})).await.unwrap();
    assert_eq!(
        result,
        json!({"ok": true, "id": address, "exit": {"code": null, "signal": 1, "reason": "killed"}})
    );
    assert_eq!(desk.acts(), ["terminal.kill", "terminal.rm"]);
    assert_eq!(desk.engine.calls_of("terminal.kill"), [json!({"terminal": address})]);
    assert!(desk.engine.record(&address).is_none(), "the engine has forgotten it");

    let again = desk.call(&cli(), "end_session", json!({"id": address})).await;
    assert_eq!(code(&again), ErrorCode::NotFound, "nothing is known under that id any more");
}

#[tokio::test]
async fn end_session_of_a_finished_session_is_not_running() {
    let desk = Desk::new();
    let address = desk.agent("api", Some("idle"));
    desk.engine.finish(&address, 3);

    assert_eq!(code(&desk.call(&cli(), "end_session", json!({"id": address})).await), ErrorCode::NotRunning);
    assert!(desk.acts().is_empty(), "{:?}", desk.acts());
    assert!(desk.engine.record(&address).is_some(), "it was left as it is");
}

#[tokio::test]
async fn end_session_says_so_when_the_program_is_still_running_after_it() {
    let desk = Desk::new();
    let address = desk.agent("api", Some("working"));
    desk.engine.answer_next("terminal.kill", desk.engine.record(&address).unwrap());

    let error = desk.call(&cli(), "end_session", json!({"id": address})).await.unwrap_err();
    assert_eq!(error.code, ErrorCode::EngineError);
    assert!(error.message.contains("still runs"), "{}", error.message);
    assert_eq!(desk.acts(), ["terminal.kill"], "a running session is not removed");
}

#[tokio::test]
async fn end_session_when_the_ended_session_cannot_be_removed() {
    let desk = Desk::new();

    // Somebody else removed it in that moment: it is gone, which is what was asked for.
    let first = desk.agent("first", Some("idle"));
    desk.engine.fail_next("terminal.rm", refused("not_found", "no terminal \"t1\""));
    let result = desk.call(&cli(), "end_session", json!({"id": first})).await.unwrap();
    assert_eq!(result["exit"], json!({"code": null, "signal": 1, "reason": "killed"}));

    // The engine refuses: the program has ended, and the caller is told what did not happen.
    let second = desk.agent("second", Some("idle"));
    desk.engine.fail_next("terminal.rm", refused("unavailable", "busy right now"));
    let error = desk.call(&cli(), "end_session", json!({"id": second})).await.unwrap_err();
    assert_eq!(error.code, ErrorCode::EngineError);
    assert!(
        error.message.contains("has ended") && error.message.contains("busy right now"),
        "{}",
        error.message
    );
    assert_eq!(desk.engine.record(&second).unwrap()["state"], "finished");
}

// --------------------------------------------------------------------- mute

#[tokio::test]
async fn mute_switches_the_muted_mark_of_one_session_in_tenawas_own_file() {
    let desk = Desk::new();
    let address = desk.agent("api", Some("working"));
    let other = desk.agent("other", Some("working"));
    let muted = |desk: &Desk| desk.store.marked(Mark::Muted).unwrap().into_iter().collect::<Vec<_>>();
    let row = |overview: Value, index: usize| overview["sessions"][index]["muted"].clone();

    let result = desk.call(&cli(), "mute", json!({"id": "api", "on": true})).await.unwrap();
    assert_eq!(result, json!({"id": address, "muted": true}));
    assert_eq!(muted(&desk), [address.as_str()]);
    let overview = desk.call(&cli(), "overview", json!({})).await.unwrap();
    assert_eq!(
        (row(overview.clone(), 0), row(overview, 1)),
        (json!(true), json!(false)),
        "only that session"
    );
    // Again: still muted, no error.
    assert_eq!(desk.call(&cli(), "mute", json!({"id": address, "on": true})).await.unwrap()["muted"], true);

    let result = desk.call(&cli(), "mute", json!({"id": address, "on": false})).await.unwrap();
    assert_eq!(result, json!({"id": address, "muted": false}));
    assert!(muted(&desk).is_empty());
    assert_eq!(desk.call(&cli(), "mute", json!({"id": other, "on": false})).await.unwrap()["muted"], false);

    assert!(desk.acts().is_empty(), "the mark is not an engine label: {:?}", desk.acts());
}

#[tokio::test]
async fn mute_off_also_clears_a_mark_kept_under_the_sessions_full_id() {
    let desk = Desk::new();
    let address = desk.agent("api", Some("working"));
    desk.store.set_mark(Mark::Muted, &format!("{HOST}/{address}")).unwrap();
    let overview = desk.call(&cli(), "overview", json!({})).await.unwrap();
    assert_eq!(overview["sessions"][0]["muted"], true);

    desk.call(&cli(), "mute", json!({"id": address, "on": false})).await.unwrap();
    assert!(desk.store.marked(Mark::Muted).unwrap().is_empty());
    let overview = desk.call(&cli(), "overview", json!({})).await.unwrap();
    assert_eq!(overview["sessions"][0]["muted"], false);
}

#[tokio::test]
async fn mute_and_keep_alive_need_a_running_session_and_both_inputs() {
    let desk = Desk::new();
    let address = desk.agent("api", Some("idle"));
    let finished = desk.agent("old", Some("idle"));
    desk.engine.finish(&finished, 0);

    let caller = cli();
    for tool in ["mute", "keep_alive"] {
        let call = |input: Value| desk.call(&caller, tool, input);
        assert_eq!(code(&call(json!({"id": finished, "on": true})).await), ErrorCode::NotRunning, "{tool}");
        assert_eq!(code(&call(json!({"id": "nobody", "on": true})).await), ErrorCode::NotFound, "{tool}");
        assert_eq!(code(&call(json!({"id": address})).await), ErrorCode::InvalidInput, "{tool}");
        assert_eq!(code(&call(json!({"on": true})).await), ErrorCode::InvalidInput, "{tool}");
        assert_eq!(code(&call(json!({"id": address, "on": "yes"})).await), ErrorCode::InvalidInput, "{tool}");
    }
    assert!(desk.store.marked(Mark::Muted).unwrap().is_empty());
    assert!(desk.acts().is_empty(), "{:?}", desk.acts());
}

// --------------------------------------------------------------- keep_alive

#[tokio::test]
async fn keep_alive_writes_the_kept_label_and_takes_it_away_again() {
    let desk = Desk::new();
    // A session tenawa neither captured nor opened: no error, the label is written all the same.
    let address = desk.agent("api", Some("working"));

    let result = desk.call(&cli(), "keep_alive", json!({"id": "api", "on": true})).await.unwrap();
    assert_eq!(result, json!({"id": address, "kept": true}));
    assert_eq!(desk.labels(&address), json!({LABEL_KEPT: "true"}));
    assert_eq!(
        desk.engine.calls_of("terminal.label"),
        [json!({"terminal": address, "labels": {LABEL_KEPT: "true"}})]
    );
    let overview = desk.call(&cli(), "overview", json!({})).await.unwrap();
    assert_eq!(
        (&overview["sessions"][0]["kept"], &overview["sessions"][0]["origin"]),
        (&json!(true), &json!("engine"))
    );

    let result = desk.call(&cli(), "keep_alive", json!({"id": address, "on": false})).await.unwrap();
    assert_eq!(result, json!({"id": address, "kept": false}));
    assert_eq!(desk.labels(&address), json!({}), "switched off, the label is gone");
    assert_eq!(desk.acts(), ["terminal.label", "terminal.label"], "nothing but the label");
    assert!(desk.store.marked(Mark::Muted).unwrap().is_empty());
}

#[tokio::test]
async fn keep_alive_answers_with_what_the_engine_holds_afterwards() {
    let desk = Desk::new();
    let address = desk.agent("api", Some("working"));
    // The engine answers the labelling with a terminal that does not carry the label.
    desk.engine.answer_next("terminal.label", desk.engine.record(&address).unwrap());
    let result = desk.call(&cli(), "keep_alive", json!({"id": address, "on": true})).await.unwrap();
    assert_eq!(result, json!({"id": address, "kept": false}));
}

// --------------------------------------------------- the two kinds of caller

#[tokio::test]
async fn a_hidden_session_does_not_exist_for_an_outside_caller() {
    let desk = Desk::new();
    let address = desk.agent("secret", Some("blocked"));
    desk.store.set_mark(Mark::Hidden, &address).unwrap();
    let seen = screen_token("");

    for id in [address.as_str(), "secret"] {
        let calls = [
            ("say", json!({"id": id, "text": "y", "force": true, "screen_token": seen})),
            ("press", json!({"id": id, "keys": ["y"], "screen_token": seen})),
            ("stop_turn", json!({"id": id})),
            ("end_session", json!({"id": id})),
            ("mute", json!({"id": id, "on": true})),
            ("keep_alive", json!({"id": id, "on": true})),
        ];
        for (tool, input) in calls {
            assert_eq!(code(&desk.call(&app(), tool, input).await), ErrorCode::NotFound, "{tool} {id}");
        }
    }
    assert!(desk.acts().is_empty(), "{:?}", desk.acts());
    assert!(desk.store.marked(Mark::Muted).unwrap().is_empty());

    // The owner, from the inside, reaches it.
    let inside =
        desk.call(&cli(), "press", json!({"id": "secret", "keys": ["y"], "screen_token": seen})).await;
    assert_eq!(inside.unwrap()["ok"], true);
}

#[tokio::test]
async fn a_finished_session_is_not_running_under_every_form_of_its_id_unless_it_is_hidden_from_the_caller() {
    let desk = Desk::new();
    let open = desk.agent("open", Some("blocked"));
    let secret = desk.agent("secret", Some("error"));
    desk.store.set_mark(Mark::Hidden, &secret).unwrap();
    desk.engine.finish(&open, 0);
    desk.engine.finish(&secret, 0);
    let seen = screen_token("");

    let calls = |id: String| {
        [
            ("say", json!({"id": id, "text": "y"})),
            ("press", json!({"id": id, "keys": ["y"], "screen_token": seen})),
            ("stop_turn", json!({"id": id})),
            ("end_session", json!({"id": id})),
            ("mute", json!({"id": id, "on": true})),
            ("keep_alive", json!({"id": id, "on": true})),
        ]
    };
    for id in [open.clone(), "open".to_string(), format!("{HOST}/{open}")] {
        for (tool, input) in calls(id.clone()) {
            for caller in [cli(), app()] {
                let result = desk.call(&caller, tool, input.clone()).await;
                assert_eq!(code(&result), ErrorCode::NotRunning, "{tool} {id} for {}", caller.name());
            }
        }
    }
    // Hidden and finished: to the owner it has finished, to an outside caller it never was.
    for id in [secret.clone(), "secret".to_string(), format!("{HOST}/{secret}")] {
        for (tool, input) in calls(id.clone()) {
            assert_eq!(
                code(&desk.call(&cli(), tool, input.clone()).await),
                ErrorCode::NotRunning,
                "{tool} {id}"
            );
            assert_eq!(code(&desk.call(&app(), tool, input).await), ErrorCode::NotFound, "{tool} {id}");
        }
    }
    assert!(desk.acts().is_empty(), "{:?}", desk.acts());
}

#[tokio::test]
async fn the_screen_in_screen_changed_leaves_redacted_and_its_token_is_the_real_screens() {
    let desk = Desk::new();
    let address = desk.agent("api", Some("blocked"));
    // A private key whose first line lies above the 80 lines that are shown.
    let mut lines = vec!["-----BEGIN OPENSSH PRIVATE KEY-----".to_string()];
    lines.extend((0..90).map(|line| format!("key material {line}")));
    lines.push("-----END OPENSSH PRIVATE KEY-----".to_string());
    lines.push("Allow this? (y/n)".to_string());
    let screen = lines.join("\n");
    desk.engine.set_screen(&address, &screen);
    let input = json!({"id": address, "keys": ["y"], "screen_token": screen_token("what I saw")});

    let outside = desk.call(&app(), "press", input.clone()).await.unwrap_err();
    assert_eq!(outside.code, ErrorCode::ScreenChanged);
    assert_eq!(outside.extra["screen"], json!(format!("{REDACTED}\nAllow this? (y/n)")));
    assert_eq!(outside.extra["screen_token"], json!(screen_token(&screen)), "the token is not redacted");

    // An inside caller gets the bottom 80 lines as they are.
    let inside = desk.call(&cli(), "press", input).await.unwrap_err();
    assert_eq!(inside.extra["screen"], json!(lines[lines.len() - 80..].join("\n")));
    assert_eq!(inside.extra["screen_token"], outside.extra["screen_token"]);

    // With that token the outside caller's keys go in.
    let again = json!({"id": address, "keys": ["y"], "screen_token": outside.extra["screen_token"]});
    assert_eq!(desk.call(&app(), "press", again).await.unwrap()["ok"], true);
}

// ------------------------------------------------------------- other computers

#[tokio::test]
async fn a_session_of_another_computer_is_handed_to_that_computer() {
    let (desk, fleet) = Desk::with_fleet();
    let local = desk.agent("local-agent", Some("idle"));
    assert_eq!(local, "t1", "the same address as the session on the other computer");

    let calls = [
        (
            "say",
            json!({"id": "remote-agent", "text": "-x `y`\n", "force": true, "screen_token": "0123456789abcdef"}),
            json!({"id": "t1", "text": "-x `y`\n", "force": true, "screen_token": "0123456789abcdef"}),
        ),
        (
            "press",
            json!({"id": "mb/t1", "keys": ["G", "enter"], "screen_token": "0123456789abcdef"}),
            // As the caller gave them: that computer turns the capital into its key.
            json!({"id": "t1", "keys": ["G", "enter"], "screen_token": "0123456789abcdef"}),
        ),
        ("stop_turn", json!({"id": "mb/t1"}), json!({"id": "t1"})),
        ("end_session", json!({"id": "remote-agent"}), json!({"id": "t1"})),
        ("mute", json!({"id": "mb/t1", "on": true}), json!({"id": "t1", "on": true})),
        ("keep_alive", json!({"id": "mb/t1", "on": false}), json!({"id": "t1", "on": false})),
    ];
    for (tool, input, handed_on) in calls {
        let result = desk.call(&app(), tool, input).await.unwrap();
        assert_eq!(result, json!({"handled_by": OTHER, "tool": tool}), "that computer's answer, as it is");
        let handed = fleet.handed().pop().unwrap();
        let expected = Handed {
            host: OTHER.to_string(),
            caller: "app".to_string(),
            tool: tool.to_string(),
            input: handed_on,
        };
        assert_eq!(handed, expected);
        let line = &desk.store.history(&HistoryQuery::newest(1)).unwrap()[0];
        assert_eq!((line.host.as_deref(), line.session.as_deref()), (Some(OTHER), Some("t1")), "{tool}");
    }
    assert_eq!(fleet.handed().len(), 6);

    // Nothing was done to this computer's session with the same address.
    assert!(desk.acts().is_empty(), "{:?}", desk.acts());
    assert!(
        desk.engine.calls_of("terminal.get").is_empty() && desk.engine.calls_of("terminal.read").is_empty()
    );
    assert!(desk.store.marked(Mark::Muted).unwrap().is_empty());
}
