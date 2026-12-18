//! Synthetic conversation logs in the two formats, for tests. Nothing here
//! is copied from a real log: every line is made up.
#![allow(dead_code)]

use chrono::{DateTime, Utc};
use serde_json::{Value, json};
use std::fs;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

pub fn at(time: &str) -> DateTime<Utc> {
    DateTime::parse_from_rfc3339(time).unwrap().with_timezone(&Utc)
}

/// A user prompt in Claude Code's format.
pub fn claude_user(time: &str, session: &str, cwd: &str, text: &str) -> String {
    json!({"type": "user", "timestamp": time, "sessionId": session, "cwd": cwd, "isSidechain": false,
        "uuid": "u-1", "message": {"role": "user", "content": text}})
    .to_string()
}

/// A reply in Claude Code's format: thinking, the text, and a tool call.
pub fn claude_reply(time: &str, session: &str, cwd: &str, text: &str) -> String {
    json!({"type": "assistant", "timestamp": time, "sessionId": session, "cwd": cwd, "isSidechain": false,
    "message": {"role": "assistant", "content": [
        {"type": "thinking", "thinking": "thinking about quokkas"},
        {"type": "text", "text": text},
        {"type": "tool_use", "name": "Bash", "input": {"command": "grep narwhal"}}
    ]}})
    .to_string()
}

/// Any other record of Claude Code's format, with fields of the caller's choice.
pub fn claude_other(kind: &str, time: &str, session: &str, extra: Value) -> String {
    let mut line = json!({"type": kind, "timestamp": time, "sessionId": session});
    if let (Some(line), Some(extra)) = (line.as_object_mut(), extra.as_object()) {
        line.extend(extra.clone());
    }
    line.to_string()
}

/// The first record of a Codex log.
pub fn codex_meta(time: &str, id: &str, cwd: &str) -> String {
    json!({"timestamp": time, "type": "session_meta", "payload": {"id": id, "timestamp": time, "cwd": cwd,
        "originator": "codex_cli_rs", "base_instructions": {"text": "instructions about ocelots"}}})
    .to_string()
}

/// A message in Codex's format. `role` is `user`, `assistant` or `developer`.
pub fn codex_message(time: &str, role: &str, text: &str) -> String {
    let kind = if role == "assistant" { "output_text" } else { "input_text" };
    json!({"timestamp": time, "type": "response_item", "payload": {"type": "message", "role": role,
        "content": [{"type": kind, "text": text}]}})
    .to_string()
}

/// A user message in Codex's format that holds several texts, one item each.
pub fn codex_user_items(time: &str, texts: &[&str]) -> String {
    let items: Vec<Value> = texts.iter().map(|text| json!({"type": "input_text", "text": text})).collect();
    json!({"timestamp": time, "type": "response_item", "payload": {"type": "message", "role": "user",
        "content": items}})
    .to_string()
}

/// An event of Codex's format with this payload.
pub fn codex_event(time: &str, payload: Value) -> String {
    json!({"timestamp": time, "type": "event_msg", "payload": payload}).to_string()
}

/// Codex's record of the account limits as they stood at `time`.
pub fn codex_limits(time: &str, limits: Value) -> String {
    codex_event(time, json!({"type": "token_count", "info": null, "rate_limits": limits}))
}

/// Write a log file (one line per element, each ended by a newline) and set
/// when it was last modified.
pub fn write_log(path: &Path, lines: &[String], modified: &str) -> PathBuf {
    let mut text = lines.join("\n");
    text.push('\n');
    write_bytes(path, text.as_bytes(), modified)
}

/// Write a file as these bytes and set when it was last modified.
pub fn write_bytes(path: &Path, bytes: &[u8], modified: &str) -> PathBuf {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, bytes).unwrap();
    set_modified(path, modified);
    path.to_path_buf()
}

pub fn set_modified(path: &Path, modified: &str) {
    let file = fs::File::options().write(true).open(path).unwrap();
    file.set_modified(SystemTime::from(at(modified))).unwrap();
}

/// The same lines as a zstd-compressed file.
pub fn compressed(lines: &[String]) -> Vec<u8> {
    let mut text = lines.join("\n");
    text.push('\n');
    ruzstd::encoding::compress_to_vec(text.as_bytes(), ruzstd::encoding::CompressionLevel::Fastest)
}
