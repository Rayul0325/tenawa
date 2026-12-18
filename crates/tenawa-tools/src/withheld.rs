//! The alerts an outside connection could not be shown yet.
//!
//! An alert about a session is shown to an outside caller only when the
//! session's computer says that the session is not hidden. A computer that
//! cannot be asked right now cannot say so, and its alerts are not shown
//! then ([`Sight::CannotTell`]). They must not be lost for that: the
//! caller's cursor moves past them, so each is remembered here for that
//! connection and judged again at its next `whats_new`, when its computer
//! can be asked: shown then, or forgotten when the session is hidden.
//! When the computer is removed instead, nobody will ever be able to
//! judge them: they are dropped ([`Withheld::forget_computer`]).
//!
//! An alert that [`Withheld::settle`] takes out to put it into an answer is
//! not forgotten with that: a [`Receipt`] owns it until somebody says that
//! the answer was given ([`Receipt::given`]), and a receipt that is dropped
//! without that puts the alerts back. When the entrance does not return the
//! answer (it answered `unauthorized` instead), or the call ends without the
//! tool's own success, the receipt is dropped and puts the alerts back, under
//! the bound of this memory (beyond [`MAX_WITHHELD`] the oldest is given up).
//! An answer that was returned and is then lost on its way to the caller is
//! not known here: its alerts are forgotten.
//!
//! All of it is in memory only, and bounded: at most [`MAX_WITHHELD`]
//! alerts for one connection (the newest; beyond that the oldest is given
//! up), and nothing for a connection that no longer exists. A service that
//! starts anew remembers nothing.

use crate::caller::Caller;
use crate::computers::{Sight, ThisComputer};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use tenawa_store::Alert;

/// How many alerts are remembered for one connection at most.
pub const MAX_WITHHELD: usize = 1000;

/// Whose alerts these are: a connection by its id. (A caller that carries
/// no connection id is remembered under its name. The service's own
/// entrance makes no such caller, but an outside caller that arrives over
/// the line of a joined computer carries none.)
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
enum Whose {
    Connection(String),
    Named(String),
}

/// See the module documentation.
#[derive(Debug, Default)]
pub struct Withheld {
    by_connection: Mutex<HashMap<Whose, BTreeMap<u64, Alert>>>,
}

fn whose(caller: &Caller) -> Whose {
    match caller.connection_id() {
        Some(id) => Whose::Connection(id.to_string()),
        None => Whose::Named(caller.name().to_string()),
    }
}

impl Withheld {
    fn all(&self) -> MutexGuard<'_, HashMap<Whose, BTreeMap<u64, Alert>>> {
        self.by_connection.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Forget what was remembered for connections that are not among
    /// `existing` (their ids) any more.
    pub(crate) fn keep_only(&self, existing: &BTreeSet<String>) {
        self.all().retain(|whose, _| match whose {
            Whose::Connection(id) => existing.contains(id),
            Whose::Named(_) => true,
        });
    }

    /// Judge again what is remembered for `caller`: the alerts that are
    /// shown now come back, oldest first and at most `room` of them; the
    /// hidden ones are forgotten; the rest stays remembered. The shown ones
    /// are out of the memory now: whoever takes them has to hold them in a
    /// [`Receipt`] until the answer that carries them is given.
    pub(crate) fn settle(&self, caller: &Caller, room: usize, judge: impl Fn(&Alert) -> Sight) -> Vec<Alert> {
        let mut all = self.all();
        let Some(remembered) = all.get_mut(&whose(caller)) else { return Vec::new() };
        let mut shown = Vec::new();
        remembered.retain(|_, alert| match judge(alert) {
            Sight::Shown if shown.len() < room => {
                shown.push(alert.clone());
                false
            }
            Sight::Shown | Sight::CannotTell => true,
            Sight::Hidden => false,
        });
        if remembered.is_empty() {
            all.remove(&whose(caller));
        }
        shown
    }

    /// Remember `alert` for `caller`: nobody can tell right now whether it
    /// may be shown.
    pub(crate) fn remember(&self, caller: &Caller, alert: Alert) {
        let mut all = self.all();
        let remembered = all.entry(whose(caller)).or_default();
        remembered.insert(alert.seq, alert);
        while remembered.len() > MAX_WITHHELD {
            remembered.pop_first();
        }
    }

    /// The joined computer `host` was removed: what is remembered of it,
    /// for whichever connection, will never be judged. It is dropped.
    pub fn forget_computer(&self, host: &str) {
        self.all().retain(|_, remembered| {
            remembered.retain(|_, alert| alert.host != host);
            !remembered.is_empty()
        });
    }

    /// How many alerts are remembered for `caller`.
    pub fn count(&self, caller: &Caller) -> usize {
        self.all().get(&whose(caller)).map_or(0, BTreeMap::len)
    }
}

/// The alerts a call took out of the memory of [`Withheld`] to put them into
/// its answer, owned until it is known whether the answer was given.
///
/// While a receipt holds them they are not in the memory, so no other call can take them out of
/// the memory meanwhile. That does not keep an overlapping call that asks with an older cursor
/// from reading the same alert out of the ledger, and if the receipt is then put back that alert
/// comes once more (read in the code, not tried; decision 0082 and the findings entry on
/// `whats_new` say so).
/// [`Receipt::given`] forgets them for good. A receipt that is dropped
/// without it (the answer was not given, the call that made it was cut short
/// or broke) remembers them again for the connection they were taken from,
/// under the same bound as any alert ([`MAX_WITHHELD`]), so that they are
/// judged again at its next `whats_new`. A receipt that holds nothing does
/// nothing in either case.
#[must_use = "a receipt dropped without `given` puts its alerts back"]
pub struct Receipt {
    held: Option<Held>,
}

struct Held {
    this: Arc<ThisComputer>,
    caller: Caller,
    alerts: Vec<Alert>,
}

impl Receipt {
    /// A receipt that holds nothing.
    pub(crate) fn empty() -> Receipt {
        Receipt { held: None }
    }

    /// A receipt for `alerts` that were taken out of what `this` computer
    /// remembers for `caller`. (Taking them out is [`Withheld::settle`]'s
    /// doing; holding them is this.)
    pub fn holding(this: Arc<ThisComputer>, caller: Caller, alerts: Vec<Alert>) -> Receipt {
        Receipt { held: Some(Held { this, caller, alerts }) }
    }

    /// The alerts this receipt holds, oldest first.
    pub fn alerts(&self) -> &[Alert] {
        self.held.as_ref().map_or(&[], |held| held.alerts.as_slice())
    }

    /// The answer that carried the alerts was given: they are forgotten for
    /// good.
    pub fn given(mut self) {
        self.held = None;
    }
}

impl Drop for Receipt {
    fn drop(&mut self) {
        if let Some(held) = self.held.take() {
            for alert in held.alerts {
                held.this.withheld().remember(&held.caller, alert);
            }
        }
    }
}

impl std::fmt::Debug for Receipt {
    /// How many alerts it holds, and nothing of them.
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.debug_struct("Receipt").field("holds", &self.alerts().len()).finish()
    }
}
