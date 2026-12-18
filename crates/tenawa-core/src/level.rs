//! Levels of an outside connection and the kinds of caller.

use serde::{Deserialize, Serialize};

/// What an outside connection may do. There are exactly two levels and no
/// default: a connection without a chosen level does not exist.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Level {
    /// Read only.
    View,
    /// Everything.
    Full,
}

impl Level {
    pub fn as_str(self) -> &'static str {
        match self {
            Level::View => "view",
            Level::Full => "full",
        }
    }

    pub fn parse(word: &str) -> Option<Level> {
        match word {
            "view" => Some(Level::View),
            "full" => Some(Level::Full),
            _ => None,
        }
    }

    /// Whether a connection at this level may use something that needs `needed`.
    pub fn allows(self, needed: Level) -> bool {
        self >= needed
    }
}

/// Who made a call, as written to the call history (`caller_kind`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CallerKind {
    /// An outside connection (login, key). Level-checked and redacted.
    Connection,
    /// The command line on this (or a joined) computer. Inside caller.
    Cli,
    /// The stdio MCP entry on this (or a joined) computer. Inside caller.
    Stdio,
}

impl CallerKind {
    pub fn as_str(self) -> &'static str {
        match self {
            CallerKind::Connection => "connection",
            CallerKind::Cli => "cli",
            CallerKind::Stdio => "stdio",
        }
    }

    /// Inside callers may do everything, see hidden sessions and get
    /// unredacted results.
    pub fn is_inside(self) -> bool {
        !matches!(self, CallerKind::Connection)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn full_allows_view_but_not_the_reverse() {
        assert!(Level::Full.allows(Level::View));
        assert!(Level::Full.allows(Level::Full));
        assert!(Level::View.allows(Level::View));
        assert!(!Level::View.allows(Level::Full));
    }

    #[test]
    fn words() {
        assert_eq!(Level::parse("view"), Some(Level::View));
        assert_eq!(Level::parse("full"), Some(Level::Full));
        assert_eq!(Level::parse("admin"), None);
        assert_eq!(Level::Full.as_str(), "full");
        assert!(CallerKind::Cli.is_inside());
        assert!(CallerKind::Stdio.is_inside());
        assert!(!CallerKind::Connection.is_inside());
    }
}
