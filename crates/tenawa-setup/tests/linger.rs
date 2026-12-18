#![cfg(unix)]
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
//! Lingering: how setup reads it (one read-only call of `loginctl`, found
//! through the `PATH` of the place, never the real one) and how the setup
//! record remembers that it was seen turned on while setup ran.

mod support;

use std::fs;
use support::{Fake, Scratch, failed, said};
use tenawa_setup::autostart::{Linger, linger};
use tenawa_setup::made::{RECORD_FILE, linger_turned_on, remember_linger_turned_on};
use tenawa_setup::{Os, RunError};

/// The state `loginctl show-user <uid> -p Linger` is asked for, on a computer
/// with a stand-in `loginctl` and a boundary that answers `answer`.
fn read_with(
    os: Os,
    loginctl: bool,
    answer: impl Fn(&str) -> Result<tenawa_setup::Ran, RunError>,
) -> (Linger, Vec<String>) {
    let scratch = Scratch::new();
    if loginctl {
        scratch.stand_in("loginctl");
    }
    let fake = Fake::new(move |line, _| answer(line));
    let env = scratch.env(&[]);
    let lookup = |key: &str| env.get(key).cloned();
    let place = scratch.place(&lookup, &fake, os);
    (linger(&place), fake.runs())
}

#[test]
fn what_loginctl_says_is_what_is_known_and_nothing_else_is() {
    let uid = support::UID.get();
    let ask = format!("loginctl show-user {uid} -p Linger");
    for (stdout, expected) in [
        ("Linger=yes\n", Linger::On),
        ("Linger=no\n", Linger::Off),
        // Something else, nothing, or two answers: not known.
        ("Linger=maybe\n", Linger::Unknown),
        ("", Linger::Unknown),
        ("Linger=yes\nLinger=no\n", Linger::Unknown),
    ] {
        let (seen, runs) = read_with(Os::Linux, true, |_| Ok(said(stdout)));
        assert_eq!(seen, expected, "{stdout:?}");
        assert_eq!(runs, std::slice::from_ref(&ask), "one read-only call: {runs:?}");
    }
}

#[test]
fn a_loginctl_that_fails_or_does_not_answer_gives_no_answer() {
    let (seen, runs) = read_with(Os::Linux, true, |_| Ok(failed(1, "Failed to connect to bus")));
    assert_eq!(seen, Linger::Unknown);
    assert_eq!(runs.len(), 1);
    let timed_out = |_: &str| {
        Err(RunError::TimedOut {
            program: "loginctl".into(),
            limit: std::time::Duration::from_secs(5),
            said: None,
        })
    };
    assert_eq!(read_with(Os::Linux, true, timed_out).0, Linger::Unknown);
    let cannot_start =
        |_: &str| Err(RunError::Start { program: "loginctl".into(), problem: "denied".into() });
    assert_eq!(read_with(Os::Linux, true, cannot_start).0, Linger::Unknown);
}

#[test]
fn without_a_loginctl_on_the_path_nothing_is_run_and_nothing_is_known() {
    let (seen, runs) = read_with(Os::Linux, false, |line| panic!("nothing was to be run, but `{line}` was"));
    assert_eq!(seen, Linger::Unknown);
    assert!(runs.is_empty(), "{runs:?}");
}

#[test]
fn macos_is_not_asked() {
    let (seen, runs) = read_with(Os::MacOs, true, |line| panic!("nothing was to be run, but `{line}` was"));
    assert_eq!(seen, Linger::Unknown);
    assert!(runs.is_empty(), "{runs:?}");
}

