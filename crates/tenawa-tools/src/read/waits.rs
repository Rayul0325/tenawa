//! The open watches of `my_turn` (a call with `wait`), counted.
//!
//! A watch holds its call open for up to a minute. Over the remote address
//! such a call takes a place of the entrance, which the computers that joined
//! this one share (their alerts travel the same way), so a connection may not
//! hold many of them: at most [`PER_CONNECTION`] at once, and at most
//! [`ALL_OUTSIDE`] for every outside caller together. A call beyond that is
//! not made to wait: it is told `slow_down`, like any call that comes too
//! often. An inside caller (the command line, `tenawa mcp`) holds no place of
//! the entrance and is not counted.
//!
//! The counts live in memory, in the tool, which one [`crate::Dispatcher`]
//! owns: they start at 0 again when the service does. A place is given back
//! when the [`Slot`] is dropped, whichever way the call ended (it answered,
//! failed, ran out of time, or was cut off), so a place cannot be lost.

use crate::guard::SlowDown;
use std::sync::{Arc, Mutex, PoisonError};
use tenawa_store::chrono::{DateTime, Utc};

/// How many watches one outside connection may hold open at once.
pub(crate) const PER_CONNECTION: usize = 2;

/// How many watches every outside caller together may hold open at once.
pub(crate) const ALL_OUTSIDE: usize = 16;

/// One open watch: whose it is and when it ends at the latest.
struct Open {
    number: u64,
    who: String,
    until: DateTime<Utc>,
}

#[derive(Default)]
struct Counted {
    next: u64,
    open: Vec<Open>,
}

/// The open watches of outside callers.
#[derive(Default)]
pub(crate) struct OpenWaits {
    counted: Mutex<Counted>,
}

impl OpenWaits {
    /// Take a place for a watch of `who` (the connection) that ends at
    /// `until` at the latest, or say when to try again: when the place that
    /// ends first is free (at least a second from `now`).
    pub(crate) fn admit(
        self: &Arc<Self>,
        who: &str,
        until: DateTime<Utc>,
        now: DateTime<Utc>,
    ) -> Result<Slot, SlowDown> {
        let mut counted = self.counted.lock().unwrap_or_else(PoisonError::into_inner);
        let ending_first = |own_only: bool| {
            let ends = counted.open.iter().filter(|open| !own_only || open.who == who).map(|open| open.until);
            let left = ends.min().map_or(0, |ends| ends.signed_duration_since(now).num_milliseconds());
            SlowDown { retry_after_s: u64::try_from(left.max(1)).unwrap_or(1).div_ceil(1000) }
        };
        if counted.open.iter().filter(|open| open.who == who).count() >= PER_CONNECTION {
            return Err(ending_first(true));
        }
        if counted.open.len() >= ALL_OUTSIDE {
            return Err(ending_first(false));
        }
        counted.next += 1;
        let number = counted.next;
        counted.open.push(Open { number, who: who.to_string(), until });
        Ok(Slot { waits: self.clone(), number })
    }

    /// How many watches are open, for the tests of this module.
    #[cfg(test)]
    fn open(&self) -> usize {
        self.counted.lock().unwrap_or_else(PoisonError::into_inner).open.len()
    }
}

/// The place of one open watch; it is given back when this is dropped.
pub(crate) struct Slot {
    waits: Arc<OpenWaits>,
    number: u64,
}

impl Drop for Slot {
    fn drop(&mut self) {
        let mut counted = self.waits.counted.lock().unwrap_or_else(PoisonError::into_inner);
        counted.open.retain(|open| open.number != self.number);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(seconds: i64) -> DateTime<Utc> {
        DateTime::from_timestamp(1_800_000_000 + seconds, 0).unwrap()
    }

    #[test]
    fn a_connection_holds_two_and_the_third_is_told_when_the_first_ends() {
        let waits = Arc::new(OpenWaits::default());
        let first = waits.admit("a", at(40), at(0)).unwrap();
        let _second = waits.admit("a", at(20), at(0)).unwrap();
        let refused = waits.admit("a", at(50), at(5)).err().unwrap();
        assert_eq!(refused, SlowDown { retry_after_s: 15 }, "the one that ends first is at 20 s");
        // Somebody else is not told no.
        let _other = waits.admit("b", at(30), at(5)).unwrap();
        drop(first);
        assert!(waits.admit("a", at(60), at(6)).is_ok());
    }

    #[test]
    fn every_outside_caller_together_hold_sixteen() {
        let waits = Arc::new(OpenWaits::default());
        let held: Vec<Slot> = (0..ALL_OUTSIDE)
            .map(|number| {
                waits.admit(&format!("c{}", number / PER_CONNECTION), at(30 + number as i64), at(0)).unwrap()
            })
            .collect();
        let refused = waits.admit("somebody-else", at(80), at(10)).err().unwrap();
        assert_eq!(refused, SlowDown { retry_after_s: 20 });
        drop(held);
        assert_eq!(waits.open(), 0);
        assert!(waits.admit("somebody-else", at(80), at(10)).is_ok());
    }

    #[test]
    fn a_place_is_never_free_before_a_second() {
        let waits = Arc::new(OpenWaits::default());
        let _first = waits.admit("a", at(10), at(0)).unwrap();
        let _second = waits.admit("a", at(10), at(0)).unwrap();
        // Late, or the clock went back: still at least a second.
        for now in [10, 11, 100] {
            assert_eq!(waits.admit("a", at(60), at(now)).err().unwrap().retry_after_s, 1, "{now}");
        }
    }
}
