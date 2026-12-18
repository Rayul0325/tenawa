//! "Since": when the service saw each session enter the state it is in.
//!
//! The tracker is fed with observations: each time something lists this
//! computer's sessions (a tool call, or a part of the service that follows
//! the engine's changes) it hands the picture to [`SinceTracker::observe`]
//! together with the time. The tracker keeps, per session, the state it last
//! saw and when it first saw that state:
//!
//! - a session seen for the first time has no "since": it may have been in
//!   that state for a long time already;
//! - a session whose state differs from the one seen before gets the time of
//!   this observation;
//! - a session that is not in the picture any more is forgotten.
//!
//! The clock is not read here: the time comes with the observation.

use std::collections::BTreeMap;
use std::sync::{Mutex, PoisonError};
use tenawa_store::chrono::{DateTime, Utc};

struct Seen {
    state: String,
    since: Option<DateTime<Utc>>,
}

/// See the module documentation. Shared by everything that observes this
/// computer's sessions.
#[derive(Default)]
pub struct SinceTracker {
    seen: Mutex<BTreeMap<String, Seen>>,
}

impl std::fmt::Debug for SinceTracker {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.debug_struct("SinceTracker").finish_non_exhaustive()
    }
}

impl SinceTracker {
    pub fn new() -> SinceTracker {
        SinceTracker::default()
    }

    /// The complete picture of this computer's running sessions at `now`:
    /// `(address, state word)` of every one of them.
    pub fn observe<'a>(&self, sessions: impl IntoIterator<Item = (&'a str, &'a str)>, now: DateTime<Utc>) {
        let mut seen = self.seen.lock().unwrap_or_else(PoisonError::into_inner);
        let mut picture = BTreeMap::new();
        for (address, state) in sessions {
            let since = match seen.get(address) {
                Some(before) if before.state == state => before.since,
                Some(_) => Some(now),
                None => None,
            };
            picture.insert(address.to_string(), Seen { state: state.to_string(), since });
        }
        *seen = picture;
    }

    /// When the session at `address` was seen entering its state.
    pub fn since(&self, address: &str) -> Option<DateTime<Utc>> {
        self.seen.lock().unwrap_or_else(PoisonError::into_inner).get(address).and_then(|seen| seen.since)
    }

    /// Every known "since", keyed by address, as RFC 3339 text (the shape
    /// `tenawa_session::HostContext::since` takes).
    pub fn all(&self) -> BTreeMap<String, String> {
        let seen = self.seen.lock().unwrap_or_else(PoisonError::into_inner);
        seen.iter()
            .filter_map(|(address, seen)| {
                seen.since.map(|since| (address.clone(), crate::clock::rfc3339(since)))
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tenawa_store::chrono::TimeDelta;

    fn at(seconds: i64) -> DateTime<Utc> {
        let start = DateTime::parse_from_rfc3339("2026-03-01T10:00:00Z").unwrap().with_timezone(&Utc);
        start + TimeDelta::seconds(seconds)
    }

    #[test]
    fn a_session_seen_for_the_first_time_has_no_since() {
        let tracker = SinceTracker::new();
        tracker.observe([("t1", "blocked"), ("t2", "idle")], at(0));
        assert_eq!(tracker.since("t1"), None);
        // Also one that appears later: nobody saw how long it has been like that.
        tracker.observe([("t1", "blocked"), ("t2", "idle"), ("t3", "error")], at(5));
        assert_eq!(tracker.since("t3"), None);
        assert!(tracker.all().is_empty());
    }

    #[test]
    fn a_changed_state_gets_the_time_it_was_seen_and_keeps_it() {
        let tracker = SinceTracker::new();
        tracker.observe([("t1", "working")], at(0));
        tracker.observe([("t1", "blocked")], at(7));
        assert_eq!(tracker.since("t1"), Some(at(7)));
        tracker.observe([("t1", "blocked")], at(30));
        assert_eq!(tracker.since("t1"), Some(at(7)), "the same state keeps its time");
        tracker.observe([("t1", "working")], at(40));
        assert_eq!(tracker.since("t1"), Some(at(40)));
        assert_eq!(tracker.all(), BTreeMap::from([("t1".to_string(), "2026-03-01T10:00:40Z".to_string())]));
    }

    #[test]
    fn a_session_that_left_the_picture_is_forgotten() {
        let tracker = SinceTracker::new();
        tracker.observe([("t1", "working"), ("t2", "working")], at(0));
        tracker.observe([("t1", "done"), ("t2", "done")], at(5));
        tracker.observe([("t2", "done")], at(6));
        assert_eq!(tracker.since("t1"), None);
        assert_eq!(tracker.since("t2"), Some(at(5)));
        // Back again under the same address: seen for the first time.
        tracker.observe([("t1", "idle"), ("t2", "done")], at(9));
        assert_eq!(tracker.since("t1"), None);
    }
}
