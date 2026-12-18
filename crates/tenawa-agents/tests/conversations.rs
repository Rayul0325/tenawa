//! Reading past conversations from the two log formats, over synthetic logs.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;
mod logs_support;

use common::Scratch;
use logs_support::{
    at, claude_other, claude_reply, claude_user, codex_event, codex_message, codex_meta, codex_user_items,
    compressed, set_modified, write_bytes, write_log,
};
use serde_json::json;
use std::borrow::Cow;
use std::cell::Cell;
use std::fs;
use std::path::PathBuf;
use tenawa_agents::{
    Conversation, Found, HistoryError, HistoryFormat, LogSource, MAX_FIRST_PROMPT_CHARS, MAX_LINE_BYTES,
    MAX_SNIPPET_CHARS, Search, conversations, search_across, search_conversations,
};

const CLAUDE: HistoryFormat = HistoryFormat::Claude;
const CODEX: HistoryFormat = HistoryFormat::Codex;

/// A scratch folder with a Claude log folder and a Codex log folder in it.
struct Logs {
    scratch: Scratch,
}

impl Logs {
    fn new(tag: &str) -> Logs {
        Logs { scratch: Scratch::new(tag) }
    }

    fn claude_dir(&self) -> PathBuf {
        self.scratch.path().join("account-one").join("projects")
    }

    fn codex_dir(&self) -> PathBuf {
        self.scratch.path().join("account-two").join("sessions")
    }

    /// A Claude log `<project>/<name>.jsonl`.
    fn claude(&self, project: &str, name: &str, lines: &[String], modified: &str) -> PathBuf {
        write_log(&self.claude_dir().join(project).join(format!("{name}.jsonl")), lines, modified)
    }

    /// A Codex log `<day>/rollout-<name>.jsonl` (`day` like `2026/03/01`).
    fn codex(&self, day: &str, name: &str, lines: &[String], modified: &str) -> PathBuf {
        write_log(&self.codex_dir().join(day).join(format!("rollout-{name}.jsonl")), lines, modified)
    }

    /// One Claude conversation of a prompt and a reply, both at `time`.
    fn claude_talk(&self, session: &str, time: &str, prompt: &str, reply: &str) -> PathBuf {
        let lines = [
            claude_user(time, session, "/work/alpha", prompt),
            claude_reply(time, session, "/work/alpha", reply),
        ];
        self.claude("-work-alpha", session, &lines, time)
    }
}

fn search(logs: &Logs, format: HistoryFormat, query: &str) -> Found {
    let dir = if format == CLAUDE { logs.claude_dir() } else { logs.codex_dir() };
    search_conversations(&dir, format, &Search::new(query, 20)).unwrap()
}

fn ids(found: &Found) -> Vec<&str> {
    found.hits.iter().map(|hit| hit.conversation.session_id.as_str()).collect()
}

#[test]
fn a_claude_log_is_one_conversation_with_its_folder_times_and_first_prompt() {
    let logs = Logs::new("claude-list");
    logs.claude(
        "-work-alpha",
        "sess-a",
        &[
            claude_other("permission-mode", "2026-03-01T08:59:59Z", "sess-a", json!({"mode": "default"})),
            claude_user("2026-03-01T09:00:00Z", "sess-a", "/work/alpha", "Fix the login bug"),
            claude_reply("2026-03-01T09:00:05Z", "sess-a", "/work/alpha", "The bug is in session.rs"),
            claude_user("2026-03-01T09:10:00.500Z", "sess-a", "/work/alpha", "Now add a test"),
        ],
        "2026-03-01T09:10:01Z",
    );

    let listed: Vec<Conversation> = conversations(&logs.claude_dir(), CLAUDE).unwrap().collect();
    assert_eq!(
        listed,
        [Conversation {
            session_id: "sess-a".to_string(),
            folder: "/work/alpha".to_string(),
            started_at: at("2026-03-01T08:59:59Z"),
            updated_at: at("2026-03-01T09:10:00.500Z"),
            first_prompt: "Fix the login bug".to_string(),
        }]
    );
}

#[test]
fn a_codex_log_is_one_conversation_with_its_folder_times_and_first_prompt() {
    let logs = Logs::new("codex-list");
    logs.codex(
        "2026/03/01",
        "2026-03-01T09-00-00-c0de",
        &[
            codex_meta("2026-03-01T09:00:00Z", "c0de-1", "/work/beta"),
            codex_message("2026-03-01T09:00:01Z", "developer", "You are a careful agent"),
            codex_message("2026-03-01T09:00:01Z", "user", "<environment_context>\n  <cwd>/x</cwd>"),
            codex_message("2026-03-01T09:00:02Z", "user", "Add a retry to the uploader"),
            codex_message("2026-03-01T09:00:09Z", "assistant", "The uploader now retries three times"),
            codex_event("2026-03-01T09:00:10Z", json!({"type": "task_complete"})),
        ],
        "2026-03-01T09:00:11Z",
    );

    let listed: Vec<Conversation> = conversations(&logs.codex_dir(), CODEX).unwrap().collect();
    assert_eq!(
        listed,
        [Conversation {
            session_id: "c0de-1".to_string(),
            folder: "/work/beta".to_string(),
            started_at: at("2026-03-01T09:00:00Z"),
            updated_at: at("2026-03-01T09:00:10Z"),
            first_prompt: "Add a retry to the uploader".to_string(),
        }]
    );
}

