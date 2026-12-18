//! Claude Code's conversation logs.
//!
//! One file per conversation, `<log folder>/<project>/<session>.jsonl`, one
//! JSON record per line. The records read here:
//!
//! - every record: `timestamp` (RFC 3339), `sessionId`, `cwd`;
//! - `type: "user"` and `type: "assistant"`: `message.content`, which is a
//!   text or a list of blocks; only blocks of `type: "text"` are what was
//!   said (thinking, tool calls and tool results are not).
//!
//! Records marked `isSidechain` belong to a helper agent and are not part of
//! the conversation; records marked `isMeta` were written by the program.

use super::lenient::{self, TextOrObjects};
use super::record::{Record, Speaker, parse_time};
use serde::Deserialize;

#[derive(Deserialize)]
struct Line {
    #[serde(rename = "type", default, deserialize_with = "lenient::text")]
    kind: Option<String>,
    #[serde(default, deserialize_with = "lenient::text")]
    timestamp: Option<String>,
    #[serde(rename = "sessionId", default, deserialize_with = "lenient::text")]
    session_id: Option<String>,
    #[serde(default, deserialize_with = "lenient::text")]
    cwd: Option<String>,
    #[serde(rename = "isSidechain", default, deserialize_with = "lenient::flag")]
    sidechain: bool,
    #[serde(rename = "isMeta", default, deserialize_with = "lenient::flag")]
    meta: bool,
    #[serde(default, deserialize_with = "lenient::object")]
    message: Option<Message>,
}

#[derive(Deserialize)]
struct Message {
    #[serde(default, deserialize_with = "lenient::text_or_objects")]
    content: TextOrObjects<Block>,
}

#[derive(Deserialize)]
struct Block {
    #[serde(rename = "type", default, deserialize_with = "lenient::text")]
    kind: Option<String>,
    #[serde(default, deserialize_with = "lenient::text")]
    text: Option<String>,
}

/// What one line of a Claude log says; `None` for a line that is not a
/// record of the conversation.
pub(crate) fn interpret(line: &str) -> Option<Record> {
    let line: Line = serde_json::from_str(line).ok()?;
    if line.sidechain {
        return None;
    }
    let speaker = match line.kind.as_deref() {
        Some("user") => Some(Speaker::User),
        Some("assistant") => Some(Speaker::Agent),
        _ => None,
    };
    let said = match (speaker, line.meta, line.message) {
        (Some(_), false, Some(message)) => match message.content {
            TextOrObjects::Text(text) => vec![text],
            TextOrObjects::Objects(blocks) => blocks
                .into_iter()
                .filter(|block| block.kind.as_deref() == Some("text"))
                .filter_map(|block| block.text)
                .collect(),
            TextOrObjects::Nothing => Vec::new(),
        },
        _ => Vec::new(),
    };
    Some(Record {
        at: line.timestamp.as_deref().and_then(parse_time),
        started: None,
        session_id: line.session_id,
        folder: line.cwd,
        speaker,
        said,
        limits: None,
    })
}
