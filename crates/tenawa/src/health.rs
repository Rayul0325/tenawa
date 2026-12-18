//! What the service remembers about itself for `tenawa status`: when it
//! started and the last thing that went wrong in the background.
//!
//! Something that went wrong is said in one of two ways. [`Health::problem`]
//! is for what happened at one moment: it stays the last problem until
//! another one is said. [`Health::standing`] is for what is wrong for as
//! long as its cause lasts: whoever said it takes it back with
//! [`Health::resolved`], and then it is not shown any more.
//! ([`Health::standing_again`] is the same for what is tried, and fails,
//! again and again: it carries the time of the last try.)
//!
//! It also keeps one time, in memory only: when a request last came in by
//! the outside address's host name ([`Health::outside_request`]). Nothing
//! else about that request is kept.

use serde_json::{Value, json};
use std::sync::{Arc, Mutex, PoisonError};
use tenawa_store::chrono::{DateTime, Utc};
use tenawa_tools::{Clock, rfc3339};

/// Something that went wrong in the background.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Problem {
    pub at: DateTime<Utc>,
    /// One sentence. Never a secret and never screen text.
    pub message: String,
}

/// The service's own record of how it is doing. Shared by its jobs.
pub struct Health {
    clock: Arc<dyn Clock>,
    started: DateTime<Utc>,
    record: Mutex<Record>,
}

#[derive(Default)]
struct Record {
    /// The last thing that went wrong, unless it was taken back.
    last: Option<Problem>,
    /// What is wrong until it is taken back, the oldest first.
    standing: Vec<Problem>,
    /// When a request last came in by the outside address's host name,
    /// since the service started. Only the time: not the path, not who.
    last_outside_request: Option<DateTime<Utc>>,
}

impl std::fmt::Debug for Health {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.debug_struct("Health").field("started", &self.started).finish_non_exhaustive()
    }
}

impl Health {
    /// The record of a service that starts now.
    pub fn new(clock: Arc<dyn Clock>) -> Health {
        let started = clock.now();
        Health { clock, started, record: Mutex::new(Record::default()) }
    }

    fn record(&self) -> std::sync::MutexGuard<'_, Record> {
        self.record.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// When the service started.
    pub fn started(&self) -> DateTime<Utc> {
        self.started
    }

    /// Remember that something went wrong now. Returns whether this is news:
    /// `false` when the last problem had the same words.
    pub fn problem(&self, message: impl Into<String>) -> bool {
        let message = message.into();
        let mut record = self.record();
        let news = record.last.as_ref().is_none_or(|before| before.message != message);
        record.last = Some(Problem { at: self.clock.now(), message });
        news
    }

    /// Remember that something is wrong from now on, until
    /// [`Health::resolved`] is told the same words. Returns whether this is
    /// news: `false` when it stands already.
    pub fn standing(&self, message: impl Into<String>) -> bool {
        let problem = Problem { at: self.clock.now(), message: message.into() };
        let mut record = self.record();
        if record.standing.iter().any(|standing| standing.message == problem.message) {
            return false;
        }
        record.standing.push(problem.clone());
        record.last = Some(problem);
        true
    }

    /// The same as [`Health::standing`] for what is found wrong again at
    /// every try: it stands with the time of this try, and is the last
    /// problem again whatever was said in between. Returns whether this is
    /// news: `false` when it stood already.
    pub fn standing_again(&self, message: impl Into<String>) -> bool {
        let problem = Problem { at: self.clock.now(), message: message.into() };
        let mut record = self.record();
        let before = record.standing.len();
        record.standing.retain(|standing| standing.message != problem.message);
        let news = record.standing.len() == before;
        record.standing.push(problem.clone());
        record.last = Some(problem);
        news
    }

    /// What [`Health::standing`] was told with these words is over: it is
    /// not the last problem any more. What else still stands is (the
    /// newest of it).
    pub fn resolved(&self, message: &str) {
        let mut record = self.record();
        record.standing.retain(|standing| standing.message != message);
        if record.last.as_ref().is_some_and(|last| last.message == message) {
            record.last = record.standing.last().cloned();
        }
    }

    /// Remember that a request came in by the outside address's host name
    /// now. Only the time is kept.
    pub fn outside_request(&self) {
        self.record().last_outside_request = Some(self.clock.now());
    }

    /// When a request last came in by the outside address's host name,
    /// since the service started. `None` when none has.
    pub fn last_outside_request(&self) -> Option<DateTime<Utc>> {
        self.record().last_outside_request
    }

    /// That time as RFC 3339, or `null`.
    pub fn last_outside_request_json(&self) -> Value {
        self.last_outside_request().map_or(Value::Null, |at| json!(rfc3339(at)))
    }

    /// The last thing that went wrong.
    pub fn last_error(&self) -> Option<Problem> {
        self.record().last.clone()
    }

