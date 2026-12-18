//! tenawa session rules: pure computation of session rows, lookup, hiding and screen tokens.
//!
//! Everything here is computed from plain values: what the engine reports
//! about a terminal ([`TerminalInput`]), tenawa's own marks and the host name
//! ([`HostContext`]), and the agent definitions ([`AgentLookup`]). There is no
//! I/O, no clock, no process and no async in this crate, and a session's state
//! is never decided from screen text: the only text function is
//! [`screen_token`], which has no say in state.
//!
//! - [`build_sessions`] turns one computer's terminals into the session rows a
//!   caller may see ([`Audience`]); [`session_entry`] does it for one terminal.
//! - [`derive_state`] is the state table.
//! - [`find_session`] resolves an `id` (address, `<host>/<address>` or name);
//!   names are compared in normalization form C ([`nfc`]).
//! - [`is_watched`] and [`can_alert`] are the watch rule.
//! - [`WaitMark`] and [`woke_by`] are the rule of what ends a watch: a waiting
//!   session that the caller was not told about yet.
//! - [`count_states`] is the `counts` object of `overview`.
//! - [`screen_token`] and [`normalize_screen`] are the screen token.

mod agent;
mod counts;
mod input;
mod lookup;
mod row;
mod screen;
mod state;
mod text;
mod wake;
mod watch;

pub use agent::AgentLookup;
pub use counts::{Counts, count_states};
pub use input::{
    Audience, ForegroundInput, HostContext, Lifecycle, StatusInput, TerminalInput, local_address,
    qualified_id,
};
pub use lookup::{find_session, is_exited};
pub use row::{ExitedSession, HostSessions, Origin, SessionEntry, SessionRow, build_sessions, session_entry};
pub use screen::{normalize_screen, screen_token};
pub use state::{DerivedState, SessionState, WaitKind, derive_state, seen_matches_turn};
pub use text::nfc;
pub use wake::{MARK_MAX_CHARS, MAX_MARKED, WaitMark, waits_for_owner, woke_by};
pub use watch::{can_alert, is_watched};