#[test]
fn a_hit_carries_a_snippet_around_the_first_match_and_a_miss_carries_nothing() {
    let logs = Logs::new("hit");
    logs.claude_talk("sess-a", "2026-03-01T09:00:00Z", "Fix the login bug", "The bug is in session.rs");
    logs.codex(
        "2026/03/01",
        "one",
        &[
            codex_meta("2026-03-01T09:00:00Z", "c0de-1", "/work/beta"),
            codex_message("2026-03-01T09:00:02Z", "user", "Add a retry to the uploader"),
            codex_message("2026-03-01T09:00:09Z", "assistant", "The uploader now retries three times"),
        ],
        "2026-03-01T09:00:11Z",
    );

    let claude = search(&logs, CLAUDE, "session.rs");
    assert!(claude.complete);
    assert_eq!(ids(&claude), ["sess-a"]);
    assert_eq!(claude.hits[0].snippet, "The bug is in session.rs");
    assert_eq!(claude.hits[0].conversation.first_prompt, "Fix the login bug");
    assert_eq!(claude.hits[0].conversation.folder, "/work/alpha");

    let codex = search(&logs, CODEX, "retries");
    assert_eq!(ids(&codex), ["c0de-1"]);
    assert_eq!(codex.hits[0].snippet, "The uploader now retries three times");
    // The first match counts: the prompt comes before the reply.
    assert_eq!(search(&logs, CODEX, "uploader").hits[0].snippet, "Add a retry to the uploader");

    for format in [CLAUDE, CODEX] {
        let miss = search(&logs, format, "kangaroo");
        assert!(miss.hits.is_empty() && miss.complete, "{format:?}");
    }
}

#[test]
fn only_what_was_said_is_searched_not_tools_thinking_or_inserted_context() {
    let logs = Logs::new("said");
    logs.claude(
        "-work-alpha",
        "sess-a",
        &[
            claude_user("2026-03-01T09:00:00Z", "sess-a", "/work/alpha", "<command-name>/wombat</command-name>"),
            claude_other(
                "user",
                "2026-03-01T09:00:01Z",
                "sess-a",
                json!({"isMeta": true, "message": {"role": "user", "content": "meta text about a platypus"}}),
            ),
            claude_other(
                "user",
                "2026-03-01T09:00:02Z",
                "sess-a",
                json!({"isSidechain": true, "message": {"role": "user", "content": "a helper was told about a lemur"}}),
            ),
            claude_other(
                "user",
                "2026-03-01T09:00:03Z",
                "sess-a",
                json!({"message": {"role": "user", "content": [
                    {"type": "tool_result", "content": "tool output about a walrus"},
                    {"type": "document", "text": "a block of another kind about an axolotl"},
                    {"type": "text", "text": "Please count the pelicans"}
                ]}}),
            ),
            claude_other(
                "attachment",
                "2026-03-01T09:00:04Z",
                "sess-a",
                json!({"attachment": {"content": "an attached note about a badger"}}),
            ),
            claude_reply("2026-03-01T09:00:05Z", "sess-a", "/work/alpha", "There are four pelicans"),
        ],
        "2026-03-01T09:00:06Z",
    );
    logs.codex(
        "2026/03/01",
        "one",
        &[
            codex_meta("2026-03-01T09:00:00Z", "c0de-1", "/work/beta"),
            codex_message("2026-03-01T09:00:01Z", "developer", "Developer rules about a heron"),
            codex_message(
                "2026-03-01T09:00:01Z",
                "user",
                "<environment_context>a marmot</environment_context>",
            ),
            codex_message("2026-03-01T09:00:02Z", "user", "Count the pelicans"),
            json!({"timestamp": "2026-03-01T09:00:02Z", "type": "response_item", "payload":
                {"type": "message", "role": "user", "content": [
                    {"type": "input_image", "text": "an item of another kind about an axolotl"}]}})
            .to_string(),
            codex_event(
                "2026-03-01T09:00:03Z",
                json!({"type": "agent_message", "message": "an event about a stoat"}),
            ),
            json!({"timestamp": "2026-03-01T09:00:04Z", "type": "response_item", "payload":
                {"type": "function_call_output", "output": "command output about a walrus"}})
            .to_string(),
        ],
        "2026-03-01T09:00:06Z",
    );

    assert_eq!(ids(&search(&logs, CLAUDE, "pelicans")), ["sess-a"]);
    for unsaid in ["wombat", "platypus", "lemur", "walrus", "badger", "quokkas", "narwhal", "axolotl"] {
        assert!(search(&logs, CLAUDE, unsaid).hits.is_empty(), "{unsaid}");
    }
    // The inserted command line is not the first prompt either.
    let listed: Vec<Conversation> = conversations(&logs.claude_dir(), CLAUDE).unwrap().collect();
    assert_eq!(listed[0].first_prompt, "Please count the pelicans");

    assert_eq!(ids(&search(&logs, CODEX, "pelicans")), ["c0de-1"]);
    for unsaid in ["heron", "marmot", "stoat", "walrus", "ocelots", "axolotl"] {
        assert!(search(&logs, CODEX, unsaid).hits.is_empty(), "{unsaid}");
    }
}

