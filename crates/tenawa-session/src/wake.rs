//! Which sessions end a watch: the ones that wait for the owner and that
//! somebody has not been told about yet.
//!
//! A caller that keeps watch asks again and again, and each time must hear
//! only about what is new to it. What it has heard travels as a [`WaitMark`]:
//! an answer carries the mark of the sessions that wait then, the next call
//! gives it back, and a session ends the watch when it waits now and is not in
//! the mark. Nothing here compares times: a waiting session is named by
//! computer, session and the moment its computer saw it enter its state
//! (`since`), and two names are only ever tested for equality. That keeps a
//! joined computer whose clock is set differently, and a session that was
//! first seen already waiting (no `since`), from being missed or heard twice.
//!
//! What waits is what the alerts treat as waiting (`needs_you`, `error`):
//! no parent, a reported state that is `blocked` or `error`, not hidden
//! ([`can_alert`]). The alerts judge that on rows built for an inside caller.
//! These functions are given, on purpose, the rows an *outside* caller may
//! see, whoever is calling, so that a hidden session leaves no trace in when
//! a watch ends. The one difference follows: a session that a hidden session
//! started has, in such a row, no `parent`, so it ends a watch although no
//! alert is made for it (to an outside caller it is a session like any other
//! that nobody answers for).
//!
//! A mark names at most [`MAX_MARKED`] waiting sessions: the first of them by
//! name, which is the same from call to call while the waiting sessions are
//! the same. A waiting session beyond that does not end a watch (it would
//! end every watch at once, again and again); it is still in the answer's
//! `waiting`.

use crate::row::SessionRow;
use crate::state::SessionState;
use crate::watch::can_alert;
use sha2::{Digest, Sha256};
use std::collections::BTreeSet;

/// How many waiting sessions a mark names at most.
pub const MAX_MARKED: usize = 200;

/// Hex characters in the name of one waiting session.
const KEY_CHARS: usize = 16;

/// The longest mark: `m`, and a dot and a name for each session.
pub const MARK_MAX_CHARS: usize = 1 + MAX_MARKED * (1 + KEY_CHARS);

/// Whether the session waits for the owner in the sense of the alerts: it
/// is watched ([`can_alert`]) and its state is `blocked` or `error`.
pub fn waits_for_owner(row: &SessionRow) -> bool {
    matches!(row.state, SessionState::Blocked | SessionState::Error) && can_alert(row)
}

/// The name of a waiting session: computer, session and `since`, as 16 hex
/// characters. It says nothing that is not in the row.
fn key_of(row: &SessionRow) -> String {
    let mut hash = Sha256::new();
    for part in [row.host.as_str(), row.id.as_str(), row.since.as_deref().unwrap_or("")] {
        hash.update(part.as_bytes());
        hash.update([0]);
    }
    let digest = hash.finalize();
    digest.iter().take(KEY_CHARS / 2).map(|byte| format!("{byte:02x}")).collect()
}

/// The sessions that waited when an answer was made, as a caller hands them
/// back. Written as `m` and a `.` and a name for each session
/// (`m.0123456789abcdef`); never empty text, so that it can always be given
/// back. It holds no text of any session.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct WaitMark {
    keys: BTreeSet<String>,
}

impl WaitMark {
    /// The mark of the sessions among `rows` that wait for the owner. At
    /// most [`MAX_MARKED`] of them are named, so that the mark has a bound:
    /// the first by name, whichever rows come in whatever order.
    pub fn of(rows: &[SessionRow]) -> WaitMark {
        let all: BTreeSet<String> = rows.iter().filter(|row| waits_for_owner(row)).map(key_of).collect();
        WaitMark { keys: all.into_iter().take(MAX_MARKED).collect() }
    }

    /// A mark read back from its text. `None` for anything this never wrote:
    /// the wrong shape, a name of the wrong length or characters, a text
    /// longer than [`MARK_MAX_CHARS`] (which is what bounds the number of
    /// names, to [`MAX_MARKED`]).
    pub fn parse(text: &str) -> Option<WaitMark> {
        if text.chars().count() > MARK_MAX_CHARS {
            return None;
        }
        let names = text.strip_prefix('m')?;
        let mut keys = BTreeSet::new();
        if !names.is_empty() {
            for name in names.strip_prefix('.')?.split('.') {
                let right =
                    name.len() == KEY_CHARS && name.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'));
                if !right {
                    return None;
                }
                keys.insert(name.to_string());
            }
        }
        Some(WaitMark { keys })
    }

    /// The text to hand out.
    pub fn text(&self) -> String {
        self.keys.iter().fold(String::from("m"), |text, key| text + "." + key)
    }
}

/// The rows among `rows` that the mark of `rows` names and `after` does not:
/// the ones that end a watch begun with that mark. In the order of `rows`.
/// A waiting session beyond the bound of a mark is not among them.
pub fn woke_by<'a>(rows: &'a [SessionRow], after: &WaitMark) -> Vec<&'a SessionRow> {
    let named = WaitMark::of(rows);
    let told = |row: &SessionRow| {
        let key = key_of(row);
        named.keys.contains(&key) && !after.keys.contains(&key)
    };
    rows.iter().filter(|row| waits_for_owner(row) && told(row)).collect()
}
