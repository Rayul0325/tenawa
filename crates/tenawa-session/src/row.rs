//! The session row and how one computer's terminals become rows.

use crate::agent::AgentLookup;
use crate::input::Lifecycle;
use crate::input::{Audience, HostContext, TerminalInput};
use crate::state::{SessionState, WaitKind, derive_state};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use tenawa_core::System;
use tenawa_core::engine::{
    ATTACH_COMMAND, LABEL_KEPT, LABEL_ORIGIN, LABEL_SEEN, ORIGIN_CAPTURED, ORIGIN_OPENED, PROGRAM,
    PROGRAM_BINARY,
};

/// How a session came to be.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Origin {
    /// A terminal window turned into a session by capture.
    Captured,
    /// Opened by tenawa.
    Opened,
    /// Already in the engine, unrelated to tenawa.
    Engine,
}

impl Origin {
    pub fn as_str(self) -> &'static str {
        match self {
            Origin::Captured => "captured",
            Origin::Opened => "opened",
            Origin::Engine => "engine",
        }
    }

    /// From a terminal's engine labels: the `tenawa.origin` label, and
    /// `engine` when the label is missing or holds any other value.
    pub fn from_labels(labels: &BTreeMap<String, String>) -> Origin {
        match labels.get(LABEL_ORIGIN).map(String::as_str) {
            Some(ORIGIN_CAPTURED) => Origin::Captured,
            Some(ORIGIN_OPENED) => Origin::Opened,
            _ => Origin::Engine,
        }
    }
}

/// One running session, as every tool shows it.
///
/// Serializes to exactly the keys of the product rule, in its order. `hidden`
/// is present only in rows built for an inside caller.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionRow {
    /// The bare engine address (`t5`) for this computer's own rows; see
    /// [`crate::qualified_id`] for the `<host>/<address>` form.
    pub id: String,
    pub host: String,
    /// The terminal's name.
    pub name: Option<String>,
    /// The terminal's title.
    pub title: String,
    /// The program's folder now, or the launch folder when that is not known.
    pub folder: String,
    /// The foreground program's file name; empty when the engine reports none.
    pub program: String,
    /// The matching agent definition's name.
    pub agent: Option<String>,
    pub state: SessionState,
    pub wait_kind: Option<WaitKind>,
    /// The status message; empty without a status.
    pub msg: String,
    pub turn: u64,
    /// `state` is `done`.
    pub unseen: bool,
    pub muted: bool,
    pub kept: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hidden: Option<bool>,
    pub origin: Origin,
    /// The id of the session that started this one. `None` in a row built
    /// for an outside caller when that session is hidden.
    pub parent: Option<String>,
    /// When the service saw the session enter this state (RFC 3339).
    pub since: Option<String>,
    /// An inside mark, never serialized: the `blocked` of this row was told
    /// by the session's screen (an agent that reports no status asks its
    /// first question), not reported by the agent. No caller sees it and a
    /// row read back from JSON never has it. Only the screen reader of the
    /// tools crate sets it, and only the alert rules read it: such a wait is
    /// no proof that the session was busy.
    #[serde(skip)]
    pub told_by_screen: bool,
}

impl SessionRow {
    /// This row's id in the `<host>/<address>` form.
    pub fn qualified_id(&self) -> String {
        crate::input::qualified_id(&self.host, &self.id)
    }
}

/// A terminal the engine still lists but that has finished: `exited`, never
/// in a session list, and nothing can be sent to it (`not_running`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExitedSession {
    pub id: String,
    pub host: String,
    pub name: Option<String>,
}

/// What one terminal is to one audience.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SessionEntry {
    /// A running session and its row.
    Running(Box<SessionRow>),
    /// Known, but finished.
    Exited(ExitedSession),
    /// Hidden from this audience: it does not exist.
    Absent,
}

/// One computer's sessions as one audience may know them.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct HostSessions {
    /// The running sessions, in the engine's order.
    pub rows: Vec<SessionRow>,
    /// The finished ones (not part of any list).
    pub exited: Vec<ExitedSession>,
}

impl HostSessions {
    /// [`crate::find_session`] among this computer's running sessions.
    pub fn find(&self, id: &str) -> Result<&SessionRow, tenawa_core::ToolError> {
        crate::lookup::find_session(&self.rows, id)
    }

    /// Whether `id` is known but not running: it names no running session and
    /// does name a finished one. Tools that send to a session answer
    /// `not_running` for it.
    pub fn is_exited(&self, id: &str) -> bool {
        let names_no_running_session =
            matches!(self.find(id), Err(error) if error.code == tenawa_core::ErrorCode::NotFound);
        names_no_running_session && crate::lookup::is_exited(&self.exited, id)
    }
}