#[test]
fn the_instruction_files_codex_puts_before_a_conversation_are_not_what_was_said() {
    let logs = Logs::new("instructions");
    // What Codex writes before the first prompt: one user message whose
    // items are the instruction files it read and the environment.
    let block = |heading: &str| {
        format!("{heading}\n\n<INSTRUCTIONS>\n# House rules\n\nNever feed the capybara.\n</INSTRUCTIONS>")
    };
    let talk = |id: &str, heading: &str, prompt: &str| {
        let block = block(heading);
        [
            codex_meta("2026-03-01T09:00:00Z", id, "/work/beta"),
            codex_message("2026-03-01T09:00:00Z", "developer", "Developer rules about a heron"),
            codex_user_items(
                "2026-03-01T09:00:00Z",
                &[&block, "<environment_context>\n  <cwd>/work/beta</cwd>\n</environment_context>"],
            ),
            codex_message("2026-03-01T09:00:01Z", "user", prompt),
            codex_message("2026-03-01T09:00:02Z", "assistant", "Done"),
        ]
    };
    logs.codex(
        "2026/03/01",
        "one",
        &talk("c0de-1", "# AGENTS.md instructions", "Count the pelicans"),
        "2026-03-01T09:00:03Z",
    );
    // A heading line that goes on after those words (not seen in a real log:
    // the heading is judged by how it opens).
    logs.codex(
        "2026/03/02",
        "two",
        &talk("c0de-2", "# AGENTS.md instructions for /work/beta", "Count the storks"),
        "2026-03-02T09:00:03Z",
    );

    let listed: Vec<Conversation> = conversations(&logs.codex_dir(), CODEX).unwrap().collect();
    let prompts: Vec<&str> = listed.iter().map(|talk| talk.first_prompt.as_str()).collect();
    assert_eq!(prompts, ["Count the storks", "Count the pelicans"]);
    for unsaid in ["AGENTS.md instructions", "capybara", "House rules", "cwd"] {
        assert!(search(&logs, CODEX, unsaid).hits.is_empty(), "{unsaid}");
    }
    let found = search(&logs, CODEX, "pelicans");
    assert_eq!(ids(&found), ["c0de-1"]);
    assert_eq!(found.hits[0].snippet, "Count the pelicans");
}

#[test]
fn a_prompt_that_opens_with_a_heading_is_a_prompt() {
    let logs = Logs::new("heading");
    let prompt = "# Plan\n\nRewrite the uploader";
    logs.claude_talk("sess-a", "2026-03-01T09:00:00Z", prompt, "Rewritten");
    logs.codex(
        "2026/03/01",
        "one",
        &[
            codex_meta("2026-03-01T09:00:00Z", "c0de-1", "/work/beta"),
            codex_user_items(
                "2026-03-01T09:00:00Z",
                &["<environment_context>a marmot</environment_context>"],
            ),
            codex_message("2026-03-01T09:00:01Z", "user", prompt),
            codex_message("2026-03-01T09:00:02Z", "assistant", "Rewritten"),
        ],
        "2026-03-01T09:00:03Z",
    );

    for (format, id) in [(CLAUDE, "sess-a"), (CODEX, "c0de-1")] {
        let found = search(&logs, format, "plan rewrite");
        assert_eq!(ids(&found), [id], "{format:?}");
        assert_eq!(found.hits[0].conversation.first_prompt, "# Plan Rewrite the uploader", "{format:?}");
        assert_eq!(found.hits[0].snippet, "# Plan Rewrite the uploader", "{format:?}");
    }
}

#[test]
fn broken_and_half_written_lines_are_skipped_and_the_rest_is_read() {
    let logs = Logs::new("broken");
    let good = [
        claude_user("2026-03-01T09:00:00Z", "sess-a", "/work/alpha", "Fix the login bug"),
        "{\"type\":\"user\",\"timestamp\":\"2026-03-01T09:00:01Z\",\"message\":{\"role\":\"user\",\"content\":\"cut off about a gecko".to_string(),
        "not json at all, about a gecko".to_string(),
        String::new(),
        "[1, 2, \"a gecko in a list\"]".to_string(),
        json!({"type": "user", "timestamp": 12, "sessionId": ["sess-x"], "cwd": {"a": 1}, "isMeta": "no",
            "message": "a message that is no object, about a gecko"})
        .to_string(),
        json!({"type": "assistant", "timestamp": "yesterday", "sessionId": "sess-a",
            "message": {"role": "assistant", "content": [7, "loose", {"type": "text", "text": 5},
                {"type": "text", "text": "The bug is in session.rs"}]}})
        .to_string(),
        claude_user("2026-03-01T09:05:00Z", "sess-a", "/work/alpha", "Thanks"),
    ];
    let path = logs.claude("-work-alpha", "sess-a", &good, "2026-03-01T09:05:01Z");
    // A last line that is still being written: no newline, not yet whole.
    let mut bytes = fs::read(&path).unwrap();
    bytes.extend_from_slice(b"{\"type\":\"assistant\",\"timestamp\":\"2026-03-01T09:06:00Z\",\"message\":{\"role\":\"assistant\",\"content\":[{\"type\":\"text\",\"text\":\"half a sentence about a gec");
    bytes.extend_from_slice(&[0xff, 0xfe]);
    write_bytes(&path, &bytes, "2026-03-01T09:05:01Z");

    let found = search(&logs, CLAUDE, "session.rs");
    assert_eq!(ids(&found), ["sess-a"]);
    let talk = &found.hits[0].conversation;
    assert_eq!(talk.first_prompt, "Fix the login bug");
    assert_eq!((talk.started_at, talk.updated_at), (at("2026-03-01T09:00:00Z"), at("2026-03-01T09:05:00Z")));
    assert!(search(&logs, CLAUDE, "gecko").hits.is_empty());

    // The same for Codex.
    logs.codex(
        "2026/03/01",
        "one",
        &[
            "{\"timestamp\":\"2026-03-01T09:00:00Z\",\"type\":\"session_meta\",\"payload\":{\"id\":\"lost"
                .to_string(),
            codex_meta("2026-03-01T09:00:00Z", "c0de-1", "/work/beta"),
            json!({"timestamp": "2026-03-01T09:00:01Z", "type": "response_item", "payload": "a gecko"})
                .to_string(),
            json!({"timestamp": "2026-03-01T09:00:01Z", "type": "response_item", "payload":
                {"type": "message", "role": "user", "content": "loose text about a gecko"}})
            .to_string(),
            codex_message("2026-03-01T09:00:02Z", "user", "Add a retry to the uploader"),
        ],
        "2026-03-01T09:00:03Z",
    );
    assert_eq!(ids(&search(&logs, CODEX, "retry")), ["c0de-1"]);
    assert!(search(&logs, CODEX, "gecko").hits.is_empty());
}

