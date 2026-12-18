//! The state table (product rule 3.3), row by row.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use common::{host, inside_row, reporting, status};
use tenawa_session::{
    DerivedState, Lifecycle, SessionState, StatusInput, WaitKind, derive_state, seen_matches_turn,
};

fn live(status: Option<&StatusInput>, turn: u64, seen: Option<&str>, agent: bool) -> DerivedState {
    derive_state(Lifecycle::Live, status, turn, seen, agent)
}

fn state_of(word: &str) -> SessionState {
    live(Some(&status(word)), 4, None, false).state
}

#[test]
fn engine_working_is_working() {
    assert_eq!(state_of("working"), SessionState::Working);
}

#[test]
fn engine_blocked_is_blocked() {
    assert_eq!(state_of("blocked"), SessionState::Blocked);
}

#[test]
fn engine_error_is_error() {
    assert_eq!(state_of("error"), SessionState::Error);
}

#[test]
fn engine_done_without_a_seen_label_is_done() {
    assert_eq!(live(Some(&status("done")), 4, None, false).state, SessionState::Done);
}

#[test]
fn engine_done_seen_at_another_turn_is_done() {
    assert_eq!(live(Some(&status("done")), 4, Some("3"), false).state, SessionState::Done);
}

#[test]
fn engine_done_seen_at_the_current_turn_is_idle() {
    assert_eq!(live(Some(&status("done")), 4, Some("4"), false).state, SessionState::Idle);
}

#[test]
fn engine_idle_is_idle() {
    assert_eq!(state_of("idle"), SessionState::Idle);
}

#[test]
fn no_status_but_an_agent_program_is_unknown() {
    assert_eq!(live(None, 0, None, true).state, SessionState::Unknown);
}

#[test]
fn no_status_and_no_agent_program_is_none() {
    assert_eq!(live(None, 0, None, false).state, SessionState::None);
}

#[test]
fn finished_is_exited_whatever_else_is_reported() {
    let derived = derive_state(Lifecycle::Finished, Some(&status("working")), 4, None, true);
    assert_eq!(derived.state, SessionState::Exited);
}

#[test]
fn a_word_outside_the_table_passes_through_unchanged() {
    let derived = live(Some(&status("Compacting…")), 4, None, true);
    assert_eq!(derived.state, SessionState::Other("Compacting…".to_string()));
    assert_eq!(serde_json::to_value(&derived.state).unwrap(), "Compacting…");
    assert_eq!(derived.wait_kind, None);
    assert!(!derived.unseen);
}

#[test]
fn a_passed_through_word_that_spells_a_tenawa_word_is_still_the_engines_word() {
    // The program said "none": it does report a status, so this is not the
    // table's `none` (no status at all), even though the wire word is equal.
    let state = state_of("none");
    assert_eq!(state, SessionState::Other("none".to_string()));
    assert_eq!(state.as_str(), "none");
}

#[test]
fn wait_kind_is_the_kind_the_engine_gave_for_a_blocked_session() {
    for (word, kind) in
        [("permission", WaitKind::Permission), ("question", WaitKind::Question), ("auth", WaitKind::Auth)]
    {
        let status = StatusInput { kind: Some(word.to_string()), ..status("blocked") };
        assert_eq!(live(Some(&status), 1, None, false).wait_kind, Some(kind), "{word}");
    }
}

#[test]
fn wait_kind_is_null_when_blocked_without_a_known_kind() {
    for kind in [None, Some("none"), Some("plan"), Some("")] {
        let status = StatusInput { kind: kind.map(str::to_string), ..status("blocked") };
        assert_eq!(live(Some(&status), 1, None, false).wait_kind, None, "{kind:?}");
    }
}

#[test]
fn wait_kind_is_attached_only_to_blocked() {
    for word in ["working", "error", "done", "idle", "paused"] {
        let status = StatusInput { kind: Some("permission".to_string()), ..status(word) };
        assert_eq!(live(Some(&status), 1, None, false).wait_kind, None, "{word}");
    }
}

