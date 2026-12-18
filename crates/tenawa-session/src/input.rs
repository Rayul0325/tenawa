//! The plain values the session rules are computed from.
//!
//! A later task maps the engine's terminal records and the store's marks onto
//! these types. Only what a rule consumes is here: the engine's `reported`
//! flag, the foreground `pid` and the status `title` decide nothing and are
//! left out.

use std::collections::{BTreeMap, BTreeSet};
use tenawa_core::CallerKind;

/// Whether the engine still runs a terminal (its `state`: `live` or `finished`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Lifecycle {
    #[default]
    Live,
    Finished,
}

impl Lifecycle {
    /// From the engine's `state` word. Only `finished` is finished: a word
    /// the engine does not document is taken as still running, because
    /// nothing said the terminal ended.
    pub fn from_engine_word(word: &str) -> Lifecycle {
        if word == "finished" { Lifecycle::Finished } else { Lifecycle::Live }
    }
}

/// The program's own report about what it is doing.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct StatusInput {
    /// `idle`, `working`, `done`, `blocked`, `error`, or any other word.
    pub state: String,
    /// `permission`, `question` or `auth` when the program said why it waits.
    pub kind: Option<String>,
    /// The program's one-line message.
    pub msg: String,
}

/// What runs in the terminal right now.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ForegroundInput {
    /// The program's file name as the OS has it (`node`, `vim`, `zsh`).
    pub name: String,
    pub argv: Vec<String>,
    /// The program's folder now. Empty when the OS could not tell.
    pub cwd: String,
}

/// What the engine reports about one terminal.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct TerminalInput {
    /// The engine address (`t7`).
    pub address: String,
    pub name: Option<String>,
    pub title: String,
    /// The folder the terminal was started in.
    pub cwd: String,
    /// The argument vector the terminal was started with. It never changes
    /// while the terminal lives (the foreground program does). Empty when
    /// the engine did not say.
    pub argv: Vec<String>,
    /// The engine labels, free-form.
    pub labels: BTreeMap<String, String>,
    /// The address of the terminal that started this one.
    pub parent: Option<String>,
    pub life: Lifecycle,
    /// `None` when the program never reported, or after it exited.
    pub status: Option<StatusInput>,
    /// Goes up each time the status leaves `working`.
    pub turn: u64,
    /// `None` once the terminal has finished.
    pub foreground: Option<ForegroundInput>,
}

/// Who the result is for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Audience {
    /// The command line and the stdio entry: sees everything, rows carry `hidden`.
    Inside,
    /// An outside connection: hidden sessions do not exist, rows carry no `hidden`.
    Outside,
}

impl From<CallerKind> for Audience {
    fn from(kind: CallerKind) -> Audience {
        if kind.is_inside() { Audience::Inside } else { Audience::Outside }
    }
}

/// One computer: its host name and tenawa's own marks about its sessions.
///
/// Marks and `since` are keyed by session id. Both the bare address (`t5`)
/// and the `<host>/<address>` form of this host are understood.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct HostContext {
    /// The host name of this computer.
    pub host: String,
    /// Ids of hidden sessions.
    pub hidden: BTreeSet<String>,
    /// Ids of muted sessions.
    pub muted: BTreeSet<String>,
    /// When the service saw each session enter its current state (RFC 3339).
    /// Only carried into the row.
    pub since: BTreeMap<String, String>,
}

impl HostContext {
    /// Whether the session carries the hidden mark.
    pub fn is_hidden(&self, id: &str) -> bool {
        self.keys(id).iter().any(|key| self.hidden.contains(key.as_str()))
    }

    /// Whether the session carries the muted mark.
    pub fn is_muted(&self, id: &str) -> bool {
        self.keys(id).iter().any(|key| self.muted.contains(key.as_str()))
    }

    /// Whether the session does not exist as far as `audience` is concerned.
    /// Use it to drop hidden sessions from anything an outside caller gets
    /// (raw engine results, history lines, alerts).
    pub fn hidden_from(&self, audience: Audience, id: &str) -> bool {
        audience == Audience::Outside && self.is_hidden(id)
    }

    /// The `since` time recorded for the session.
    pub fn since_for(&self, id: &str) -> Option<&str> {
        self.keys(id).iter().find_map(|key| self.since.get(key.as_str())).map(String::as_str)
    }

    /// The two spellings under which a mark for this host's session may be stored.
    fn keys(&self, id: &str) -> [String; 2] {
        let address = local_address(&self.host, id);
        [address.to_string(), qualified_id(&self.host, address)]
    }
}

/// The `<host>/<address>` form of a session id, for callers that merge the
/// sessions of several computers.
pub fn qualified_id(host: &str, address: &str) -> String {
    format!("{host}/{address}")
}

/// The bare address of an id given as `<host>/<address>` for this `host`.
/// Any other id (a bare address, a name, another host's id) is returned as is.
pub fn local_address<'a>(host: &str, id: &'a str) -> &'a str {
    id.strip_prefix(host).and_then(|rest| rest.strip_prefix('/')).unwrap_or(id)
}
