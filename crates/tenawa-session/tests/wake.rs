//! What ends a watch: a waiting session that the caller was not told about.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use common::{row_in, shell};
use tenawa_session::{
    MARK_MAX_CHARS, MAX_MARKED, SessionRow, SessionState, WaitMark, waits_for_owner, woke_by,
};

fn waiting(id: &str, since: Option<&str>) -> SessionRow {
    SessionRow { id: id.to_string(), since: since.map(str::to_string), ..row_in(SessionState::Blocked) }
}

fn ids<'a>(rows: &[&'a SessionRow]) -> Vec<&'a str> {
    rows.iter().map(|row| row.id.as_str()).collect()
}

#[test]
fn only_a_blocked_or_error_session_that_the_alerts_watch_waits_for_the_owner() {
    for state in [SessionState::Blocked, SessionState::Error] {
        assert!(waits_for_owner(&row_in(state.clone())), "{state}");
    }
    for state in [
        SessionState::Working,
        SessionState::Done,
        SessionState::Idle,
        SessionState::Unknown,
        SessionState::None,
        SessionState::Exited,
        SessionState::Other("paused".to_string()),
    ] {
        assert!(!waits_for_owner(&row_in(state.clone())), "{state}");
    }
    // The watch rule of the alerts: a session that another session started is answered
    // by that one, and a hidden one is nobody's to be told about.
    let child = SessionRow { parent: Some("t9".to_string()), ..row_in(SessionState::Blocked) };
    assert!(!waits_for_owner(&child));
    let hidden = SessionRow { hidden: Some(true), ..row_in(SessionState::Blocked) };
    assert!(!waits_for_owner(&hidden));
    assert_eq!(shell("t1").address, "t1", "the helpers build what the rule reads");
}

#[test]
fn without_a_mark_every_waiting_session_is_new() {
    let rows = [
        waiting("t1", None),
        SessionRow { state: SessionState::Working, ..waiting("t2", None) },
        waiting("t3", Some("2026-03-01T10:00:10Z")),
    ];
    assert_eq!(ids(&woke_by(&rows, &WaitMark::default())), ["t1", "t3"]);
}

#[test]
fn a_session_named_in_the_mark_is_not_new_and_one_that_waits_again_is() {
    let before = [waiting("t1", Some("2026-03-01T10:00:10Z")), waiting("t2", None)];
    let mark = WaitMark::of(&before);
    assert!(woke_by(&before, &mark).is_empty(), "the ones the mark was made of");

    // Another session starts to wait.
    let more = [before[0].clone(), before[1].clone(), waiting("t3", Some("2026-03-01T10:00:20Z"))];
    assert_eq!(ids(&woke_by(&more, &mark)), ["t3"]);
    // The same session answered and stopped at a question again: it entered its state at another moment.
    let again = [waiting("t1", Some("2026-03-01T10:05:00Z")), before[1].clone()];
    assert_eq!(ids(&woke_by(&again, &mark)), ["t1"]);
    // A session of another computer under the same address is another session.
    let elsewhere = SessionRow { host: "air".to_string(), ..before[0].clone() };
    assert_eq!(ids(&woke_by(&[elsewhere], &mark)), ["t1"]);
}

#[test]
fn a_moment_is_only_told_apart_never_ordered() {
    // A time that is earlier than the one in the mark is as new as a later one: the names are
    // compared for equality, so a computer whose clock is set otherwise is not missed.
    let mark = WaitMark::of(&[waiting("t1", Some("2026-03-01T10:00:10Z"))]);
    for since in
        ["2026-03-01T09:00:00Z", "2026-03-01T10:00:09Z", "2026-03-01T10:00:11Z", "2030-01-01T00:00:00Z"]
    {
        assert_eq!(ids(&woke_by(&[waiting("t1", Some(since))], &mark)), ["t1"], "{since}");
    }
    // And no `since` is a moment too: a session first seen already waiting is told once.
    let first_seen = [waiting("t1", None)];
    let mark = WaitMark::of(&first_seen);
    assert!(woke_by(&first_seen, &mark).is_empty());
    assert_eq!(ids(&woke_by(&first_seen, &WaitMark::default())), ["t1"]);
}

