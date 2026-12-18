//! The sessions a caller may see, across computers, and finding one by `id`.

use crate::computers::{ComputerSessions, host_unknown};
use serde_json::Value;
use tenawa_core::{ErrorCode, ToolError, ToolResult};
use tenawa_session::{ExitedSession, SessionRow, find_session, is_exited};

/// What an `id` that names a finished session is answered with.
///
/// A finished session is in no list. A tool that only reads has no
/// `not_running` in its row of the tool table: for it such a session is
/// simply not there. A tool that acts on a session (`say`, `press`,
/// `stop_turn`, `mute`, `keep_alive`, `end_session`) says that it is not
/// running any more.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Finished {
    /// `not_found`: for tools that only read (`look`).
    NotFound,
    /// `not_running`: for tools that act on the session.
    NotRunning,
}

/// What [`crate::Call::sessions`] gives: every computer that was asked, with
/// the sessions the caller may see or the reason it could not answer.
#[derive(Debug, Clone, PartialEq)]
pub struct SessionsView {
    computers: Vec<ComputerSessions>,
    known_hosts: Vec<String>,
}

impl SessionsView {
    /// `computers` as [`crate::Computers::sessions`] returned them;
    /// `known_hosts` are the names of every known computer.
    pub fn new(computers: Vec<ComputerSessions>, known_hosts: Vec<String>) -> SessionsView {
        SessionsView { computers, known_hosts }
    }

    /// The computers that were asked.
    pub fn computers(&self) -> &[ComputerSessions] {
        &self.computers
    }

    /// The `hosts` array of a result: `[{host, connected, message?}]`.
    pub fn hosts_json(&self) -> Value {
        Value::Array(self.computers.iter().map(ComputerSessions::host_json).collect())
    }

    /// The running sessions of every computer that answered, computer by
    /// computer, each in its engine's order.
    pub fn rows(&self) -> Vec<SessionRow> {
        self.computers
            .iter()
            .filter_map(|computer| computer.sessions.as_ref().ok())
            .flat_map(|sessions| sessions.rows.iter().cloned())
            .collect()
    }

    /// Why the first computer that did not answer could not.
    pub fn first_failure(&self) -> Option<&ToolError> {
        self.computers.iter().find_map(|computer| computer.sessions.as_ref().err())
    }

    /// The finished session `id` names, when it names no running one.
    pub fn exited(&self, id: &str) -> Option<&ExitedSession> {
        let other_case = self.in_the_hosts_own_case(id);
        self.computers
            .iter()
            .filter_map(|computer| computer.sessions.as_ref().ok())
            .flat_map(|sessions| sessions.exited.iter())
            .find(|session| {
                let one = std::slice::from_ref(*session);
                is_exited(one, id) || other_case.as_deref().is_some_and(|id| is_exited(one, id))
            })
    }

    /// Resolve `id` (an address, `<host>/<address>` or a name) into the row
    /// of a running session.
    ///
    /// - nothing matches: `not_found`;
    /// - more than one matches: `ambiguous` with the rows in `candidates`;
    /// - it names a session that has finished: what `finished` says,
    ///   `not_found` for a tool that only reads and `not_running` for one
    ///   that acts on the session;
    /// - it is `<host>/…` and no computer has that name: `host_unknown`;
    /// - a computer that might hold it could not answer: that computer's
    ///   error (`engine_down`, `host_unavailable`, ...).
    ///
    /// The computer's name in `<host>/<address>` is taken without regard to
    /// letter case: `Studio/t5` is `studio/t5`. (An id is tried as it was
    /// written first, so a session whose own name holds a slash is still
    /// found by that name.)
    pub fn find(&self, id: &str, finished: Finished) -> ToolResult<SessionRow> {
        match self.find_as_written(id, finished) {
            Err(error) if matches!(error.code, ErrorCode::NotFound | ErrorCode::HostUnknown) => {
                match self.in_the_hosts_own_case(id) {
                    Some(id) => self.find_as_written(&id, finished),
                    None => Err(error),
                }
            }
            found => found,
        }
    }

    /// `id` with its computer's name written the way that computer is
    /// known, when it was written in another letter case.
    pub fn in_the_hosts_own_case(&self, id: &str) -> Option<String> {
        let (host, address) = id.split_once('/')?;
        let wanted = host.to_lowercase();
        let asked = self.computers.iter().map(|computer| computer.host.as_str());
        let known = asked.chain(self.known_hosts.iter().map(String::as_str));
        let own = known.into_iter().find(|known| *known != host && known.to_lowercase() == wanted)?;
        Some(format!("{own}/{address}"))
    }

    fn find_as_written(&self, id: &str, finished: Finished) -> ToolResult<SessionRow> {
        let rows = self.rows();
        let not_found = match find_session(&rows, id) {
            Ok(row) => return Ok(row.clone()),
            Err(error) if error.code != ErrorCode::NotFound => return Err(error),
            Err(error) => error,
        };
        if self.exited(id).is_some() {
            return Err(match finished {
                Finished::NotFound => not_found,
                Finished::NotRunning => ToolError::new(
                    ErrorCode::NotRunning,
                    format!("\"{id}\" has finished; nothing runs there any more."),
                ),
            });
        }
        if let Some((host, _)) = id.split_once('/') {
            if let Some(computer) = self.computers.iter().find(|computer| computer.host == host) {
                // That computer was asked: it does not have it, or it did not answer.
                return Err(computer.sessions.as_ref().err().cloned().unwrap_or(not_found));
            }
            if !self.known_hosts.iter().any(|known| known == host) {
                let mut unknown = host_unknown(host);
                unknown.message =
                    format!("No session matches \"{id}\", and no computer is named \"{host}\".");
                return Err(unknown);
            }
            return Err(not_found);
        }
        // It may live on a computer that did not answer.
        Err(self.first_failure().cloned().unwrap_or(not_found))
    }
}