#[test]
fn a_file_without_an_id_or_a_time_is_no_conversation() {
    let logs = Logs::new("no-id");
    logs.claude(
        "-work-alpha",
        "no-id",
        &[json!({"type": "user", "timestamp": "2026-03-01T09:00:00Z",
            "message": {"role": "user", "content": "a prompt about an ibis"}})
        .to_string()],
        "2026-03-01T09:00:01Z",
    );
    logs.claude(
        "-work-alpha",
        "no-time",
        &[json!({"type": "user", "sessionId": "sess-b",
            "message": {"role": "user", "content": "another prompt about an ibis"}})
        .to_string()],
        "2026-03-01T09:00:01Z",
    );
    logs.codex(
        "2026/03/01",
        "no-meta",
        &[codex_message("2026-03-01T09:00:02Z", "user", "a prompt about an ibis")],
        "2026-03-01T09:00:03Z",
    );
    assert!(search(&logs, CLAUDE, "ibis").hits.is_empty());
    assert!(search(&logs, CODEX, "ibis").hits.is_empty());
    assert_eq!(conversations(&logs.claude_dir(), CLAUDE).unwrap().count(), 0);
}

#[test]
fn a_large_file_is_read_through_and_a_line_over_the_limit_is_skipped() {
    let logs = Logs::new("large");
    let filler = "lorem ipsum dolor sit amet ".repeat(40);
    let mut lines =
        vec![claude_user("2026-03-01T09:00:00Z", "sess-big", "/work/alpha", "Start the long job")];
    for number in 0..12_000 {
        lines.push(claude_reply(
            "2026-03-01T09:00:01Z",
            "sess-big",
            "/work/alpha",
            &format!("{filler}{number}"),
        ));
    }
    // One line longer than a line may be: it is passed over, not loaded.
    let too_long = "x".repeat(MAX_LINE_BYTES);
    lines.push(claude_reply("2026-03-01T09:00:02Z", "sess-big", "/work/alpha", &format!("{too_long} okapi")));
    lines.push(claude_reply("2026-03-01T09:30:00Z", "sess-big", "/work/alpha", "The long job found a tapir"));
    let path = logs.claude("-work-alpha", "sess-big", &lines, "2026-03-01T09:30:01Z");
    assert!(fs::metadata(&path).unwrap().len() > 20 * 1024 * 1024, "the fixture should be large");

    let found = search(&logs, CLAUDE, "tapir");
    assert_eq!(ids(&found), ["sess-big"]);
    assert_eq!(found.hits[0].snippet, "The long job found a tapir");
    assert_eq!(found.hits[0].conversation.updated_at, at("2026-03-01T09:30:00Z"));
    assert!(search(&logs, CLAUDE, "okapi").hits.is_empty(), "the over-long line is not read");

    // A line of exactly the limit is still read.
    let head = claude_reply("2026-03-01T09:00:02Z", "sess-edge", "/work/alpha", "");
    let padding = "y".repeat(MAX_LINE_BYTES - head.len() - " zebu".len());
    let edge = claude_reply("2026-03-01T09:00:02Z", "sess-edge", "/work/alpha", &format!("{padding} zebu"));
    assert_eq!(edge.len(), MAX_LINE_BYTES);
    logs.claude("-work-alpha", "sess-edge", &[edge], "2026-03-01T09:00:03Z");
    assert_eq!(ids(&search(&logs, CLAUDE, "zebu")), ["sess-edge"]);
}

#[test]
fn matching_ignores_case_and_the_unicode_normalization_form() {
    let logs = Logs::new("forms");
    // "로그인" composed (NFC) in one log, decomposed (NFD) in the other.
    let composed = "\u{B85C}\u{ADF8}\u{C778}";
    let decomposed = "\u{1105}\u{1169}\u{1100}\u{1173}\u{110B}\u{1175}\u{11AB}";
    assert_ne!(composed, decomposed);
    logs.claude_talk("sess-nfc", "2026-03-01T09:00:00Z", &format!("{composed} 버그를 고쳐줘"), "Done");
    logs.claude_talk("sess-nfd", "2026-03-02T09:00:00Z", &format!("{decomposed} 화면 확인"), "DONE Too");

    for query in [composed, decomposed] {
        assert_eq!(ids(&search(&logs, CLAUDE, query)), ["sess-nfd", "sess-nfc"], "{query:?}");
    }
    assert_eq!(ids(&search(&logs, CLAUDE, "done")), ["sess-nfd", "sess-nfc"]);
    assert_eq!(ids(&search(&logs, CLAUDE, "DONE TOO")), ["sess-nfd"]);
    // The snippet is shown composed, whatever the log held.
    assert_eq!(search(&logs, CLAUDE, "화면").hits[0].snippet, format!("{composed} 화면 확인"));
    // A query without anything to look for finds nothing.
    assert!(search(&logs, CLAUDE, "  \n ").hits.is_empty());
}

