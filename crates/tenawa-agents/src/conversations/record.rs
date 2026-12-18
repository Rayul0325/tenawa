//! What one line of a log says, whatever the format.

use super::codex::LimitsRecord;
use chrono::{DateTime, Utc};

/// Who said something.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Speaker {
    User,
    Agent,
}

/// One record of a conversation log, reduced to what tenawa reads.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Record {
    /// When the record was written.
    pub(crate) at: Option<DateTime<Utc>>,
    /// When the conversation started, for a record that says so.
    pub(crate) started: Option<DateTime<Utc>>,
    /// The conversation's id.
    pub(crate) session_id: Option<String>,
    /// The folder the conversation ran in.
    pub(crate) folder: Option<String>,
    /// Who spoke, for a record that holds something said.
    pub(crate) speaker: Option<Speaker>,
    /// The texts that were said, in order.
    pub(crate) said: Vec<String>,
    /// The account limits, for a record that holds them.
    pub(crate) limits: Option<LimitsRecord>,
}

/// A time as the logs write it (RFC 3339).
pub(crate) fn parse_time(text: &str) -> Option<DateTime<Utc>> {
    DateTime::parse_from_rfc3339(text).ok().map(|time| time.with_timezone(&Utc))
}