#[test]
fn unseen_is_exactly_state_done() {
    assert!(live(Some(&status("done")), 4, Some("3"), false).unseen);
    assert!(!live(Some(&status("done")), 4, Some("4"), false).unseen);
    for word in ["working", "blocked", "error", "idle"] {
        assert!(!live(Some(&status(word)), 4, None, false).unseen, "{word}");
    }
    assert!(!live(None, 4, None, true).unseen);
}

#[test]
fn the_seen_label_is_compared_with_the_turn_as_a_number() {
    assert!(seen_matches_turn(Some("7"), 7));
    assert!(seen_matches_turn(Some("07"), 7));
    assert!(seen_matches_turn(Some(" 7\n"), 7));
    assert!(seen_matches_turn(Some("0"), 0));
}

#[test]
fn a_missing_different_or_unreadable_seen_label_does_not_match() {
    assert!(!seen_matches_turn(None, 7));
    assert!(!seen_matches_turn(None, 0));
    assert!(!seen_matches_turn(Some("6"), 7));
    assert!(!seen_matches_turn(Some("70"), 7));
    assert!(!seen_matches_turn(Some(""), 0));
    assert!(!seen_matches_turn(Some("seven"), 7));
    assert!(!seen_matches_turn(Some("-7"), 7));
}

#[test]
fn state_is_never_read_from_title_or_message_text() {
    let mut terminal = reporting("t1", "idle");
    terminal.title = "blocked: waiting for permission".to_string();
    terminal.status = Some(StatusInput { msg: "error: working, done".to_string(), ..status("idle") });
    let row = inside_row(&host(), terminal);
    assert_eq!(row.state, SessionState::Idle);
    assert_eq!(row.wait_kind, None);
}

#[test]
fn only_the_engine_word_finished_means_finished() {
    assert_eq!(Lifecycle::from_engine_word("finished"), Lifecycle::Finished);
    assert_eq!(Lifecycle::from_engine_word("live"), Lifecycle::Live);
    assert_eq!(Lifecycle::from_engine_word("starting"), Lifecycle::Live);
}

#[test]
fn every_state_is_its_word_on_the_wire_and_reads_back() {
    let table = [
        (SessionState::Working, "working"),
        (SessionState::Blocked, "blocked"),
        (SessionState::Error, "error"),
        (SessionState::Done, "done"),
        (SessionState::Idle, "idle"),
        (SessionState::Unknown, "unknown"),
        (SessionState::None, "none"),
        (SessionState::Exited, "exited"),
        (SessionState::Other("paused".to_string()), "paused"),
    ];
    for (state, word) in table {
        let json = serde_json::to_value(&state).unwrap();
        assert_eq!(json, word);
        assert_eq!(serde_json::from_value::<SessionState>(json).unwrap(), state);
        assert_eq!(state.to_string(), word);
    }
}

#[test]
fn a_session_reports_a_status_unless_it_is_unknown_none_or_exited() {
    for state in [
        SessionState::Working,
        SessionState::Blocked,
        SessionState::Error,
        SessionState::Done,
        SessionState::Idle,
        SessionState::Other("paused".to_string()),
    ] {
        assert!(state.is_reported(), "{state}");
    }
    for state in [SessionState::Unknown, SessionState::None, SessionState::Exited] {
        assert!(!state.is_reported(), "{state}");
    }
}

#[test]
fn wait_kind_words() {
    assert_eq!(WaitKind::parse("permission"), Some(WaitKind::Permission));
    assert_eq!(WaitKind::parse("question"), Some(WaitKind::Question));
    assert_eq!(WaitKind::parse("auth"), Some(WaitKind::Auth));
    assert_eq!(WaitKind::parse("Permission"), None);
    assert_eq!(serde_json::to_value(WaitKind::Auth).unwrap(), "auth");
    assert_eq!(WaitKind::Question.as_str(), "question");
}
