//! Finding a session by id (product rule 3.2).
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use common::{build, host, named, reporting, shell};
use tenawa_core::ErrorCode;
use tenawa_session::{
    Audience, ExitedSession, HostSessions, Lifecycle, SessionRow, TerminalInput, find_session, is_exited, nfc,
};

/// "한글" composed (NFC): two syllable characters.
const COMPOSED: &str = "\u{d55c}\u{ae00}";
/// "한글" decomposed (NFD): six jamo, the form macOS file names arrive in.
const DECOMPOSED: &str = "\u{1112}\u{1161}\u{11ab}\u{1100}\u{1173}\u{11af}";

fn finished(address: &str) -> TerminalInput {
    TerminalInput { life: Lifecycle::Finished, foreground: None, ..shell(address) }
}

/// t1 "api", t2 "web", t3 "web", t4 unnamed, t5 "t1" (a name that looks like an address).
fn sessions() -> HostSessions {
    build(
        &host(),
        &[
            named(reporting("t1", "working"), "api"),
            named(shell("t2"), "web"),
            named(shell("t3"), "web"),
            shell("t4"),
            named(shell("t5"), "t1"),
        ],
        Audience::Inside,
    )
}

#[test]
fn by_address() {
    assert_eq!(sessions().find("t4").unwrap().id, "t4");
}

#[test]
fn by_host_and_address() {
    assert_eq!(sessions().find("mb/t4").unwrap().id, "t4");
}

#[test]
fn another_hosts_address_is_not_this_hosts_session() {
    assert_eq!(sessions().find("studio/t4").unwrap_err().code, ErrorCode::NotFound);
}

#[test]
fn by_name() {
    assert_eq!(sessions().find("api").unwrap().id, "t1");
}

#[test]
fn an_exact_address_wins_over_a_name() {
    // t5 is named "t1"; the id t1 still means the terminal at t1.
    assert_eq!(sessions().find("t1").unwrap().id, "t1");
}

#[test]
fn a_name_matching_two_sessions_is_ambiguous_with_the_candidate_rows() {
    let sessions = sessions();
    let error = sessions.find("web").unwrap_err();
    assert_eq!(error.code, ErrorCode::Ambiguous);
    let candidates: Vec<SessionRow> = serde_json::from_value(error.extra["candidates"].clone()).unwrap();
    assert_eq!(candidates, [sessions.rows[1].clone(), sessions.rows[2].clone()]);
    assert_eq!(error.to_json()["error"], "ambiguous");
}

#[test]
fn candidates_are_written_as_the_caller_sees_rows() {
    let terminals = [named(shell("t2"), "web"), named(shell("t3"), "web")];
    let inside = build(&host(), &terminals, Audience::Inside).find("web").unwrap_err();
    assert_eq!(inside.extra["candidates"][0]["hidden"], false);
    let outside = build(&host(), &terminals, Audience::Outside).find("web").unwrap_err();
    assert!(outside.extra["candidates"][0].get("hidden").is_none());
    assert_eq!(outside.extra["candidates"][1]["id"], "t3");
}

#[test]
fn no_match_is_not_found() {
    let error = sessions().find("nope").unwrap_err();
    assert_eq!(error.code, ErrorCode::NotFound);
    assert!(error.extra.is_empty());
    assert!(error.message.contains("nope"));
}

#[test]
fn names_match_whole_and_exactly() {
    for id in ["ap", "apis", "API", " api", ""] {
        assert_eq!(sessions().find(id).unwrap_err().code, ErrorCode::NotFound, "{id:?}");
    }
}

#[test]
fn rows_carrying_host_address_ids_are_found_by_that_id() {
    // What a caller that merges several computers holds.
    let mut rows = sessions().rows;
    for row in &mut rows {
        row.id = row.qualified_id();
    }
    assert_eq!(find_session(&rows, "mb/t4").unwrap().id, "mb/t4");
    assert_eq!(find_session(&rows, "api").unwrap().id, "mb/t1");
}

#[test]
fn the_same_id_on_two_rows_is_ambiguous() {
    // Two computers' rows merged without the host form: `t4` names both.
    let mut rows = sessions().rows;
    let mut other = rows[3].clone();
    other.host = "studio".to_string();
    rows.push(other);
    let error = find_session(&rows, "t4").unwrap_err();
    assert_eq!(error.code, ErrorCode::Ambiguous);
    assert_eq!(error.extra["candidates"].as_array().unwrap().len(), 2);
    assert_eq!(find_session(&rows, "studio/t4").unwrap().host, "studio");
}