/// Whether a terminal was started to show another one through the engine's
/// `attach`: somewhere in the argument vector it was LAUNCHED with, an element
/// whose file name is the engine's (`hc` or `herdr-core`) is followed at once
/// by the element `attach`.
///
/// This reads the launch vector and never the foreground program: the launch
/// vector does not change while the terminal lives, the foreground does, and
/// a terminal that came and went from the session list would be taken for an
/// ended session by whoever watches the list. A viewer started inside a shell
/// (`/bin/zsh -lic '"$@"; exec "$0" -li' /bin/zsh hc attach t5`) is found
/// wherever the pair stands. Words inside one element (`"run hc attach t5"`)
/// are not looked at.
fn started_as_viewer(system: System, argv: &[String]) -> bool {
    argv.windows(2).any(|pair| {
        let engine = match system {
            System::Unix => {
                let name = pair[0].rsplit('/').next().unwrap_or(&pair[0]);
                name == PROGRAM || name == PROGRAM_BINARY
            }
            // Either separator, any case, with or without `.exe`.
            System::Windows => {
                let name = pair[0].rsplit(['/', '\\']).next().unwrap_or(&pair[0]).to_ascii_lowercase();
                let name = name.strip_suffix(".exe").unwrap_or(&name);
                name == PROGRAM || name == PROGRAM_BINARY
            }
        };
        engine && pair[1] == ATTACH_COMMAND
    })
}

/// What `terminal` is to `audience`: a running session with its row, a
/// finished one, or nothing at all.
pub fn session_entry(
    ctx: &HostContext,
    terminal: &TerminalInput,
    agents: &dyn AgentLookup,
    audience: Audience,
) -> SessionEntry {
    // First of all, before the hidden check and before the finished branch: a
    // terminal the engine's `attach` was started in is no session at any
    // time, for anybody, and no record of it stays when it ends.
    if Origin::from_labels(&terminal.labels) == Origin::Engine
        && started_as_viewer(System::THIS, &terminal.argv)
    {
        return SessionEntry::Absent;
    }
    if ctx.hidden_from(audience, &terminal.address) {
        return SessionEntry::Absent;
    }
    if terminal.life == Lifecycle::Finished {
        return SessionEntry::Exited(ExitedSession {
            id: terminal.address.clone(),
            host: ctx.host.clone(),
            name: terminal.name.clone(),
        });
    }
    let foreground = terminal.foreground.as_ref();
    let agent = foreground.and_then(|program| agents.agent_for(&program.name, &program.argv));
    let derived = derive_state(
        terminal.life,
        terminal.status.as_ref(),
        terminal.turn,
        terminal.labels.get(LABEL_SEEN).map(String::as_str),
        agent.is_some(),
    );
    let folder = foreground.map(|program| program.cwd.as_str()).filter(|folder| !folder.is_empty());
    SessionEntry::Running(Box::new(SessionRow {
        id: terminal.address.clone(),
        host: ctx.host.clone(),
        name: terminal.name.clone(),
        title: terminal.title.clone(),
        folder: folder.unwrap_or(&terminal.cwd).to_string(),
        program: foreground.map(|program| program.name.clone()).unwrap_or_default(),
        agent,
        state: derived.state,
        wait_kind: derived.wait_kind,
        msg: terminal.status.as_ref().map(|status| status.msg.clone()).unwrap_or_default(),
        turn: terminal.turn,
        unseen: derived.unseen,
        muted: ctx.is_muted(&terminal.address),
        kept: terminal.labels.get(LABEL_KEPT).is_some_and(|value| value == "true"),
        hidden: match audience {
            Audience::Inside => Some(ctx.is_hidden(&terminal.address)),
            Audience::Outside => None,
        },
        origin: Origin::from_labels(&terminal.labels),
        // A hidden session does not exist for this audience: neither does
        // its address as somebody's parent.
        parent: terminal.parent.clone().filter(|parent| !ctx.hidden_from(audience, parent)),
        since: ctx.since_for(&terminal.address).map(str::to_string),
        told_by_screen: false,
    }))
}

/// The sessions of one computer for `audience`.
pub fn build_sessions(
    ctx: &HostContext,
    terminals: &[TerminalInput],
    agents: &dyn AgentLookup,
    audience: Audience,
) -> HostSessions {
    let mut sessions = HostSessions::default();
    for terminal in terminals {
        match session_entry(ctx, terminal, agents, audience) {
            SessionEntry::Running(row) => sessions.rows.push(*row),
            SessionEntry::Exited(exited) => sessions.exited.push(exited),
            SessionEntry::Absent => {}
        }
    }
    sessions
}

#[cfg(test)]
mod tests {
    use super::*;

    fn argv(words: &[&str]) -> Vec<String> {
        words.iter().map(|word| (*word).to_string()).collect()
    }

    #[test]
    fn by_the_rules_of_windows_the_viewer_is_known_under_a_full_path_and_with_exe() {
        for program in [r"C:\Tools\herdr-core.exe", r"C:\Tools\HC.EXE", "C:/Tools/herdr-core", "hc"] {
            let started = argv(&[program, "attach", "t5"]);
            assert!(started_as_viewer(System::Windows, &started), "{program}");
        }
        assert!(!started_as_viewer(System::Windows, &argv(&[r"C:\Tools\other.exe", "attach", "t5"])));
        assert!(!started_as_viewer(System::Windows, &argv(&[r"C:\Tools\hc.exe", "list"])));
    }

    #[test]
    fn by_the_rules_of_the_other_systems_the_viewer_is_known_as_it_was() {
        assert!(started_as_viewer(System::Unix, &argv(&["/usr/local/bin/hc", "attach", "t5"])));
        // A backslash is no separator there, and `.exe` and capitals are other names.
        for program in [r"C:\Tools\hc", "hc.exe", "HC"] {
            assert!(!started_as_viewer(System::Unix, &argv(&[program, "attach", "t5"])), "{program}");
        }
    }
}
