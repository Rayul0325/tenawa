//! The holder of a captured window, and the decision which captured
//! sessions lost theirs.
//!
//! The process that keeps a window attached to its captured session (the
//! `capture run` process) is the session's *holder*. It writes itself into
//! the engine label [`LABEL_HOLDER`] when it starts the session. When the
//! window goes away the holder ends the session itself; when the holder was
//! killed before it could, the service finds the session with
//! [`sessions_without_holder`] and ends it. The holder also removes the
//! record of its session from the engine once the session has ended; a
//! record it left behind the service finds with [`records_without_holder`].
//!
//! # The label value
//!
//! The value of [`LABEL_HOLDER`] is the holder's process id on this computer
//! as a decimal number, nothing else: `48213`. Anything else is a value this
//! version does not understand.

#[cfg(unix)]
use rustix::io::Errno;
#[cfg(unix)]
use rustix::process::{Pid, test_kill_process};
use std::collections::BTreeMap;
use std::fmt;
use tenawa_core::engine::{LABEL_HOLDER, LABEL_KEPT, LABEL_ORIGIN, ORIGIN_CAPTURED};
use tenawa_engine::Terminal;

/// The value of [`LABEL_KEPT`] that means "keep this session".
pub const KEPT_VALUE: &str = "true";

/// The process holding a captured window.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Holder {
    /// Its process id on this computer.
    pub pid: u32,
}

impl Holder {
    /// The holder that is the process with this id.
    pub fn new(pid: u32) -> Holder {
        Holder { pid }
    }

    /// Read a [`LABEL_HOLDER`] value. `None` for anything that is not a
    /// process id written as a plain decimal number.
    pub fn parse(value: &str) -> Option<Holder> {
        if value.is_empty() || !value.bytes().all(|byte| byte.is_ascii_digit()) {
            return None;
        }
        value.parse().ok().filter(|pid| *pid != 0).map(Holder::new)
    }

    /// The holder named by a session's labels, if they name one.
    pub fn from_labels(labels: &BTreeMap<String, String>) -> Option<Holder> {
        labels.get(LABEL_HOLDER).and_then(|value| Holder::parse(value))
    }

    /// Whether this holder's process exists right now. This asks the
    /// operating system; it is the usual answer to the question
    /// [`sessions_without_holder`] asks.
    #[cfg(unix)]
    pub fn is_alive(&self) -> bool {
        let Some(pid) = i32::try_from(self.pid).ok().and_then(Pid::from_raw) else { return false };
        // Signal 0 delivers nothing; it only says whether the process is
        // there. "Not permitted" means it is, under another account.
        match test_kill_process(pid) {
            Ok(()) => true,
            Err(error) => error == Errno::PERM,
        }
    }
}

impl Holder {
    /// Whether this holder's process exists right now. On Windows nothing can
    /// be told (and no window is captured there yet, so no session names a
    /// holder): the answer is "yes", so that nothing is ever ended on the
    /// strength of a holder that was only not looked for.
    // PLACEHOLDER, not a check (decision 0097): it always says "alive". Replace it before capture runs here.
    #[cfg(windows)]
    pub fn is_alive(&self) -> bool {
        true
    }
}

impl fmt::Display for Holder {
    /// The [`LABEL_HOLDER`] value.
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "{}", self.pid)
    }
}

/// The labels capture puts on the session it starts: where it came from and
/// who holds its window.
pub fn captured_labels(holder: Holder) -> BTreeMap<String, String> {
    BTreeMap::from([
        (LABEL_ORIGIN.to_string(), ORIGIN_CAPTURED.to_string()),
        (LABEL_HOLDER.to_string(), holder.to_string()),
    ])
}

/// Whether these labels say the session came from capture.
pub fn is_captured(labels: &BTreeMap<String, String>) -> bool {
    labels.get(LABEL_ORIGIN).is_some_and(|origin| origin == ORIGIN_CAPTURED)
}

/// Whether these labels say the session should outlive its window.
pub fn is_kept(labels: &BTreeMap<String, String>) -> bool {
    labels.get(LABEL_KEPT).is_some_and(|kept| kept == KEPT_VALUE)
}

/// The captured sessions that must be ended because nothing holds their
/// window any more: live, captured, not kept, and their holder is gone.
/// Returns their addresses, in the order given.
///
/// `holder_alive` answers "does this holder still exist" (normally
/// [`Holder::is_alive`]). The decision itself does no I/O.
///
/// A captured session whose holder label is missing or unreadable is left
/// alone: this function ends a session only when it knows its holder is gone.
pub fn sessions_without_holder<'a>(
    sessions: impl IntoIterator<Item = &'a Terminal>,
    holder_alive: impl Fn(&Holder) -> bool,
) -> Vec<String> {
    sessions
        .into_iter()
        .filter(|session| session.is_live() && is_captured(&session.labels) && !is_kept(&session.labels))
        .filter(|session| Holder::from_labels(&session.labels).is_some_and(|holder| !holder_alive(&holder)))
        .map(|session| session.address.clone())
        .collect()
}

