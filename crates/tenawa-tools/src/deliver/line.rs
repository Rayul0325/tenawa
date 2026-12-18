//! One line per session.
//!
//! `say`, `press`, `stop_turn` and `end_session` for the same session are
//! handled one at a time, in the order the calls arrived. Sessions do not
//! wait for each other.
//!
//! A call does not know its session until its `id` is resolved, and two
//! calls resolve side by side. So a call takes its place in two steps:
//!
//! 1. [`Lines::arrive`], the moment the call reaches its tool, gives it an
//!    [`Arrival`]: its number in the order of arrival.
//! 2. [`Arrival::join`], once the session is known, puts the call into that
//!    session's line. It first waits until every call that arrived earlier
//!    has joined its own line or has left (refused, not found, handed to
//!    another computer, abandoned), so that a call which was faster at
//!    resolving its `id` cannot overtake an earlier call for the same session.
//!
//! `join` returns the [`Turn`] when the call is the first in its line.
//! Dropping the turn lets the next one go, however the call ended. A call
//! that is abandoned while it waits (its time limit ran out) simply loses
//! its place.
//!
//! The wait in step 2 is short: it lasts only as long as an earlier call
//! needs to find its session, never as long as an earlier call's sending.

use std::collections::{BTreeSet, HashMap, VecDeque};
use std::pin::pin;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use tokio::sync::{Notify, oneshot};

#[derive(Default)]
struct State {
    /// The number the next arriving call gets.
    next: u64,
    /// The calls that arrived and have neither joined a line nor left.
    arriving: BTreeSet<u64>,
    /// The sessions a call is being handled for, each with the calls
    /// waiting behind it in the order they joined.
    lines: HashMap<String, VecDeque<oneshot::Sender<Turn>>>,
}

/// The lines of every session of this computer.
#[derive(Default)]
pub(crate) struct Lines {
    state: Mutex<State>,
    /// Told whenever a call stops being "arriving".
    moved: Notify,
}

/// Where a call stands right after joining.
enum Place {
    /// Nobody was there: it is this call's turn.
    First(Turn),
    /// Behind others: the turn comes through here.
    Behind(oneshot::Receiver<Turn>),
}

