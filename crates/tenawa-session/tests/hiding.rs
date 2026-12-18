//! Hiding (product rule 3.4): to an outside caller a hidden session does not exist.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use common::{build, host_hiding, named, no_agents, reporting, shell};
use tenawa_core::{CallerKind, ErrorCode};
use tenawa_session::{
    Audience, Lifecycle, SessionEntry, SessionRow, SessionState, TerminalInput, can_alert, is_watched,
    session_entry,
};

fn terminals() -> [TerminalInput; 2] {
    [named(reporting("t1", "working"), "open"), named(reporting("t2", "blocked"), "secret")]
}

#[test]
fn an_inside_caller_sees_a_hidden_session_marked_hidden() {
    let sessions = build(&host_hiding(&["t2"]), &terminals(), Audience::Inside);
    let seen: Vec<(&str, Option<bool>)> =
        sessions.rows.iter().map(|row| (row.id.as_str(), row.hidden)).collect();
    assert_eq!(seen, [("t1", Some(false)), ("t2", Some(true))]);
    assert_eq!(serde_json::to_value(&sessions.rows[1]).unwrap()["hidden"], true);
    assert_eq!(sessions.find("secret").unwrap().id, "t2");
}

#[test]
fn an_outside_caller_does_not_see_a_hidden_session() {
    let sessions = build(&host_hiding(&["t2"]), &terminals(), Audience::Outside);
    let ids: Vec<&str> = sessions.rows.iter().map(|row| row.id.as_str()).collect();
    assert_eq!(ids, ["t1"]);
    assert!(!serde_json::to_string(&sessions.rows).unwrap().contains("secret"));
}

#[test]
fn an_outside_caller_gets_rows_without_the_hidden_field() {
    let sessions = build(&host_hiding(&["t2"]), &terminals(), Audience::Outside);
    assert_eq!(sessions.rows[0].hidden, None);
}

#[test]
fn an_outside_caller_cannot_look_up_a_hidden_session() {
    let sessions = build(&host_hiding(&["t2"]), &terminals(), Audience::Outside);
    for id in ["t2", "mb/t2", "secret"] {
        let error = sessions.find(id).unwrap_err();
        assert_eq!(error.code, ErrorCode::NotFound, "{id}");
        assert!(!sessions.is_exited(id), "{id}");
    }
}

#[test]
fn one_hidden_terminal_alone_is_absent_for_an_outside_caller() {
    let ctx = host_hiding(&["t2"]);
    let [_, hidden] = terminals();
    assert_eq!(session_entry(&ctx, &hidden, &no_agents, Audience::Outside), SessionEntry::Absent);
    assert!(matches!(
        session_entry(&ctx, &hidden, &no_agents, Audience::Inside),
        SessionEntry::Running(row) if row.hidden == Some(true)
    ));
}

#[test]
fn a_hidden_session_is_not_watched_even_when_blocked() {
    let sessions = build(&host_hiding(&["t2"]), &terminals(), Audience::Inside);
    let hidden = SessionRow { state: SessionState::Blocked, ..sessions.rows[1].clone() };
    assert_eq!(hidden.parent, None);
    assert!(!is_watched(&hidden));
    assert!(!can_alert(&hidden));
    // The same session without the mark is watched.
    let shown = build(&host_hiding(&[]), &terminals(), Audience::Inside);
    assert!(is_watched(&SessionRow { state: SessionState::Blocked, ..shown.rows[1].clone() }));
}

#[test]
fn the_child_of_a_hidden_session_does_not_name_its_parent_to_an_outside_caller() {
    let child_of = |parent: &str, address: &str| TerminalInput {
        parent: Some(parent.to_string()),
        ..reporting(address, "working")
    };
    let terminals =
        [reporting("t1", "working"), child_of("t1", "t2"), reporting("t3", "idle"), child_of("t3", "t4")];
    // The mark is stored in the `<host>/<address>` spelling here.
    let ctx = host_hiding(&["mb/t1"]);

    let outside = build(&ctx, &terminals, Audience::Outside);
    let parents: Vec<(&str, Option<&str>)> =
        outside.rows.iter().map(|row| (row.id.as_str(), row.parent.as_deref())).collect();
    assert_eq!(parents, [("t2", None), ("t3", None), ("t4", Some("t3"))], "a visible parent is still named");
    assert!(!serde_json::to_string(&outside.rows).unwrap().contains("t1"));

    let inside = build(&ctx, &terminals, Audience::Inside);
    assert_eq!(inside.rows[1].parent.as_deref(), Some("t1"), "an inside caller sees the parent");
    // The watch rule is asked on inside rows: there the child still has its parent.
    assert!(!is_watched(&inside.rows[1]));
}

#[test]
fn a_hidden_finished_session_is_unknown_to_an_outside_caller() {
    let finished = TerminalInput { life: Lifecycle::Finished, foreground: None, ..shell("t2") };
    let ctx = host_hiding(&["t2"]);
    let outside = build(&ctx, std::slice::from_ref(&finished), Audience::Outside);
    assert!(outside.exited.is_empty());
    assert!(!outside.is_exited("t2"));
    let inside = build(&ctx, &[finished], Audience::Inside);
    assert!(inside.is_exited("t2"));
}

#[test]
fn a_hidden_namesake_does_not_make_a_name_ambiguous_for_an_outside_caller() {
    let terminals = [named(shell("t1"), "api"), named(shell("t2"), "api")];
    let ctx = host_hiding(&["t2"]);
    assert_eq!(build(&ctx, &terminals, Audience::Outside).find("api").unwrap().id, "t1");
    assert_eq!(build(&ctx, &terminals, Audience::Inside).find("api").unwrap_err().code, ErrorCode::Ambiguous);
}

#[test]
fn the_hidden_predicates_later_filters_are_built_from() {
    let ctx = host_hiding(&["t2"]);
    assert!(ctx.is_hidden("t2"));
    assert!(ctx.is_hidden("mb/t2"));
    assert!(!ctx.is_hidden("t1"));
    assert!(!ctx.is_hidden("studio/t2"));

    assert!(ctx.hidden_from(Audience::Outside, "t2"));
    assert!(ctx.hidden_from(Audience::Outside, "mb/t2"));
    assert!(!ctx.hidden_from(Audience::Outside, "t1"));
}

#[test]
fn nothing_is_hidden_from_an_inside_caller() {
    let ctx = host_hiding(&["t2"]);
    assert!(!ctx.hidden_from(Audience::Inside, "t2"));
    assert!(!ctx.hidden_from(Audience::Inside, "t1"));
}

#[test]
fn only_a_connection_is_an_outside_caller() {
    assert_eq!(Audience::from(CallerKind::Connection), Audience::Outside);
    assert_eq!(Audience::from(CallerKind::Cli), Audience::Inside);
    assert_eq!(Audience::from(CallerKind::Stdio), Audience::Inside);
}