/// The records of captured sessions that have ended and that nothing needs
/// any more: finished, captured, and their holder is gone. Returns their
/// addresses, in the order given.
///
/// A holder that is still there may be about to read the record (the exit
/// code its window must end with) and removes it itself; so, as in
/// [`sessions_without_holder`], a record is named only when its holder is
/// known to be gone. Whether the session was kept makes no difference once
/// it has ended.
pub fn records_without_holder<'a>(
    sessions: impl IntoIterator<Item = &'a Terminal>,
    holder_alive: impl Fn(&Holder) -> bool,
) -> Vec<String> {
    sessions
        .into_iter()
        .filter(|session| session.is_finished() && is_captured(&session.labels))
        .filter(|session| Holder::from_labels(&session.labels).is_some_and(|holder| !holder_alive(&holder)))
        .map(|session| session.address.clone())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::{Command, Stdio};

    fn session(address: &str, state: &str, labels: &[(&str, &str)]) -> Terminal {
        let labels: BTreeMap<&str, &str> = labels.iter().copied().collect();
        Terminal::from_raw(serde_json::json!({"address": address, "state": state, "labels": labels})).unwrap()
    }

    const CAPTURED: (&str, &str) = (LABEL_ORIGIN, ORIGIN_CAPTURED);

    fn decide(sessions: &[Terminal], dead: &[u32]) -> Vec<String> {
        sessions_without_holder(sessions, |holder| !dead.contains(&holder.pid))
    }

    #[test]
    fn the_label_value_is_a_plain_process_id() {
        assert_eq!(Holder::new(48213).to_string(), "48213");
        assert_eq!(Holder::parse("48213"), Some(Holder::new(48213)));
        assert_eq!(Holder::parse(&Holder::new(1).to_string()), Some(Holder::new(1)));
        for unreadable in ["", "0", "-5", "+5", " 5", "5 ", "5.0", "0x10", "pid:5", "99999999999", "five"] {
            assert_eq!(Holder::parse(unreadable), None, "{unreadable:?}");
        }
    }

    #[test]
    fn capture_labels_name_origin_and_holder() {
        let labels = captured_labels(Holder::new(77));
        assert_eq!(labels.len(), 2);
        // The whole map: a captured session carries no label of the Herdr app's.
        assert_eq!(
            labels,
            BTreeMap::from([
                ("tenawa.origin".to_string(), "captured".to_string()),
                ("tenawa.holder".to_string(), "77".to_string()),
            ])
        );
        assert_eq!(labels.get("tenawa.origin").map(String::as_str), Some("captured"));
        assert_eq!(labels.get("tenawa.holder").map(String::as_str), Some("77"));
        assert!(is_captured(&labels) && !is_kept(&labels));
        assert_eq!(Holder::from_labels(&labels), Some(Holder::new(77)));
    }

    #[test]
    fn only_the_word_true_means_kept() {
        let kept = |value: &str| is_kept(&BTreeMap::from([(LABEL_KEPT.to_string(), value.to_string())]));
        assert!(kept("true"));
        for other in ["", "false", "True", "1", "yes"] {
            assert!(!kept(other), "{other:?}");
        }
        assert!(!is_kept(&BTreeMap::new()));
    }

    #[test]
    fn a_captured_session_whose_holder_is_gone_is_ended() {
        let sessions = [session("t1", "live", &[CAPTURED, (LABEL_HOLDER, "100")])];
        assert_eq!(decide(&sessions, &[100]), ["t1"]);
    }

    #[test]
    fn a_living_holder_keeps_its_session() {
        let sessions = [session("t1", "live", &[CAPTURED, (LABEL_HOLDER, "100")])];
        assert!(decide(&sessions, &[]).is_empty());
        assert!(decide(&sessions, &[101]).is_empty());
    }

    #[test]
    fn a_kept_session_stays_even_without_its_holder() {
        let sessions = [session("t1", "live", &[CAPTURED, (LABEL_HOLDER, "100"), (LABEL_KEPT, "true")])];
        assert!(decide(&sessions, &[100]).is_empty());
        // Any other value of the label is not "kept".
        let sessions = [session("t1", "live", &[CAPTURED, (LABEL_HOLDER, "100"), (LABEL_KEPT, "false")])];
        assert_eq!(decide(&sessions, &[100]), ["t1"]);
    }

    #[test]
    fn sessions_that_are_not_captured_are_never_ended() {
        let sessions = [
            session("t1", "live", &[(LABEL_ORIGIN, "opened"), (LABEL_HOLDER, "100")]),
            session("t2", "live", &[(LABEL_HOLDER, "100")]),
            session("t3", "live", &[]),
        ];
        assert!(decide(&sessions, &[100]).is_empty());
    }

    #[test]
    fn a_finished_session_needs_no_ending() {
        let sessions = [
            session("t1", "finished", &[CAPTURED, (LABEL_HOLDER, "100")]),
            session("t2", "hibernating", &[CAPTURED, (LABEL_HOLDER, "100")]),
        ];
        assert!(decide(&sessions, &[100]).is_empty());
    }

    #[test]
    fn a_missing_or_unreadable_holder_is_left_alone() {
        let sessions = [
            session("t1", "live", &[CAPTURED]),
            session("t2", "live", &[CAPTURED, (LABEL_HOLDER, "who knows")]),
            session("t3", "live", &[CAPTURED, (LABEL_HOLDER, "0")]),
        ];
        // Even when every holder anyone asks about is reported gone.
        assert!(sessions_without_holder(&sessions, |_| false).is_empty());
    }

    fn records(sessions: &[Terminal], dead: &[u32]) -> Vec<String> {
        records_without_holder(sessions, |holder| !dead.contains(&holder.pid))
    }

    #[test]
    fn the_record_of_an_ended_captured_session_whose_holder_is_gone_is_named_kept_or_not() {
        let sessions = [
            session("t2", "finished", &[CAPTURED, (LABEL_HOLDER, "100"), (LABEL_KEPT, "true")]),
            session("t1", "finished", &[CAPTURED, (LABEL_HOLDER, "100")]),
        ];
        assert_eq!(records(&sessions, &[100]), ["t2", "t1"]);
    }

    #[test]
    fn the_record_of_a_session_that_has_not_ended_is_never_named() {
        let sessions = [
            session("t1", "live", &[CAPTURED, (LABEL_HOLDER, "100")]),
            session("t2", "hibernating", &[CAPTURED, (LABEL_HOLDER, "100")]),
        ];
        assert!(records(&sessions, &[100]).is_empty());
    }

    #[test]
    fn a_record_whose_holder_is_there_or_cannot_be_read_is_left_alone() {
        let sessions = [
            session("t1", "finished", &[CAPTURED, (LABEL_HOLDER, "100")]),
            session("t2", "finished", &[CAPTURED]),
            session("t3", "finished", &[CAPTURED, (LABEL_HOLDER, "who knows")]),
        ];
        // The holder of `t1` may still read what its session ended with.
        assert!(records(&sessions, &[101]).is_empty());
        // Even when every holder anyone asks about is reported gone, a
        // record that names none is not touched.
        assert_eq!(records_without_holder(&sessions, |_| false), ["t1"]);
    }

    #[test]
    fn records_of_sessions_that_were_not_captured_are_never_named() {
        let sessions = [
            session("t1", "finished", &[(LABEL_ORIGIN, "opened"), (LABEL_HOLDER, "100")]),
            session("t2", "finished", &[(LABEL_HOLDER, "100")]),
            session("t3", "finished", &[]),
        ];
        assert!(records(&sessions, &[100]).is_empty());
    }

    #[test]
    fn every_case_at_once_in_the_order_given() {
        let sessions = [
            session("t9", "live", &[CAPTURED, (LABEL_HOLDER, "9")]),
            session("t1", "live", &[CAPTURED, (LABEL_HOLDER, "1")]),
            session("t2", "live", &[CAPTURED, (LABEL_HOLDER, "2"), (LABEL_KEPT, "true")]),
            session("t3", "live", &[(LABEL_ORIGIN, "opened")]),
            session("t4", "finished", &[CAPTURED, (LABEL_HOLDER, "4")]),
            session("t5", "live", &[CAPTURED, (LABEL_HOLDER, "5")]),
        ];
        assert_eq!(decide(&sessions, &[9, 1, 2, 4]), ["t9", "t1"]);
        assert!(decide(&[], &[1]).is_empty());
    }

    #[test]
    fn the_decision_asks_about_a_holder_only_when_the_answer_matters() {
        let asked = std::cell::RefCell::new(Vec::new());
        let sessions = [
            session("t1", "live", &[CAPTURED, (LABEL_HOLDER, "1")]),
            session("t2", "live", &[CAPTURED, (LABEL_HOLDER, "2"), (LABEL_KEPT, "true")]),
            session("t3", "live", &[(LABEL_ORIGIN, "opened"), (LABEL_HOLDER, "3")]),
            session("t4", "finished", &[CAPTURED, (LABEL_HOLDER, "4")]),
        ];
        sessions_without_holder(&sessions, |holder| {
            asked.borrow_mut().push(holder.pid);
            true
        });
        assert_eq!(*asked.borrow(), [1]);
    }

    #[test]
    fn a_real_process_is_alive_until_it_is_gone() {
        assert!(Holder::new(std::process::id()).is_alive());
        let mut child = Command::new("/bin/sh")
            .args(["-c", "exec sleep 30"])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let holder = Holder::new(child.id());
        assert!(holder.is_alive());
        child.kill().unwrap();
        child.wait().unwrap();
        assert!(!holder.is_alive(), "a process that was killed and collected is gone");
        // Process 1 belongs to the system: it exists although it may not be signalled.
        assert!(Holder::new(1).is_alive());
        // Not a process id at all.
        assert!(!Holder::new(0).is_alive());
        assert!(!Holder::new(u32::MAX).is_alive());
    }
}