#[test]
fn a_finished_session_is_not_found_but_known_as_not_running() {
    let sessions = build(&host(), &[shell("t1"), named(finished("t2"), "old")], Audience::Inside);
    for id in ["t2", "mb/t2", "old"] {
        assert_eq!(sessions.find(id).unwrap_err().code, ErrorCode::NotFound, "{id}");
        assert!(sessions.is_exited(id), "{id}");
    }
}

#[test]
fn a_running_or_unheard_of_id_is_not_known_as_not_running() {
    let sessions = build(&host(), &[shell("t1"), finished("t2")], Audience::Inside);
    assert!(!sessions.is_exited("t1"));
    assert!(!sessions.is_exited("t3"));
    assert!(!sessions.is_exited("studio/t2"));
    assert!(!sessions.is_exited(""));
}

#[test]
fn a_name_shared_with_a_finished_session_means_the_running_one() {
    let sessions =
        build(&host(), &[named(shell("t1"), "api"), named(finished("t2"), "api")], Audience::Inside);
    assert_eq!(sessions.find("api").unwrap().id, "t1");
    assert!(!sessions.is_exited("api"));
    // The finished one is still reachable by its own address.
    assert!(sessions.is_exited("t2"));
}

#[test]
fn finished_sessions_can_be_matched_on_their_own() {
    let exited =
        [ExitedSession { id: "t2".to_string(), host: "mb".to_string(), name: Some("old".to_string()) }];
    assert!(is_exited(&exited, "t2"));
    assert!(is_exited(&exited, "mb/t2"));
    assert!(is_exited(&exited, "old"));
    assert!(!is_exited(&exited, "t1"));
    assert!(!is_exited(&exited, "studio/t2"));
}

#[test]
fn nfc_composes_decomposed_text_and_changes_nothing_else() {
    assert_ne!(COMPOSED, DECOMPOSED);
    assert_eq!(nfc(DECOMPOSED), COMPOSED);
    assert_eq!(nfc(COMPOSED), COMPOSED);
    assert_eq!(nfc("cafe\u{301} API  x"), "caf\u{e9} API  x");
    assert_eq!(nfc(""), "");
}

#[test]
fn a_name_stored_decomposed_is_found_when_asked_for_composed() {
    let sessions =
        build(&host(), &[named(shell("t1"), DECOMPOSED), named(shell("t2"), "web")], Audience::Inside);
    let row = sessions.find(COMPOSED).unwrap();
    assert_eq!(row.id, "t1");
    // The row keeps the name as the engine has it.
    assert_eq!(row.name.as_deref(), Some(DECOMPOSED));
}

#[test]
fn a_name_stored_composed_is_found_when_asked_for_decomposed() {
    let sessions =
        build(&host(), &[named(shell("t1"), COMPOSED), named(shell("t2"), "web")], Audience::Inside);
    let row = sessions.find(DECOMPOSED).unwrap();
    assert_eq!(row.id, "t1");
    assert_eq!(row.name.as_deref(), Some(COMPOSED));
}

#[test]
fn names_that_are_the_same_text_in_two_forms_are_ambiguous() {
    let sessions =
        build(&host(), &[named(shell("t1"), COMPOSED), named(shell("t2"), DECOMPOSED)], Audience::Inside);
    for wanted in [COMPOSED, DECOMPOSED] {
        let error = sessions.find(wanted).unwrap_err();
        assert_eq!(error.code, ErrorCode::Ambiguous);
        let names: Vec<&str> = error.extra["candidates"]
            .as_array()
            .unwrap()
            .iter()
            .map(|row| row["name"].as_str().unwrap())
            .collect();
        assert_eq!(names, [COMPOSED, DECOMPOSED]);
    }
}

#[test]
fn a_finished_session_is_known_by_its_name_in_either_form() {
    let exited = [
        ExitedSession { id: "t1".to_string(), host: "mb".to_string(), name: Some(DECOMPOSED.to_string()) },
        ExitedSession { id: "t2".to_string(), host: "mb".to_string(), name: Some("caf\u{e9}".to_string()) },
    ];
    assert!(is_exited(&exited, COMPOSED));
    assert!(is_exited(&exited, "cafe\u{301}"));
}
