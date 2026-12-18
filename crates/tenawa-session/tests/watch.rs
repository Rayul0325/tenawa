//! Who is watched (product rule 9.1).
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use common::{build, host, reporting, row_in};
use tenawa_session::{Audience, SessionRow, SessionState, can_alert, is_watched};

fn reported_states() -> [SessionState; 5] {
    [
        SessionState::Working,
        SessionState::Blocked,
        SessionState::Error,
        SessionState::Done,
        SessionState::Idle,
    ]
}

#[test]
fn a_parentless_reporting_session_is_watched() {
    for state in reported_states() {
        let row = row_in(state);
        assert!(is_watched(&row), "{}", row.state);
        assert!(can_alert(&row), "{}", row.state);
    }
}

#[test]
fn a_session_started_by_another_session_is_not_watched() {
    let child = SessionRow { parent: Some("t9".to_string()), ..row_in(SessionState::Blocked) };
    assert!(!is_watched(&child));
    assert!(!can_alert(&child));
}

#[test]
fn a_session_that_reports_no_status_is_not_watched() {
    for state in [SessionState::Unknown, SessionState::None, SessionState::Exited] {
        let row = row_in(state);
        assert!(!is_watched(&row), "{}", row.state);
        assert!(!can_alert(&row), "{}", row.state);
    }
}

#[test]
fn a_hidden_row_is_not_watched() {
    let hidden = SessionRow { hidden: Some(true), ..row_in(SessionState::Blocked) };
    assert!(!is_watched(&hidden));
    assert!(!can_alert(&hidden));
}

#[test]
fn a_word_the_engine_made_up_is_watched_but_never_alerts() {
    let row = row_in(SessionState::Other("paused".to_string()));
    assert!(is_watched(&row));
    assert!(!can_alert(&row));
}

#[test]
fn the_rule_reads_the_rows_that_are_built() {
    // End to end: engine report -> row -> watched; an outside row (no
    // `hidden` field) follows the same rule.
    for audience in [Audience::Inside, Audience::Outside] {
        let sessions = build(&host(), &[reporting("t1", "error")], audience);
        assert!(is_watched(&sessions.rows[0]));
        assert!(can_alert(&sessions.rows[0]));
    }
}
