//! The `counts` object of `overview`.

use crate::row::SessionRow;
use crate::state::SessionState;
use serde::{Deserialize, Serialize};

/// How many sessions are in each state of the table.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct Counts {
    pub working: usize,
    pub blocked: usize,
    pub error: usize,
    pub done: usize,
    pub idle: usize,
    pub unknown: usize,
    pub none: usize,
}

/// Count `rows` per state. A passed-through engine word has no bucket and is
/// not counted.
pub fn count_states(rows: &[SessionRow]) -> Counts {
    let mut counts = Counts::default();
    for row in rows {
        match row.state {
            SessionState::Working => counts.working += 1,
            SessionState::Blocked => counts.blocked += 1,
            SessionState::Error => counts.error += 1,
            SessionState::Done => counts.done += 1,
            SessionState::Idle => counts.idle += 1,
            SessionState::Unknown => counts.unknown += 1,
            SessionState::None => counts.none += 1,
            SessionState::Exited | SessionState::Other(_) => {}
        }
    }
    counts
}