#[test]
fn the_record_remembers_that_lingering_was_turned_on_and_an_old_record_reads_as_not_seen() {
    let scratch = Scratch::new();
    let fake = Fake::untouched();
    let env = scratch.env(&[]);
    let lookup = |key: &str| env.get(key).cloned();
    let place = scratch.place(&lookup, &fake, Os::Linux);
    // No record: not seen.
    assert!(!linger_turned_on(&place));
    // An old record, written before this entry existed, loads and says "not seen".
    fs::create_dir_all(&place.dirs.data).unwrap();
    fs::write(place.dirs.data.join(RECORD_FILE), "loaded\tservice\nengine-start\tchosen\n").unwrap();
    assert!(!linger_turned_on(&place));
    // Another value of the same word is no sign that lingering was turned on.
    fs::write(place.dirs.data.join(RECORD_FILE), "linger\tsomething-else\n").unwrap();
    assert!(!linger_turned_on(&place));
    fs::write(place.dirs.data.join(RECORD_FILE), "loaded\tservice\nengine-start\tchosen\n").unwrap();
    // Written, it is read back, once however often, and the rest of the record stays.
    remember_linger_turned_on(&place).unwrap();
    remember_linger_turned_on(&place).unwrap();
    assert!(linger_turned_on(&place));
    let record = fs::read_to_string(place.dirs.data.join(RECORD_FILE)).unwrap();
    assert_eq!(record, "loaded\tservice\nengine-start\tchosen\nlinger\tturned-on\n");
}

#[test]
fn a_record_that_cannot_be_read_says_nothing_of_lingering_and_is_not_written_over() {
    let scratch = Scratch::new();
    let fake = Fake::untouched();
    let env = scratch.env(&[]);
    let lookup = |key: &str| env.get(key).cloned();
    let place = scratch.place(&lookup, &fake, Os::Linux);
    fs::create_dir_all(&place.dirs.data).unwrap();
    fs::write(place.dirs.data.join(RECORD_FILE), b"\xff\xfe not text").unwrap();
    assert!(!linger_turned_on(&place));
    assert!(remember_linger_turned_on(&place).is_err());
    assert_eq!(fs::read(place.dirs.data.join(RECORD_FILE)).unwrap(), b"\xff\xfe not text");
}

#[test]
fn a_loginctl_that_fails_is_not_believed_even_when_it_printed_a_linger_line() {
    for (code, stdout) in [(1, "Linger=yes\n"), (1, "Linger=no\n"), (127, "Linger=yes\n")] {
        let (seen, runs) = read_with(Os::Linux, true, |_| {
            Ok(tenawa_setup::Ran { code: Some(code), stdout: stdout.to_string(), stderr: "no".to_string() })
        });
        assert_eq!(seen, Linger::Unknown, "exit {code} with {stdout:?}");
        assert_eq!(runs.len(), 1);
    }
    // A program ended by a signal has no exit code at all.
    let (seen, _) = read_with(Os::Linux, true, |_| {
        Ok(tenawa_setup::Ran { code: None, stdout: "Linger=yes\n".to_string(), stderr: String::new() })
    });
    assert_eq!(seen, Linger::Unknown);
}

/// Setup reads twice. A `loginctl` that never answers (a real program of the
/// scratch computer, run by the real boundary, that sleeps) is given up on
/// after the limit of one read each time: the two reads together stay far
/// below the ten seconds that two reads of five seconds each would take.
#[test]
fn two_reads_of_a_loginctl_that_never_answers_are_bounded_by_two_short_limits() {
    use std::time::{Duration, Instant};
    use tenawa_setup::System;
    let scratch = Scratch::new();
    scratch.script("loginctl", "exec /bin/sleep 30\n");
    let env = scratch.env(&[]);
    let lookup = |key: &str| env.get(key).cloned();
    let place = scratch.place(&lookup, &System, Os::Linux);
    let started = Instant::now();
    assert_eq!(linger(&place), Linger::Unknown);
    let first = started.elapsed();
    assert_eq!(linger(&place), Linger::Unknown);
    let both = started.elapsed();
    assert!(first >= Duration::from_secs(1), "the limit was waited for: {first:?}");
    assert!(first < Duration::from_millis(3500), "one read: {first:?}");
    assert!(both < Duration::from_secs(6), "two reads: {both:?}");
}