#[test]
fn results_are_newest_first_and_at_most_the_limit() {
    let logs = Logs::new("limit");
    for (session, time) in [
        ("sess-2", "2026-03-02T09:00:00Z"),
        ("sess-4", "2026-03-04T09:00:00Z"),
        ("sess-1", "2026-03-01T09:00:00Z"),
        ("sess-3", "2026-03-03T09:00:00Z"),
    ] {
        logs.claude_talk(session, time, "Feed the heron", "Fed");
    }
    let dir = logs.claude_dir();
    let all = search_conversations(&dir, CLAUDE, &Search::new("heron", 20)).unwrap();
    assert_eq!(ids(&all), ["sess-4", "sess-3", "sess-2", "sess-1"]);
    let two = search_conversations(&dir, CLAUDE, &Search::new("heron", 2)).unwrap();
    assert_eq!(ids(&two), ["sess-4", "sess-3"]);
    assert!(two.complete);
    assert!(search_conversations(&dir, CLAUDE, &Search::new("heron", 0)).unwrap().hits.is_empty());

    // A file written to later whose records are older is read first and
    // still does not push a newer conversation out.
    let touched = logs.claude_talk("sess-0", "2026-02-01T09:00:00Z", "Feed the heron", "Fed");
    set_modified(&touched, "2026-03-05T00:00:00Z");
    let one = search_conversations(&dir, CLAUDE, &Search::new("heron", 1)).unwrap();
    assert_eq!(ids(&one), ["sess-4"]);
    std::fs::remove_file(touched).unwrap();

    // Listing is newest first as well.
    let listed: Vec<String> = conversations(&dir, CLAUDE).unwrap().map(|talk| talk.session_id).collect();
    assert_eq!(listed, ["sess-4", "sess-3", "sess-2", "sess-1"]);
}

#[test]
fn once_the_limit_is_full_files_last_written_before_the_oldest_hit_are_not_opened() {
    let logs = Logs::new("limit-stop");
    logs.claude_talk("sess-new", "2026-03-04T09:00:00Z", "Feed the heron", "Fed");
    // Its records say March 9, but the file was last written on March 1:
    // with the limit full it is never opened.
    let stale = logs.claude_talk("sess-stale", "2026-03-09T09:00:00Z", "Feed the heron again", "Fed");
    set_modified(&stale, "2026-03-01T00:00:00Z");

    let dir = logs.claude_dir();
    let one = search_conversations(&dir, CLAUDE, &Search::new("heron", 1)).unwrap();
    assert_eq!(ids(&one), ["sess-new"]);
    // With room left it is read, and sorted by what its records say.
    let two = search_conversations(&dir, CLAUDE, &Search::new("heron", 2)).unwrap();
    assert_eq!(ids(&two), ["sess-stale", "sess-new"]);
}

#[test]
fn since_keeps_only_conversations_that_went_on_after_it() {
    let logs = Logs::new("since");
    logs.claude_talk("sess-old", "2026-03-01T09:00:00Z", "Feed the heron", "Fed");
    logs.claude_talk("sess-new", "2026-03-05T09:00:00Z", "Feed the heron", "Fed");
    // Started before, went on after: it counts.
    logs.claude(
        "-work-alpha",
        "sess-long",
        &[
            claude_user("2026-02-20T09:00:00Z", "sess-long", "/work/alpha", "Feed the heron"),
            claude_reply("2026-03-04T09:00:00Z", "sess-long", "/work/alpha", "Fed at last"),
        ],
        "2026-03-04T09:00:00Z",
    );
    // Written to after `since` (a copy, a touch) while its records are older: read, then left out.
    let touched = logs.claude_talk("sess-touched", "2026-03-02T09:00:00Z", "Feed the heron", "Fed");
    set_modified(&touched, "2026-03-06T00:00:00Z");

    let dir = logs.claude_dir();
    let since = |time: &str| {
        let search = Search::new("heron", 20).since(at(time));
        search_conversations(&dir, CLAUDE, &search).unwrap()
    };
    assert_eq!(ids(&since("2026-03-03T00:00:00Z")), ["sess-new", "sess-long"]);
    assert_eq!(ids(&since("2026-03-05T09:00:00Z")), ["sess-new"], "at the very time still counts");
    assert!(since("2026-03-05T09:00:01Z").hits.is_empty());
    assert_eq!(ids(&since("2026-01-01T00:00:00Z")).len(), 4);
}

#[test]
fn a_file_not_written_since_then_is_not_opened() {
    let logs = Logs::new("since-skip");
    let stale = logs.claude_talk("sess-stale", "2026-03-09T09:00:00Z", "Feed the heron", "Fed");
    set_modified(&stale, "2026-03-01T00:00:00Z");
    let search = Search::new("heron", 20).since(at("2026-03-03T00:00:00Z"));
    let found = search_conversations(&logs.claude_dir(), CLAUDE, &search).unwrap();
    assert!(found.hits.is_empty() && found.complete);
}

