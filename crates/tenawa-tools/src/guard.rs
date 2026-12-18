//! The runaway guard: per caller, at most so many changing calls a minute
//! and so many launches an hour.
//!
//! It only stops an accident that repeats the same thing without end; it
//! does not judge what a call does. A refused or failed call is not counted:
//! a call takes its place when it is admitted ([`RunawayGuard::admit`]) and
//! gives it back when it was refused ([`RunawayGuard::release`]). A call
//! that timed out keeps its place: it may have run.
//!
//! The counts live in memory, in the [`crate::Dispatcher`] that owns the
//! guard: calls are counted together only when they go through the same
//! dispatcher.

use std::collections::HashMap;
use std::sync::{Mutex, PoisonError};
use tenawa_core::Effect;
use tenawa_store::LimitSettings;
use tenawa_store::chrono::{DateTime, Utc};

/// The window of the limit on changing calls, in seconds.
pub const CHANGE_WINDOW_S: i64 = 60;
/// The window of the limit on launches, in seconds.
pub const LAUNCH_WINDOW_S: i64 = 60 * 60;

/// A limit is reached: try again after this many seconds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SlowDown {
    pub retry_after_s: u64,
}

/// The place an admitted call holds. Give it back with
/// [`RunawayGuard::release`] when the call did not succeed.
#[derive(Debug, PartialEq, Eq)]
pub struct Ticket {
    caller: String,
    number: u64,
}

#[derive(Default)]
struct Counted {
    /// Admitted changing calls: (ticket number, when).
    changes: Vec<(u64, DateTime<Utc>)>,
    /// Admitted launches: (ticket number, when).
    launches: Vec<(u64, DateTime<Utc>)>,
}

#[derive(Default)]
struct State {
    next: u64,
    callers: HashMap<String, Counted>,
}

/// The runaway guard. See the module documentation.
#[derive(Default)]
pub struct RunawayGuard {
    state: Mutex<State>,
}

impl std::fmt::Debug for RunawayGuard {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.debug_struct("RunawayGuard").finish_non_exhaustive()
    }
}

impl RunawayGuard {
    pub fn new() -> RunawayGuard {
        RunawayGuard::default()
    }

    /// Admit a call of `caller` with this `effect` at `now`, or refuse it
    /// because a limit is reached. A read is always admitted and holds no
    /// place (`Ok(None)`). A limit of 0 is switched off.
    pub fn admit(
        &self,
        caller: &str,
        effect: Effect,
        limits: &LimitSettings,
        now: DateTime<Utc>,
    ) -> Result<Option<Ticket>, SlowDown> {
        if !effect.is_change() {
            return Ok(None);
        }
        let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        let State { next, callers } = &mut *state;
        let counted = callers.entry(caller.to_string()).or_default();
        keep_window(&mut counted.changes, now, CHANGE_WINDOW_S);
        keep_window(&mut counted.launches, now, LAUNCH_WINDOW_S);

        let mut retry_after_s =
            wait_seconds(&counted.changes, limits.changes_per_minute, now, CHANGE_WINDOW_S);
        if effect.is_launch() {
            let launches = wait_seconds(&counted.launches, limits.launches_per_hour, now, LAUNCH_WINDOW_S);
            retry_after_s = retry_after_s.max(launches);
        }
        if retry_after_s > 0 {
            return Err(SlowDown { retry_after_s });
        }

        *next += 1;
        counted.changes.push((*next, now));
        if effect.is_launch() {
            counted.launches.push((*next, now));
        }
        Ok(Some(Ticket { caller: caller.to_string(), number: *next }))
    }

    /// Give back the place of a call that did not succeed.
    pub fn release(&self, ticket: Ticket) {
        let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(counted) = state.callers.get_mut(&ticket.caller) {
            counted.changes.retain(|(number, _)| *number != ticket.number);
            counted.launches.retain(|(number, _)| *number != ticket.number);
        }
    }
}

/// Keep only the calls inside the window that ends at `now`. A call dated
/// after `now` (the clock was set back) counts as nothing.
fn keep_window(calls: &mut Vec<(u64, DateTime<Utc>)>, now: DateTime<Utc>, window_s: i64) {
    calls.retain(|(_, at)| {
        let age_ms = now.signed_duration_since(*at).num_milliseconds();
        (0..window_s * 1000).contains(&age_ms)
    });
}

