//! Finding a session by `id`: an address, `<host>/<address>`, or a name.

use crate::input::qualified_id;
use crate::row::{ExitedSession, SessionRow};
use crate::text::nfc;
use serde_json::Value;
use tenawa_core::{ErrorCode, ToolError};

/// Resolve `id` among `rows` (the rows the caller may see).
///
/// An exact id (the row's id, or `<host>/<id>` with the row's host) is matched
/// before names. Names are compared in normalization form C and are otherwise
/// exact. No match is `not_found`; more than one is `ambiguous` with the
/// matching rows in `candidates`.
pub fn find_session<'a>(rows: &'a [SessionRow], id: &str) -> Result<&'a SessionRow, ToolError> {
    let by_id: Vec<&SessionRow> = rows.iter().filter(|row| is_id_of(id, &row.host, &row.id)).collect();
    let matches = if by_id.is_empty() {
        let wanted = nfc(id);
        rows.iter().filter(|row| is_name_of(&wanted, row.name.as_deref())).collect()
    } else {
        by_id
    };
    match matches.as_slice() {
        [] => Err(ToolError::new(ErrorCode::NotFound, format!("No session matches \"{id}\"."))),
        [row] => Ok(row),
        several => Err(ToolError::new(
            ErrorCode::Ambiguous,
            format!("\"{id}\" matches {} sessions; use the id of one of the candidates.", several.len()),
        )
        .with("candidates", several.iter().map(|row| row_json(row)).collect::<Vec<Value>>())),
    }
}

/// Whether `id` (address, `<host>/<address>` or name) names one of the
/// finished sessions in `exited`.
pub fn is_exited(exited: &[ExitedSession], id: &str) -> bool {
    let wanted = nfc(id);
    exited.iter().any(|session| {
        is_id_of(id, &session.host, &session.id) || is_name_of(&wanted, session.name.as_deref())
    })
}

/// Whether a session's name is the wanted name (already in form C). Names
/// reach tenawa composed or decomposed, so the session's side is brought to
/// form C too; the match is otherwise exact and case-sensitive.
fn is_name_of(wanted_nfc: &str, name: Option<&str>) -> bool {
    name.is_some_and(|name| nfc(name) == wanted_nfc)
}

/// Whether `id` is exactly this session's id, bare or in the `<host>/<id>` form.
fn is_id_of(id: &str, host: &str, session_id: &str) -> bool {
    id == session_id || id == qualified_id(host, session_id)
}

/// A row as the caller sees it. A row holds only text, numbers and flags, so
/// no failure is expected here; `null` stands in rather than a panic. That
/// fallback is not reachable from a test.
fn row_json(row: &SessionRow) -> Value {
    serde_json::to_value(row).unwrap_or(Value::Null)
}
