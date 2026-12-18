//! Which sessions are watched for alerts.

use crate::row::SessionRow;
use crate::state::SessionState;

/// The watch rule: the session has no parent, reports a status and is not
/// hidden. Give it rows built for an inside caller; rows built for an outside
/// caller never include a hidden session.
///
/// For alerts it must be evaluated on inside rows: in a row built for an
/// outside caller the child of a hidden session carries no `parent` and would
/// look parentless, so it would wrongly count as watched. The watch of
/// `my_turn` (`wake.rs`) applies the rule to outside rows on purpose, for the
/// same reason turned round: there that child counts as parentless, which is
/// what an outside caller sees, so that a hidden parent leaves no trace in
/// when a watch ends. The two differ in that one case only.
pub fn is_watched(row: &SessionRow) -> bool {
    row.parent.is_none() && row.state.is_reported() && row.hidden != Some(true)
}

/// Whether the session's current state may produce an alert: it is watched
/// and its state is a word of the state table. A status word the engine made
/// up is passed through and never alerts.
pub fn can_alert(row: &SessionRow) -> bool {
    is_watched(row) && !matches!(row.state, SessionState::Other(_))
}