/// Whole seconds until a place is free; 0 when the limit is not reached or
/// switched off.
fn wait_seconds(calls: &[(u64, DateTime<Utc>)], limit: u32, now: DateTime<Utc>, window_s: i64) -> u64 {
    let limit = usize::try_from(limit).unwrap_or(usize::MAX);
    if limit == 0 || calls.len() < limit {
        return 0;
    }
    // The calls are in the order they were made, oldest first. A place is
    // free once as many of them have left as are over the limit, plus one.
    // Here 1 <= limit <= calls.len(), so the index is inside the list.
    let (_, leaves) = calls[calls.len() - limit];
    let left_ms = window_s * 1000 - now.signed_duration_since(leaves).num_milliseconds();
    u64::try_from(left_ms.max(1)).unwrap_or(1).div_ceil(1000)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;
    use tenawa_store::chrono::TimeDelta;

    fn at(seconds: i64) -> DateTime<Utc> {
        let start = DateTime::parse_from_rfc3339("2026-03-01T10:00:00Z").unwrap().with_timezone(&Utc);
        start + TimeDelta::seconds(seconds)
    }

    fn limits(changes_per_minute: u32, launches_per_hour: u32) -> LimitSettings {
        LimitSettings { changes_per_minute, launches_per_hour }
    }

    fn admit_all(guard: &RunawayGuard, caller: &str, effect: Effect, limits: &LimitSettings, times: &[i64]) {
        for seconds in times {
            let admitted = guard.admit(caller, effect, limits, at(*seconds));
            assert!(matches!(admitted, Ok(Some(_))), "call at {seconds}s: {admitted:?}");
        }
    }

    #[test]
    fn reads_are_never_counted() {
        let guard = RunawayGuard::new();
        for second in 0..50 {
            assert_eq!(guard.admit("bot", Effect::Read, &limits(1, 1), at(second)), Ok(None));
        }
    }

    #[test]
    fn the_change_limit_is_per_minute_and_says_when_to_try_again() {
        let guard = RunawayGuard::new();
        let limits = limits(3, 0);
        admit_all(&guard, "bot", Effect::Change, &limits, &[0, 10, 20]);
        assert_eq!(guard.admit("bot", Effect::Change, &limits, at(30)), Err(SlowDown { retry_after_s: 30 }));
        assert_eq!(guard.admit("bot", Effect::Change, &limits, at(59)), Err(SlowDown { retry_after_s: 1 }));
        // The oldest call leaves the window exactly one minute after it was made.
        admit_all(&guard, "bot", Effect::Change, &limits, &[60]);
        assert_eq!(guard.admit("bot", Effect::Change, &limits, at(61)), Err(SlowDown { retry_after_s: 9 }));
    }

    #[test]
    fn a_part_of_a_second_is_rounded_up() {
        let guard = RunawayGuard::new();
        let limits = limits(1, 0);
        admit_all(&guard, "bot", Effect::Change, &limits, &[0]);
        let now = at(59) + TimeDelta::from_std(Duration::from_millis(400)).unwrap();
        assert_eq!(guard.admit("bot", Effect::Change, &limits, now), Err(SlowDown { retry_after_s: 1 }));
    }

    #[test]
    fn each_caller_is_counted_on_its_own() {
        let guard = RunawayGuard::new();
        let limits = limits(1, 0);
        admit_all(&guard, "bot", Effect::Change, &limits, &[0]);
        admit_all(&guard, "cli", Effect::Change, &limits, &[1]);
        assert!(guard.admit("bot", Effect::Change, &limits, at(2)).is_err());
        assert!(guard.admit("cli", Effect::Change, &limits, at(2)).is_err());
    }

    #[test]
    fn a_released_call_is_not_counted() {
        let guard = RunawayGuard::new();
        let limits = limits(2, 0);
        admit_all(&guard, "bot", Effect::Change, &limits, &[0]);
        for second in 1..20 {
            let ticket = guard.admit("bot", Effect::Change, &limits, at(second)).unwrap().unwrap();
            guard.release(ticket);
        }
        admit_all(&guard, "bot", Effect::Change, &limits, &[20]);
        assert!(guard.admit("bot", Effect::Change, &limits, at(21)).is_err());
    }

    #[test]
    fn a_released_launch_gives_back_its_place_among_the_launches_too() {
        let guard = RunawayGuard::new();
        let limits = limits(0, 1);
        let ticket = guard.admit("bot", Effect::Launch, &limits, at(0)).unwrap().unwrap();
        guard.release(ticket);
        admit_all(&guard, "bot", Effect::Launch, &limits, &[1]);
        assert!(guard.admit("bot", Effect::Launch, &limits, at(2)).is_err());
    }

    #[test]
    fn a_refused_call_is_not_counted() {
        let guard = RunawayGuard::new();
        let limits = limits(1, 0);
        admit_all(&guard, "bot", Effect::Change, &limits, &[0]);
        for second in 1..60 {
            assert!(guard.admit("bot", Effect::Change, &limits, at(second)).is_err());
        }
        // Had the refusals been counted, the window would still be full.
        admit_all(&guard, "bot", Effect::Change, &limits, &[60]);
    }

    #[test]
    fn zero_switches_a_limit_off() {
        let guard = RunawayGuard::new();
        let off = limits(0, 0);
        for _ in 0..500 {
            assert!(matches!(guard.admit("bot", Effect::Change, &off, at(0)), Ok(Some(_))));
            assert!(matches!(guard.admit("bot", Effect::Launch, &off, at(0)), Ok(Some(_))));
        }
    }

    #[test]
    fn launches_are_limited_per_hour() {
        let guard = RunawayGuard::new();
        let limits = limits(0, 2);
        admit_all(&guard, "bot", Effect::Launch, &limits, &[0, 600]);
        assert_eq!(
            guard.admit("bot", Effect::Launch, &limits, at(1200)),
            Err(SlowDown { retry_after_s: 2400 })
        );
        // A plain change is not a launch.
        admit_all(&guard, "bot", Effect::Change, &limits, &[1200]);
        admit_all(&guard, "bot", Effect::Launch, &limits, &[3600]);
        assert_eq!(
            guard.admit("bot", Effect::Launch, &limits, at(3601)),
            Err(SlowDown { retry_after_s: 599 })
        );
    }

    #[test]
    fn a_launch_is_also_a_change() {
        let guard = RunawayGuard::new();
        let limits = limits(2, 0);
        admit_all(&guard, "bot", Effect::Launch, &limits, &[0, 1]);
        assert_eq!(guard.admit("bot", Effect::Change, &limits, at(2)), Err(SlowDown { retry_after_s: 58 }));
        assert_eq!(guard.admit("bot", Effect::Launch, &limits, at(2)), Err(SlowDown { retry_after_s: 58 }));
    }

    #[test]
    fn when_both_limits_are_reached_the_longer_wait_is_told() {
        let guard = RunawayGuard::new();
        let limits = limits(1, 1);
        admit_all(&guard, "bot", Effect::Launch, &limits, &[0]);
        assert_eq!(
            guard.admit("bot", Effect::Launch, &limits, at(10)),
            Err(SlowDown { retry_after_s: 3590 })
        );
    }

    #[test]
    fn a_refused_launch_takes_no_place_among_the_changes() {
        let guard = RunawayGuard::new();
        let limits = limits(2, 1);
        admit_all(&guard, "bot", Effect::Launch, &limits, &[0]);
        assert!(guard.admit("bot", Effect::Launch, &limits, at(1)).is_err(), "the launch limit is reached");
        admit_all(&guard, "bot", Effect::Change, &limits, &[2]);
        assert!(guard.admit("bot", Effect::Change, &limits, at(3)).is_err());
    }

    #[test]
    fn a_lowered_limit_waits_for_as_many_calls_as_are_over_it() {
        let guard = RunawayGuard::new();
        admit_all(&guard, "bot", Effect::Change, &limits(5, 0), &[0, 10, 20]);
        // With a limit of 2, two of the three must leave: the one at 10 s frees the place.
        assert_eq!(
            guard.admit("bot", Effect::Change, &limits(2, 0), at(30)),
            Err(SlowDown { retry_after_s: 40 })
        );
    }

    #[test]
    fn calls_dated_after_now_are_not_counted() {
        let guard = RunawayGuard::new();
        let limits = limits(1, 0);
        admit_all(&guard, "bot", Effect::Change, &limits, &[1000]);
        // The clock was set back: the call "in the future" does not block.
        admit_all(&guard, "bot", Effect::Change, &limits, &[0]);
    }
}