#[test]
fn a_search_that_is_told_to_stop_returns_what_it_has_and_says_so() {
    let logs = Logs::new("stop");
    for day in 1..=6 {
        logs.claude_talk(
            &format!("sess-{day}"),
            &format!("2026-03-0{day}T09:00:00Z"),
            "Feed the heron",
            "Fed",
        );
    }
    let dir = logs.claude_dir();

    // Asked before every file: stop when the third file is about to be opened.
    let asked = Cell::new(0);
    let stop = || {
        asked.set(asked.get() + 1);
        asked.get() > 2
    };
    let search = Search::new("heron", 20).stop(&stop);
    let found = search_conversations(&dir, CLAUDE, &search).unwrap();
    assert!(!found.complete);
    assert_eq!(ids(&found), ["sess-6", "sess-5"]);

    // Stopped from the start: nothing, and not complete.
    let at_once = || true;
    let found = search_conversations(&dir, CLAUDE, &Search::new("heron", 20).stop(&at_once)).unwrap();
    assert!(found.hits.is_empty() && !found.complete);

    // Never stopped: everything, complete.
    let never = || false;
    let found = search_conversations(&dir, CLAUDE, &Search::new("heron", 20).stop(&never)).unwrap();
    assert!(found.complete);
    assert_eq!(found.hits.len(), 6);
}

#[test]
fn a_stop_in_the_middle_of_a_long_file_leaves_that_file_out() {
    let logs = Logs::new("stop-inside");
    let mut lines = vec![claude_user("2026-03-01T09:00:00Z", "sess-long", "/work/alpha", "Feed the heron")];
    for _ in 0..5_000 {
        lines.push(claude_reply("2026-03-01T09:00:01Z", "sess-long", "/work/alpha", "Fed"));
    }
    logs.claude("-work-alpha", "sess-long", &lines, "2026-03-01T09:00:02Z");

    // Not stopped when the file is opened, stopped when asked again inside it.
    let asked = Cell::new(0);
    let stop = || {
        asked.set(asked.get() + 1);
        asked.get() > 1
    };
    let found =
        search_conversations(&logs.claude_dir(), CLAUDE, &Search::new("heron", 20).stop(&stop)).unwrap();
    assert!(found.hits.is_empty() && !found.complete);
    assert!(asked.get() >= 2);
}

#[test]
fn a_missing_folder_holds_no_conversations_and_an_unreadable_one_is_an_error() {
    let logs = Logs::new("folders");
    let missing = logs.scratch.path().join("never-made");
    for format in [CLAUDE, CODEX] {
        let found = search_conversations(&missing, format, &Search::new("heron", 20)).unwrap();
        assert!(found.hits.is_empty() && found.complete);
        assert_eq!(conversations(&missing, format).unwrap().count(), 0);
    }

    // Something that is not a folder stands where the logs should be.
    let file = logs.scratch.write("not-a-folder", "heron");
    for format in [CLAUDE, CODEX] {
        let error = search_conversations(&file, format, &Search::new("heron", 20)).unwrap_err();
        assert!(matches!(error, HistoryError::Unreadable(_)), "{error:?}");
        let said = error.to_string();
        assert!(!said.contains("not-a-folder") && !said.contains('/'), "no path in `{said}`");
        assert!(conversations(&file, format).is_err());
    }
}

#[test]
fn only_log_files_where_the_format_puts_them_are_read() {
    let logs = Logs::new("places");
    let talk = [
        claude_user("2026-03-01T09:00:00Z", "sess-x", "/work/alpha", "Feed the heron"),
        claude_reply("2026-03-01T09:00:01Z", "sess-x", "/work/alpha", "Fed"),
    ];
    let dir = logs.claude_dir();
    // Claude: `<project>/<session>.jsonl` only.
    write_log(&dir.join("loose.jsonl"), &talk, "2026-03-01T09:00:02Z");
    write_log(
        &dir.join("-work-alpha").join("sess-x").join("subagents").join("agent-1.jsonl"),
        &talk,
        "2026-03-01T09:00:02Z",
    );
    write_log(&dir.join("-work-alpha").join("notes.txt"), &talk, "2026-03-01T09:00:02Z");
    write_log(&dir.join("-work-alpha").join("memory").join("MEMORY.md"), &talk, "2026-03-01T09:00:02Z");
    assert!(search(&logs, CLAUDE, "heron").hits.is_empty());
    write_log(&dir.join("-work-alpha").join("sess-x.jsonl"), &talk, "2026-03-01T09:00:02Z");
    assert_eq!(ids(&search(&logs, CLAUDE, "heron")), ["sess-x"]);

    // Codex: `.jsonl` files in the folder and its day folders, nothing else.
    let codex = logs.codex_dir();
    let rollout = [
        codex_meta("2026-03-01T09:00:00Z", "c0de-1", "/work/beta"),
        codex_message("2026-03-01T09:00:02Z", "user", "Feed the heron"),
    ];
    write_log(&codex.join("2026/03/01/notes.txt"), &rollout, "2026-03-01T09:00:03Z");
    write_log(&codex.join("2026/03/01/too/deep/down/rollout-x.jsonl"), &rollout, "2026-03-01T09:00:03Z");
    assert!(search(&logs, CODEX, "heron").hits.is_empty());
    write_log(&codex.join("2026/03/01/rollout-x.jsonl"), &rollout, "2026-03-01T09:00:03Z");
    assert_eq!(ids(&search(&logs, CODEX, "heron")), ["c0de-1"]);
}