#[test]
fn a_mark_names_only_the_sessions_that_wait() {
    let rows = [
        waiting("t1", None),
        SessionRow { state: SessionState::Done, ..waiting("t2", None) },
        SessionRow { parent: Some("t9".to_string()), ..waiting("t3", None) },
        SessionRow { hidden: Some(true), ..waiting("t4", None) },
    ];
    assert_eq!(WaitMark::of(&rows), WaitMark::of(&rows[..1]));
    assert_eq!(WaitMark::of(&[]).text(), "m", "never empty text, so that it can always be given back");
}

#[test]
fn a_mark_is_text_that_reads_back_and_carries_nothing_of_a_session() {
    let rows = [waiting("t1", Some("2026-03-01T10:00:10Z")), waiting("secret-name", None)];
    let mark = WaitMark::of(&rows);
    let text = mark.text();
    assert_eq!(WaitMark::parse(&text), Some(mark.clone()));
    assert!(
        text.starts_with("m.") && text.chars().all(|c| matches!(c, 'm' | '.' | '0'..='9' | 'a'..='f')),
        "{text}"
    );
    assert!(!text.contains("secret") && !text.contains("2026") && !text.contains("mb"), "{text}");
    // The order the rows come in does not make another mark.
    assert_eq!(WaitMark::of(&[rows[1].clone(), rows[0].clone()]).text(), text);
    // What is made from another computer's rows is another mark.
    let elsewhere: Vec<SessionRow> =
        rows.iter().map(|row| SessionRow { host: "air".to_string(), ..row.clone() }).collect();
    assert_ne!(WaitMark::of(&elsewhere).text(), text);
}

#[test]
fn text_that_no_mark_was_written_as_is_not_read() {
    let name = "0123456789abcdef";
    let two = format!("m.{name}.fedcba9876543210");
    assert!(WaitMark::parse(&two).is_some());
    for text in [
        "",
        "x",
        "m.",
        ".",
        "m..",
        "mm",
        "M",
        "m.0123",
        "m.0123456789ABCDEF",
        "m.0123456789abcdeg",
        "m.0123456789abcdef0",
        "m 0123456789abcdef",
        "m.0123456789abcdef.",
        "m.0123456789abcdef,m.0123456789abcdef",
        "0123456789abcdef",
    ] {
        assert!(WaitMark::parse(text).is_none(), "{text:?}");
    }
}

#[test]
fn a_mark_has_a_bound_and_the_session_beyond_it_wakes_nothing() {
    let rows: Vec<SessionRow> =
        (0..MAX_MARKED + 5).map(|number| waiting(&format!("t{number}"), None)).collect();
    let text = WaitMark::of(&rows).text();
    assert_eq!(text.matches('.').count(), MAX_MARKED);
    assert!(text.len() <= MARK_MAX_CHARS, "{} > {MARK_MAX_CHARS}", text.len());
    assert_eq!(text.len(), MARK_MAX_CHARS, "the longest mark is the bound");
    let mark = WaitMark::parse(&text).unwrap();

    // The five beyond the bound do not wake a watch begun with that mark, call after call.
    for _ in 0..3 {
        assert!(woke_by(&rows, &mark).is_empty());
    }
    // Without a mark the sessions that wake are the ones it names, not the five beyond.
    assert_eq!(woke_by(&rows, &WaitMark::default()).len(), MAX_MARKED);
    // Which ones fall beyond does not depend on the order the rows come in.
    let mut turned = rows.clone();
    turned.reverse();
    assert_eq!(WaitMark::of(&turned), mark);
    assert!(woke_by(&turned, &mark).is_empty());
    // A mark that names more than the bound is not one this wrote.
    let too_many = format!("{text}.0123456789abcdef");
    assert!(WaitMark::parse(&too_many).is_none());
}

#[test]
fn a_new_session_among_the_first_of_a_full_mark_still_wakes_a_watch() {
    let rows: Vec<SessionRow> =
        (0..MAX_MARKED + 5).map(|number| waiting(&format!("t{number}"), None)).collect();
    let mark = WaitMark::of(&rows);
    let mut woke_one = 0;
    for number in 0..40 {
        let new = waiting(&format!("new{number}"), None);
        let mut more = rows.clone();
        more.push(new.clone());
        let woke = woke_by(&more, &mark);
        assert!(woke.len() <= 1, "{number}: {}", woke.len());
        if let Some(row) = woke.first() {
            assert_eq!(row.id, new.id);
            woke_one += 1;
        }
    }
    // Most of them are among the first 200 of 206 by name: they wake the watch.
    assert!(woke_one >= 20, "{woke_one} of 40");
}
