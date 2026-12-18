//! The clock every time-dependent rule reads: limits, timestamps, "since".
//!
//! Logic never asks the system for the time. The entry point passes a
//! [`SystemClock`]; tests pass a [`ManualClock`] and move it by hand.

use std::sync::{Mutex, PoisonError};
use std::time::Duration;
use tenawa_store::chrono::{DateTime, SecondsFormat, TimeDelta, Utc};

/// Where "now" comes from.
pub trait Clock: Send + Sync {
    fn now(&self) -> DateTime<Utc>;
}

/// The system's wall clock. The only place in this crate that reads it.
#[derive(Debug, Clone, Copy, Default)]
pub struct SystemClock;

impl Clock for SystemClock {
    fn now(&self) -> DateTime<Utc> {
        Utc::now()
    }
}

/// A clock that only moves when told to (for tests of anything timed).
#[derive(Debug)]
pub struct ManualClock {
    now: Mutex<DateTime<Utc>>,
}

impl ManualClock {
    pub fn new(now: DateTime<Utc>) -> ManualClock {
        ManualClock { now: Mutex::new(now) }
    }

    /// Jump to `now` (backwards too).
    pub fn set(&self, now: DateTime<Utc>) {
        *self.now.lock().unwrap_or_else(PoisonError::into_inner) = now;
    }

    /// Move forward by `by`.
    pub fn advance(&self, by: Duration) {
        let mut now = self.now.lock().unwrap_or_else(PoisonError::into_inner);
        let step = TimeDelta::from_std(by).unwrap_or(TimeDelta::MAX);
        *now = now.checked_add_signed(step).unwrap_or(DateTime::<Utc>::MAX_UTC);
    }
}

impl Clock for ManualClock {
    fn now(&self) -> DateTime<Utc> {
        *self.now.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// A time as it goes on the wire: RFC 3339 in UTC (`2026-03-01T10:00:00Z`).
pub fn rfc3339(time: DateTime<Utc>) -> String {
    time.to_rfc3339_opts(SecondsFormat::AutoSi, true)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(text: &str) -> DateTime<Utc> {
        DateTime::parse_from_rfc3339(text).unwrap().with_timezone(&Utc)
    }

    #[test]
    fn a_manual_clock_moves_only_when_told() {
        let clock = ManualClock::new(at("2026-03-01T10:00:00Z"));
        assert_eq!(clock.now(), at("2026-03-01T10:00:00Z"));
        assert_eq!(clock.now(), at("2026-03-01T10:00:00Z"));
        clock.advance(Duration::from_millis(1500));
        assert_eq!(clock.now(), at("2026-03-01T10:00:01.500Z"));
        clock.set(at("2026-03-01T09:00:00Z"));
        assert_eq!(clock.now(), at("2026-03-01T09:00:00Z"));
    }

    #[test]
    fn wire_times_are_rfc_3339_utc() {
        assert_eq!(rfc3339(at("2026-03-01T19:00:00+09:00")), "2026-03-01T10:00:00Z");
        assert_eq!(rfc3339(at("2026-03-01T10:00:00.250Z")), "2026-03-01T10:00:00.250Z");
    }

    #[test]
    fn the_system_clock_is_read_in_one_place_only() {
        let source = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
        let forbidden =
            [["::", "now", "("].concat(), ["Instant", "::"].concat(), ["System", "Time"].concat()];
        let mut pending = vec![source];
        while let Some(dir) = pending.pop() {
            for entry in std::fs::read_dir(&dir).unwrap() {
                let path = entry.unwrap().path();
                if path.is_dir() {
                    pending.push(path);
                    continue;
                }
                let text = std::fs::read_to_string(&path).unwrap();
                let code: String = text.lines().filter(|line| !line.trim_start().starts_with("//")).collect();
                let reads: usize = forbidden.iter().map(|word| code.matches(word.as_str()).count()).sum();
                let allowed = if path.ends_with("clock.rs") { 1 } else { 0 };
                assert_eq!(reads, allowed, "{} reads the clock; take a `Clock`", path.display());
            }
        }
    }
}
