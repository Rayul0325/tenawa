//! Who makes a call.

use tenawa_core::{CallerKind, Level};
use tenawa_session::Audience;

/// The caller of a tool: its kind, the name written to the history, and for
/// a connection its level.
///
/// Inside callers (command line, stdio) have no level: they may do
/// everything. A connection always has one.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Caller {
    kind: CallerKind,
    name: String,
    level: Option<Level>,
    /// The id of the connection, where the caller was admitted as one.
    connection: Option<String>,
}

impl Caller {
    /// The command line on this computer (`cli`).
    pub fn cli() -> Caller {
        Caller {
            kind: CallerKind::Cli,
            name: CallerKind::Cli.as_str().to_string(),
            level: None,
            connection: None,
        }
    }

    /// The stdio MCP entry on this computer (`stdio`).
    pub fn stdio() -> Caller {
        Caller {
            kind: CallerKind::Stdio,
            name: CallerKind::Stdio.as_str().to_string(),
            level: None,
            connection: None,
        }
    }

    /// The command line of a joined computer (`<host>:cli`).
    pub fn joined_cli(host: &str) -> Caller {
        Caller { kind: CallerKind::Cli, name: format!("{host}:cli"), level: None, connection: None }
    }

    /// The stdio MCP entry of a joined computer (`<host>:stdio`).
    pub fn joined_stdio(host: &str) -> Caller {
        Caller { kind: CallerKind::Stdio, name: format!("{host}:stdio"), level: None, connection: None }
    }

    /// An outside connection with its name and level.
    pub fn connection(name: impl Into<String>, level: Level) -> Caller {
        Caller { kind: CallerKind::Connection, name: name.into(), level: Some(level), connection: None }
    }

    /// The same caller, known as the connection with this id: what the
    /// service remembers for one connection is kept under it (a name can
    /// be given to another connection later, an id cannot).
    #[must_use]
    pub fn with_connection_id(mut self, id: impl Into<String>) -> Caller {
        self.connection = Some(id.into());
        self
    }

    /// A caller read back from its parts (where a call crosses a computer
    /// boundary). `None` when the parts do not fit: a connection without a
    /// level, or an inside caller with one.
    pub fn from_parts(kind: CallerKind, name: impl Into<String>, level: Option<Level>) -> Option<Caller> {
        (kind.is_inside() == level.is_none()).then(|| Caller {
            kind,
            name: name.into(),
            level,
            connection: None,
        })
    }

    pub fn kind(&self) -> CallerKind {
        self.kind
    }

    /// The name written to the history: the connection's name, `cli`,
    /// `stdio`, or `<host>:cli` from a joined computer.
    pub fn name(&self) -> &str {
        &self.name
    }

    /// The id of the connection this caller was admitted as, when it is known.
    pub fn connection_id(&self) -> Option<&str> {
        self.connection.as_deref()
    }

    /// The level of a connection; `None` for an inside caller.
    pub fn level(&self) -> Option<Level> {
        self.level
    }

    /// Inside callers may do everything, see hidden sessions and get results
    /// unredacted.
    pub fn is_inside(&self) -> bool {
        self.kind.is_inside()
    }

    /// Whose eyes session rows are built for.
    pub fn audience(&self) -> Audience {
        Audience::from(self.kind)
    }

    /// Whether this caller may use something that needs `needed`.
    pub fn may(&self, needed: Level) -> bool {
        self.level.is_none_or(|level| level.allows(needed))
    }

    /// The key the runaway guard counts this caller under.
    pub(crate) fn guard_key(&self) -> String {
        format!("{}:{}", self.kind.as_str(), self.name)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_kinds_and_levels() {
        let cli = Caller::cli();
        assert_eq!((cli.kind(), cli.name(), cli.level()), (CallerKind::Cli, "cli", None));
        let stdio = Caller::stdio();
        assert_eq!((stdio.kind(), stdio.name(), stdio.level()), (CallerKind::Stdio, "stdio", None));
        assert_eq!(Caller::joined_cli("studio").name(), "studio:cli");
        assert_eq!(Caller::joined_cli("studio").kind(), CallerKind::Cli);
        assert_eq!(Caller::joined_stdio("studio").name(), "studio:stdio");
        let bot = Caller::connection("bot", Level::View);
        assert_eq!((bot.kind(), bot.name(), bot.level()), (CallerKind::Connection, "bot", Some(Level::View)));
    }

    #[test]
    fn inside_callers_may_do_everything_and_a_connection_what_its_level_allows() {
        for inside in [Caller::cli(), Caller::stdio(), Caller::joined_cli("studio")] {
            assert!(inside.is_inside());
            assert_eq!(inside.audience(), Audience::Inside);
            assert!(inside.may(Level::View) && inside.may(Level::Full));
        }
        let view = Caller::connection("bot", Level::View);
        assert!(!view.is_inside());
        assert_eq!(view.audience(), Audience::Outside);
        assert!(view.may(Level::View) && !view.may(Level::Full));
        assert!(Caller::connection("app", Level::Full).may(Level::Full));
    }

    #[test]
    fn parts_must_fit() {
        assert_eq!(
            Caller::from_parts(CallerKind::Connection, "bot", Some(Level::Full)),
            Some(Caller::connection("bot", Level::Full))
        );
        assert_eq!(
            Caller::from_parts(CallerKind::Cli, "studio:cli", None),
            Some(Caller::joined_cli("studio"))
        );
        assert_eq!(Caller::from_parts(CallerKind::Connection, "bot", None), None);
        assert_eq!(Caller::from_parts(CallerKind::Stdio, "stdio", Some(Level::Full)), None);
    }

    #[test]
    fn a_connection_named_like_an_inside_caller_is_counted_apart() {
        assert_ne!(Caller::connection("cli", Level::Full).guard_key(), Caller::cli().guard_key());
    }
}