#[test]
fn a_compressed_codex_log_is_read_like_a_plain_one() {
    let logs = Logs::new("zst");
    let first = [
        codex_meta("2026-03-01T09:00:00Z", "c0de-z", "/work/beta"),
        codex_message("2026-03-01T09:00:02Z", "user", "Add a retry to the uploader"),
    ];
    let second = [codex_message("2026-03-01T09:00:09Z", "assistant", "The uploader now retries three times")];
    // Two compressed frames one after the other, as an appended file is.
    let mut bytes = compressed(&first);
    bytes.extend_from_slice(&compressed(&second));
    let dir = logs.codex_dir();
    write_bytes(&dir.join("2026/03/01/rollout-z.jsonl.zst"), &bytes, "2026-03-01T09:00:10Z");

    let found = search(&logs, CODEX, "retries");
    assert_eq!(ids(&found), ["c0de-z"]);
    assert_eq!(found.hits[0].conversation.first_prompt, "Add a retry to the uploader");
    assert_eq!(found.hits[0].conversation.updated_at, at("2026-03-01T09:00:09Z"));

    // A compressed file that is cut off or is no zstd at all is passed over.
    write_bytes(
        &dir.join("2026/03/02/rollout-cut.jsonl.zst"),
        &bytes[..bytes.len() / 3],
        "2026-03-02T09:00:00Z",
    );
    write_bytes(
        &dir.join("2026/03/02/rollout-fake.jsonl.zst"),
        b"retries, but not zstd",
        "2026-03-02T09:00:00Z",
    );
    assert_eq!(ids(&search(&logs, CODEX, "retries")), ["c0de-z"]);
}

#[test]
fn the_first_prompt_and_the_snippet_are_cut_to_a_modest_length_on_one_line() {
    let logs = Logs::new("cut");
    let before = "b".repeat(300);
    let after = "a".repeat(300);
    let prompt = format!("Start\n\n  here {before} the  needle\tis here {after}");
    logs.claude_talk("sess-a", "2026-03-01T09:00:00Z", &prompt, "Fine");

    let found = search(&logs, CLAUDE, "needle");
    let hit = &found.hits[0];
    let first = &hit.conversation.first_prompt;
    assert_eq!(first.chars().count(), MAX_FIRST_PROMPT_CHARS + 1);
    assert!(first.starts_with("Start here bbb") && first.ends_with('…'), "{first}");

    let snippet = &hit.snippet;
    assert!(snippet.starts_with('…') && snippet.ends_with('…'), "{snippet}");
    assert_eq!(snippet.chars().count(), MAX_SNIPPET_CHARS + 2);
    assert!(snippet.contains(" the needle is here "), "{snippet}");

    // A short text is given whole, without marks.
    logs.claude_talk("sess-b", "2026-03-02T09:00:00Z", "Short\nprompt", "A short answer with a pin");
    let short = search(&logs, CLAUDE, "pin");
    assert_eq!(short.hits[0].snippet, "A short answer with a pin");
    assert_eq!(short.hits[0].conversation.first_prompt, "Short prompt");
}

#[test]
fn a_text_is_cleaned_before_it_is_cut_and_a_match_that_cleaning_removes_is_no_hit() {
    let logs = Logs::new("clean");
    let padding = "p".repeat(400);
    logs.claude_talk(
        "sess-a",
        "2026-03-01T09:00:00Z",
        &format!("Use hunter2 to log in {padding}"),
        &format!("{padding} the word is hunter2, as said"),
    );
    logs.claude_talk("sess-b", "2026-03-02T09:00:00Z", "Nothing to hide here", "Indeed, as said");

    fn clean(text: &str) -> Cow<'_, str> {
        Cow::Owned(text.replace("hunter2", "[gone]"))
    }
    let dir = logs.claude_dir();
    let cleaned =
        |query: &str| search_conversations(&dir, CLAUDE, &Search::new(query, 20).clean(&clean)).unwrap();

    // What only the removed text matched is not found at all.
    assert!(cleaned("hunter2").hits.is_empty());
    assert_eq!(ids(&search(&logs, CLAUDE, "hunter2")), ["sess-a"], "without cleaning it is found");

    // What is found shows the cleaned text, in the snippet and in the first prompt.
    let found = cleaned("as said");
    assert_eq!(ids(&found), ["sess-b", "sess-a"]);
    let hit = &found.hits[1];
    assert!(hit.snippet.contains("the word is [gone], as said"), "{}", hit.snippet);
    assert!(hit.conversation.first_prompt.starts_with("Use [gone] to log in"));
    assert!(!format!("{found:?}").contains("hunter2"));
}

#[test]
fn nothing_in_a_result_names_the_folder_the_logs_are_in() {
    let logs = Logs::new("no-paths");
    logs.claude_talk("sess-a", "2026-03-01T09:00:00Z", "Feed the heron", "Fed");
    logs.codex(
        "2026/03/01",
        "one",
        &[
            codex_meta("2026-03-01T09:00:00Z", "c0de-1", "/work/beta"),
            codex_message("2026-03-01T09:00:02Z", "user", "Feed the heron"),
        ],
        "2026-03-01T09:00:03Z",
    );
    let root = logs.scratch.path().to_string_lossy().into_owned();
    for format in [CLAUDE, CODEX] {
        let found = search(&logs, format, "heron");
        assert_eq!(found.hits.len(), 1);
        let shown = format!("{found:?}");
        for part in [root.as_str(), "account-one", "account-two", "projects", "sessions", ".jsonl", "rollout"]
        {
            assert!(!shown.contains(part), "{part} in {shown}");
        }
    }
    // The folder is the one the conversation ran in, as the log says.
    assert_eq!(search(&logs, CLAUDE, "heron").hits[0].conversation.folder, "/work/alpha");
    assert_eq!(search(&logs, CODEX, "heron").hits[0].conversation.folder, "/work/beta");
}