    /// The last problem as `{at, message}`, or `null`.
    pub fn last_error_json(&self) -> Value {
        match self.last_error() {
            Some(problem) => json!({"at": rfc3339(problem.at), "message": problem.message}),
            None => Value::Null,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;
    use tenawa_tools::ManualClock;

    #[test]
    fn the_last_problem_is_kept_with_its_time() {
        let start = DateTime::parse_from_rfc3339("2026-03-01T10:00:00Z").unwrap().with_timezone(&Utc);
        let clock = Arc::new(ManualClock::new(start));
        let health = Health::new(clock.clone());
        assert_eq!(health.started(), start);
        assert_eq!(health.last_error(), None);
        assert_eq!(health.last_error_json(), Value::Null);

        clock.advance(Duration::from_secs(5));
        assert!(health.problem("the engine did not start"));
        clock.advance(Duration::from_secs(5));
        assert!(!health.problem("the engine did not start"), "the same words are not news");
        assert_eq!(
            health.last_error_json(),
            json!({"at": "2026-03-01T10:00:10Z", "message": "the engine did not start"})
        );
        assert!(health.problem("something else"));
    }

    #[test]
    fn the_last_request_by_the_outside_name_is_only_a_time() {
        let start = DateTime::parse_from_rfc3339("2026-03-01T10:00:00Z").unwrap().with_timezone(&Utc);
        let clock = Arc::new(ManualClock::new(start));
        let health = Health::new(clock.clone());
        assert_eq!(health.last_outside_request(), None);
        assert_eq!(health.last_outside_request_json(), Value::Null);

        clock.advance(Duration::from_secs(5));
        health.outside_request();
        clock.advance(Duration::from_secs(5));
        health.outside_request();
        assert_eq!(health.last_outside_request_json(), json!("2026-03-01T10:00:10Z"));
        // It is not a problem and does not show as one.
        assert_eq!(health.last_error(), None);
    }

    #[test]
    fn what_is_wrong_for_a_while_is_shown_until_it_is_taken_back() {
        let start = DateTime::parse_from_rfc3339("2026-03-01T10:00:00Z").unwrap().with_timezone(&Utc);
        let clock = Arc::new(ManualClock::new(start));
        let health = Health::new(clock.clone());
        let shown = || health.last_error().map(|problem| problem.message);

        assert!(health.standing("the ledger cannot be written"));
        clock.advance(Duration::from_secs(5));
        assert!(!health.standing("the ledger cannot be written"), "it stands already");
        assert_eq!(
            health.last_error_json(),
            json!({"at": "2026-03-01T10:00:00Z", "message": "the ledger cannot be written"}),
            "since when it is wrong"
        );
        assert!(health.standing("the targets cannot be read"));
        assert_eq!(shown().as_deref(), Some("the targets cannot be read"));
        // The newer one is over: the older one still stands, and is shown.
        health.resolved("the targets cannot be read");
        assert_eq!(shown().as_deref(), Some("the ledger cannot be written"));
        health.resolved("the ledger cannot be written");
        assert_eq!(shown(), None);
        assert!(health.standing("the ledger cannot be written"), "news again when it comes back");

        // Taking back what is not the last problem leaves the last problem.
        assert!(health.problem("the engine did not start"));
        health.resolved("the ledger cannot be written");
        assert_eq!(shown().as_deref(), Some("the engine did not start"));
        // And words nobody said take nothing back.
        health.resolved("never said");
        assert_eq!(shown().as_deref(), Some("the engine did not start"));
    }

    #[test]
    fn what_fails_at_every_try_stands_with_the_time_of_the_last_try() {
        let start = DateTime::parse_from_rfc3339("2026-03-01T10:00:00Z").unwrap().with_timezone(&Utc);
        let clock = Arc::new(ManualClock::new(start));
        let health = Health::new(clock.clone());
        let shown = || health.last_error_json();

        assert!(health.standing("the ledger cannot be written"));
        clock.advance(Duration::from_secs(5));
        assert!(health.standing_again("the engine could not be started"), "news the first time");
        assert_eq!(
            shown(),
            json!({"at": "2026-03-01T10:00:05Z", "message": "the engine could not be started"})
        );
        // Something else is said in between; the next try fails as well:
        // it is the last problem again, with the time of that try.
        clock.advance(Duration::from_secs(5));
        assert!(health.problem("deleting old history failed"));
        clock.advance(Duration::from_secs(5));
        assert!(!health.standing_again("the engine could not be started"), "it stood already");
        assert_eq!(
            shown(),
            json!({"at": "2026-03-01T10:00:15Z", "message": "the engine could not be started"})
        );
        // It stands once, however often it was found: taken back once, it
        // is gone, and what stands underneath shows again.
        health.resolved("the engine could not be started");
        assert_eq!(shown(), json!({"at": "2026-03-01T10:00:00Z", "message": "the ledger cannot be written"}));
        health.resolved("the ledger cannot be written");
        assert_eq!(shown(), Value::Null);
    }
}