impl Lines {
    pub(crate) fn new() -> Arc<Lines> {
        Arc::new(Lines::default())
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// A call has reached its tool: take its number in the order of arrival.
    pub(crate) fn arrive(self: &Arc<Lines>) -> Arrival {
        let mut state = self.state();
        let number = state.next;
        state.next += 1;
        state.arriving.insert(number);
        Arrival { lines: self.clone(), number, arriving: true }
    }

    /// Put the call with this number into the line of `session`, unless a
    /// call that arrived earlier is still on its way to a line.
    fn take_place(self: &Arc<Lines>, number: u64, session: &str) -> Option<Place> {
        let mut state = self.state();
        if state.arriving.first() != Some(&number) {
            return None;
        }
        state.arriving.remove(&number);
        Some(match state.lines.get_mut(session) {
            Some(waiting) => {
                let (sender, receiver) = oneshot::channel();
                waiting.push_back(sender);
                Place::Behind(receiver)
            }
            None => {
                state.lines.insert(session.to_string(), VecDeque::new());
                Place::First(Turn { lines: self.clone(), session: Some(session.to_string()) })
            }
        })
    }

    /// The call that was handled for `session` is through: the next one in
    /// that line goes.
    fn pass_on(self: &Arc<Lines>, session: &str) {
        loop {
            let next = {
                let mut state = self.state();
                match state.lines.get_mut(session).and_then(VecDeque::pop_front) {
                    Some(next) => next,
                    None => {
                        state.lines.remove(session);
                        return;
                    }
                }
            };
            let turn = Turn { lines: self.clone(), session: Some(session.to_string()) };
            match next.send(turn) {
                Ok(()) => return,
                // That call gave up waiting: the turn goes to the one after it.
                Err(mut unused) => unused.session = None,
            }
        }
    }
}

/// A call's place in the order of arrival, before its session is known.
/// Dropping it gives the place up.
pub(crate) struct Arrival {
    lines: Arc<Lines>,
    number: u64,
    arriving: bool,
}

impl Arrival {
    /// Stand in the line of `session` and wait there for this call's turn.
    /// `None` only if the line itself broke (not reachable from a test).
    pub(crate) async fn join(mut self, session: &str) -> Option<Turn> {
        let place = loop {
            // Listen before looking, so that a change in between is not missed.
            let mut moved = pin!(self.lines.moved.notified());
            moved.as_mut().enable();
            if let Some(place) = self.lines.take_place(self.number, session) {
                break place;
            }
            moved.await;
        };
        self.arriving = false;
        self.lines.moved.notify_waiters();
        match place {
            Place::First(turn) => Some(turn),
            Place::Behind(turn) => turn.await.ok(),
        }
    }
}

impl Drop for Arrival {
    fn drop(&mut self) {
        if self.arriving {
            self.lines.state().arriving.remove(&self.number);
            self.lines.moved.notify_waiters();
        }
    }
}

/// A call's turn for its session. Dropping it lets the next call go.
pub(crate) struct Turn {
    lines: Arc<Lines>,
    /// `None` once the turn has been given away unused.
    session: Option<String>,
}

impl Drop for Turn {
    fn drop(&mut self) {
        if let Some(session) = self.session.take() {
            self.lines.pass_on(&session);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::future::Future;
    use std::sync::Mutex as StdMutex;
    use std::time::Duration;
    use tokio::task::JoinHandle;

    /// What should be there at once, or else the test fails instead of waiting forever.
    async fn soon<T>(what: impl Future<Output = T>) -> T {
        tokio::time::timeout(Duration::from_secs(10), what).await.expect("this should not have to wait")
    }

    /// Let every task run until all of them wait for something.
    async fn settle() {
        for _ in 0..50 {
            tokio::task::yield_now().await;
        }
    }

    type Log = Arc<StdMutex<Vec<&'static str>>>;

    /// A call that joins the line of `session`, writes `name` to the log when
    /// its turn comes and keeps the turn until `done` is told.
    fn handled(
        arrival: Arrival,
        session: &'static str,
        name: &'static str,
        log: &Log,
        done: &Arc<Notify>,
    ) -> JoinHandle<()> {
        let (log, done) = (log.clone(), done.clone());
        tokio::spawn(async move {
            let _turn = arrival.join(session).await.unwrap();
            log.lock().unwrap().push(name);
            done.notified().await;
        })
    }

    fn logged(log: &Log) -> Vec<&'static str> {
        log.lock().unwrap().clone()
    }

    fn idle(lines: &Lines) -> bool {
        let state = lines.state();
        state.lines.is_empty() && state.arriving.is_empty()
    }

    #[tokio::test]
    async fn one_session_is_handled_one_call_at_a_time_in_the_order_of_arrival() {
        let lines = Lines::new();
        let (log, done) = (Log::default(), Arc::new(Notify::new()));
        let (a, b, c) = (lines.arrive(), lines.arrive(), lines.arrive());
        // They join in another order than they arrived in.
        let third = handled(c, "t1", "c", &log, &done);
        settle().await;
        let second = handled(b, "t1", "b", &log, &done);
        settle().await;
        assert!(logged(&log).is_empty(), "nobody goes before the first arrival has joined");
        let first = handled(a, "t1", "a", &log, &done);
        settle().await;
        assert_eq!(logged(&log), ["a"], "one at a time");

        done.notify_one();
        settle().await;
        assert_eq!(logged(&log), ["a", "b"]);
        done.notify_one();
        settle().await;
        assert_eq!(logged(&log), ["a", "b", "c"]);
        done.notify_one();
        for call in [first, second, third] {
            soon(call).await.unwrap();
        }
        assert!(idle(&lines), "nothing is kept for a session nobody stands in line for");
    }

    #[tokio::test]
    async fn sessions_do_not_wait_for_each_other() {
        let lines = Lines::new();
        let (log, done) = (Log::default(), Arc::new(Notify::new()));
        let (a, b) = (lines.arrive(), lines.arrive());
        let first = handled(a, "t1", "a", &log, &done);
        let other = handled(b, "t2", "b", &log, &done);
        settle().await;
        assert_eq!(logged(&log), ["a", "b"], "both are being handled at once");
        done.notify_waiters();
        soon(first).await.unwrap();
        soon(other).await.unwrap();
    }

    #[tokio::test]
    async fn an_arrival_that_leaves_without_joining_holds_nobody_up() {
        let lines = Lines::new();
        let (log, done) = (Log::default(), Arc::new(Notify::new()));
        let (a, b) = (lines.arrive(), lines.arrive());
        let second = handled(b, "t1", "b", &log, &done);
        settle().await;
        assert!(logged(&log).is_empty());
        drop(a);
        settle().await;
        assert_eq!(logged(&log), ["b"]);
        done.notify_one();
        soon(second).await.unwrap();
        assert!(idle(&lines));
    }

    #[tokio::test]
    async fn a_call_that_gives_up_waiting_loses_its_place_and_the_turn_goes_past_it() {
        let lines = Lines::new();
        let (log, done) = (Log::default(), Arc::new(Notify::new()));
        let (a, b, c) = (lines.arrive(), lines.arrive(), lines.arrive());
        let first = handled(a, "t1", "a", &log, &done);
        settle().await;
        let abandoned = handled(b, "t1", "b", &log, &done);
        settle().await;
        let third = handled(c, "t1", "c", &log, &done);
        settle().await;
        abandoned.abort();
        settle().await;

        done.notify_one();
        settle().await;
        assert_eq!(logged(&log), ["a", "c"]);
        // The turn went past the abandoned call to exactly one call: a
        // fourth one still has to wait for it.
        let fourth = handled(lines.arrive(), "t1", "d", &log, &done);
        settle().await;
        assert_eq!(logged(&log), ["a", "c"]);
        done.notify_one();
        settle().await;
        assert_eq!(logged(&log), ["a", "c", "d"]);
        done.notify_one();
        for call in [first, third, fourth] {
            soon(call).await.unwrap();
        }
        assert!(idle(&lines));
    }

    #[tokio::test]
    async fn a_call_abandoned_while_it_is_handled_frees_the_line() {
        let lines = Lines::new();
        let (log, done) = (Log::default(), Arc::new(Notify::new()));
        let (a, b) = (lines.arrive(), lines.arrive());
        let first = handled(a, "t1", "a", &log, &done);
        let second = handled(b, "t1", "b", &log, &done);
        settle().await;
        assert_eq!(logged(&log), ["a"]);
        first.abort();
        settle().await;
        assert_eq!(logged(&log), ["a", "b"]);
        done.notify_one();
        soon(second).await.unwrap();
        assert!(idle(&lines));
    }

    #[tokio::test]
    async fn a_turn_handed_to_a_call_that_is_abandoned_in_that_moment_is_not_lost() {
        let lines = Lines::new();
        let first = soon(lines.arrive().join("t1")).await.unwrap();
        // The second call stands behind the first and is abandoned after the
        // turn was put into its hands but before it could take it.
        let Some(Place::Behind(receiver)) = lines.take_place(lines.arrive().number, "t1") else {
            panic!("the second call stands behind the first");
        };
        drop(first);
        drop(receiver);
        // The line is free again: a third call goes at once.
        let third = soon(lines.arrive().join("t1")).await.unwrap();
        drop(third);
        assert!(lines.state().lines.is_empty());
    }
}