#[test]
fn a_conversation_that_is_in_two_files_is_listed_once_with_its_newest_state() {
    let logs = Logs::new("twice");
    let start = [
        codex_meta("2026-03-01T09:00:00Z", "c0de-1", "/work/beta"),
        codex_message("2026-03-01T09:00:02Z", "user", "Feed the heron"),
    ];
    let mut longer = start.to_vec();
    longer.push(codex_message("2026-03-02T09:00:00Z", "assistant", "The heron is fed"));
    // The plain file went on after an older copy of it was compressed.
    let dir = logs.codex_dir();
    write_bytes(&dir.join("2026/03/01/rollout-x.jsonl.zst"), &compressed(&start), "2026-03-01T09:00:03Z");
    write_log(&dir.join("2026/03/01/rollout-x.jsonl"), &longer, "2026-03-02T09:00:01Z");
    logs.codex(
        "2026/03/01",
        "other",
        &[
            codex_meta("2026-03-01T12:00:00Z", "c0de-2", "/work/beta"),
            codex_message("2026-03-01T12:00:02Z", "user", "Feed the heron too"),
        ],
        "2026-03-01T12:00:03Z",
    );

    let found = search(&logs, CODEX, "heron");
    assert_eq!(ids(&found), ["c0de-1", "c0de-2"]);
    assert_eq!(found.hits[0].conversation.updated_at, at("2026-03-02T09:00:00Z"));

    // The same when the older copy is the one read first.
    set_modified(&dir.join("2026/03/01/rollout-x.jsonl.zst"), "2026-03-03T00:00:00Z");
    let found = search(&logs, CODEX, "heron");
    assert_eq!(ids(&found), ["c0de-1", "c0de-2"]);
    assert_eq!(found.hits[0].conversation.updated_at, at("2026-03-02T09:00:00Z"));
}

#[test]
fn the_files_of_all_sources_stand_in_one_line_so_a_stop_does_not_spare_the_newest_file_of_a_later_source() {
    let logs = Logs::new("across-line");
    // Several old files of the first source, none of which holds the query ...
    for day in 1..=5 {
        logs.claude_talk(
            &format!("sess-{day}"),
            &format!("2026-03-0{day}T09:00:00Z"),
            "Water the plants",
            "Watered",
        );
    }
    // ... and the file written last, of the second source, which does.
    logs.codex(
        "2026/03/10",
        "new",
        &[
            codex_meta("2026-03-10T09:00:00Z", "c0de-1", "/work/beta"),
            codex_message("2026-03-10T09:00:02Z", "user", "Feed the heron"),
        ],
        "2026-03-10T09:00:03Z",
    );

    // Told to stop at the second asking, counted and never timed: the
    // newest file is the first one asked about and read, wherever its
    // source stands in the list.
    let asked = Cell::new(0);
    let stop = || {
        asked.set(asked.get() + 1);
        asked.get() > 1
    };
    let (claude, codex) = (logs.claude_dir(), logs.codex_dir());
    let sources = [
        LogSource { label: "claude", dir: &claude, format: CLAUDE },
        LogSource { label: "codex", dir: &codex, format: CODEX },
    ];
    let found = search_across(&sources, &Search::new("heron", 20).stop(&stop)).unwrap();
    assert!(!found.complete);
    assert_eq!(found.hits.len(), 1);
    assert_eq!(found.hits[0].hit.conversation.session_id, "c0de-1");
    assert_eq!((found.hits[0].source, found.hits[0].label.as_str()), (1, "codex"));
}

#[test]
fn two_conversations_of_different_sources_with_the_same_id_are_two_conversations() {
    let logs = Logs::new("across-key");
    logs.claude_talk("shared-id", "2026-03-01T09:00:00Z", "Feed the heron", "Fed");
    logs.codex(
        "2026/03/02",
        "other",
        &[
            codex_meta("2026-03-02T09:00:00Z", "shared-id", "/work/beta"),
            codex_message("2026-03-02T09:00:02Z", "user", "Feed the heron too"),
        ],
        "2026-03-02T09:00:03Z",
    );
    let (claude, codex) = (logs.claude_dir(), logs.codex_dir());
    let sources = [
        LogSource { label: "claude", dir: &claude, format: CLAUDE },
        LogSource { label: "codex", dir: &codex, format: CODEX },
    ];
    let found = search_across(&sources, &Search::new("heron", 20)).unwrap();
    assert!(found.complete && found.unreadable.is_empty());
    let places: Vec<(usize, &str)> =
        found.hits.iter().map(|kept| (kept.source, kept.hit.conversation.session_id.as_str())).collect();
    assert_eq!(places, [(1, "shared-id"), (0, "shared-id")]);
}

#[test]
fn no_source_at_all_finds_nothing_and_is_no_error() {
    let found = search_across(&[], &Search::new("heron", 20)).unwrap();
    assert!(found.hits.is_empty() && found.complete && found.unreadable.is_empty());
}
