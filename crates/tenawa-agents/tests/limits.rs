//! Reading account limits directly, over synthetic logs.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;
mod logs_support;

use common::Scratch;
use logs_support::{at, codex_event, codex_limits, codex_message, codex_meta, write_log};
use serde_json::{Value, json};
use std::cell::Cell;
use std::path::Path;
use tenawa_agents::{AgentDefinition, AgentSet, LimitsReading, read_limits};

/// 2026-03-05T08:40:00Z and 2026-03-01T14:00:00Z, in seconds since 1970.
const RESETS_WEEK: i64 = 1_772_700_000;
const RESETS_FIVE_HOURS: i64 = 1_772_373_600;
const NOW: &str = "2026-03-01T10:00:00Z";

fn never() -> bool {
    false
}

/// The built-in `codex` definition; its logs are `<home>/.codex/sessions`.
fn codex() -> AgentDefinition {
    AgentSet::builtin().get("codex").unwrap().clone()
}

fn limits(week_used: f64) -> Value {
    json!({
        "limit_id": "codex", "plan_type": "plus", "credits": {"balance": "12.50", "has_credits": true},
        "primary": {"used_percent": week_used, "window_minutes": 10080, "resets_at": RESETS_WEEK},
        "secondary": null
    })
}

/// A Codex log under `home` with these extra records after its first two.
fn rollout(home: &Path, name: &str, modified: &str, records: &[String]) {
    let mut lines = vec![
        codex_meta("2026-03-01T09:00:00Z", name, "/work/beta"),
        codex_message("2026-03-01T09:00:02Z", "user", "Add a retry to the uploader"),
    ];
    lines.extend_from_slice(records);
    let path = home.join(".codex/sessions/2026/03/01").join(format!("rollout-{name}.jsonl"));
    write_log(&path, &lines, modified);
}

fn read(home: &Path, now: &str) -> Option<LimitsReading> {
    read_limits(&codex(), home, at(now), &never)
}

#[test]
fn codex_limits_are_the_last_ones_codex_wrote_to_its_newest_log() {
    let home = Scratch::new("limits-codex");
    rollout(
        home.path(),
        "older",
        "2026-03-01T08:00:00Z",
        &[codex_limits("2026-03-01T07:59:00Z", limits(10.0))],
    );
    rollout(
        home.path(),
        "newer",
        "2026-03-01T09:30:00Z",
        &[
            codex_limits("2026-03-01T09:10:00Z", limits(40.0)),
            codex_limits(
                "2026-03-01T09:20:00.250Z",
                json!({
                    "plan_type": "plus",
                    "primary": {"used_percent": 42.5, "window_minutes": 10080, "resets_at": RESETS_WEEK},
                    "secondary": {"used_percent": 7, "window_minutes": 300, "resets_at": RESETS_FIVE_HOURS}
                }),
            ),
            codex_event("2026-03-01T09:21:00Z", json!({"type": "task_complete"})),
        ],
    );

    let reading = read(home.path(), NOW).unwrap();
    assert_eq!(reading.account, None);
    assert_eq!(
        reading.limits,
        json!({
            "recorded_at": "2026-03-01T09:20:00.250Z",
            "plan_type": "plus",
            "primary": {"used_percent": 42.5, "window_minutes": 10080, "resets_at": "2026-03-05T08:40:00Z"},
            "secondary": {"used_percent": 7.0, "window_minutes": 300, "resets_at": "2026-03-01T14:00:00Z"}
        })
    );
    // Nothing of where it was read from, and nothing but the limits.
    let shown = reading.limits.to_string();
    for absent in [home.path().to_string_lossy().as_ref(), "sessions", "rollout", "balance", "12.50"] {
        assert!(!shown.contains(absent), "{absent} in {shown}");
    }
}

#[test]
fn a_window_that_has_started_over_since_is_left_out_and_without_any_window_nothing_is_known() {
    let home = Scratch::new("limits-stale");
    rollout(
        home.path(),
        "one",
        "2026-03-01T09:30:00Z",
        &[codex_limits(
            "2026-03-01T09:20:00Z",
            json!({
                "plan_type": "plus",
                "primary": {"used_percent": 42.5, "window_minutes": 10080, "resets_at": RESETS_WEEK},
                "secondary": {"used_percent": 99, "window_minutes": 300, "resets_at": RESETS_FIVE_HOURS}
            }),
        )],
    );
    // Before 14:00 both windows hold.
    let both = read(home.path(), "2026-03-01T13:59:59Z").unwrap().limits;
    assert!(both.get("primary").is_some() && both.get("secondary").is_some());
    // At 14:00 the five-hour window starts over: what was written about it says nothing now.
    let week_only = read(home.path(), "2026-03-01T14:00:00Z").unwrap().limits;
    assert!(week_only.get("secondary").is_none(), "{week_only}");
    assert_eq!(week_only["primary"]["used_percent"], 42.5);
    // After the week window started over as well, nothing is known.
    assert_eq!(read(home.path(), "2026-03-05T08:40:00Z"), None);
}

#[test]
fn records_without_usable_limits_are_passed_over() {
    let home = Scratch::new("limits-broken");
    let broken = [
        json!(null),
        json!("soon"),
        json!({"primary": null, "secondary": null}),
        json!({"primary": {"used_percent": "many", "resets_at": RESETS_WEEK}}),
        json!({"primary": {"used_percent": 140, "resets_at": RESETS_WEEK}}),
        json!({"primary": {"used_percent": -1, "resets_at": RESETS_WEEK}}),
        json!({"primary": {"used_percent": 50}}),
        json!({"primary": {"used_percent": 50, "resets_at": "tomorrow"}}),
        json!({"primary": {"used_percent": 50, "resets_at": -5}}),
        json!({"primary": {"used_percent": 50, "resets_at": 9e30}}),
    ];
    let mut records = vec![codex_limits("2026-03-01T09:05:00Z", limits(33.0))];
    for (minute, limits) in broken.iter().enumerate() {
        records.push(codex_limits(&format!("2026-03-01T09:{:02}:00Z", 10 + minute), limits.clone()));
    }
    // Limits without a time of writing are not used either.
    records.push(
        json!({"type": "event_msg", "payload": {"type": "token_count", "rate_limits": limits(77.0)}})
            .to_string(),
    );
    // Nor are limits in a record of another kind.
    records.push(codex_event("2026-03-01T09:40:00Z", json!({"type": "other", "rate_limits": limits(88.0)})));
    rollout(home.path(), "one", "2026-03-01T09:45:00Z", &records);

    let reading = read(home.path(), NOW).unwrap();
    assert_eq!(reading.limits["primary"]["used_percent"], 33.0);
    assert_eq!(reading.limits["recorded_at"], "2026-03-01T09:05:00Z");

    // A window length that is no whole number of minutes is left out, the window is kept.
    let odd = Scratch::new("limits-odd");
    rollout(
        odd.path(),
        "one",
        "2026-03-01T09:45:00Z",
        &[codex_limits(
            "2026-03-01T09:05:00Z",
            json!({
                "primary": {"used_percent": 5, "window_minutes": 1.5, "resets_at": RESETS_WEEK}
            }),
        )],
    );
    assert_eq!(
        read(odd.path(), NOW).unwrap().limits,
        json!({"recorded_at": "2026-03-01T09:05:00Z",
            "primary": {"used_percent": 5.0, "resets_at": "2026-03-05T08:40:00Z"}})
    );
}

#[test]
fn only_the_newest_few_logs_are_looked_through() {
    let home = Scratch::new("limits-few");
    rollout(
        home.path(),
        "with-limits",
        "2026-03-01T08:00:00Z",
        &[codex_limits("2026-03-01T07:59:00Z", limits(10.0))],
    );
    // Nine newer logs without limits: the tenth newest still counts.
    for number in 0..9 {
        rollout(home.path(), &format!("plain-{number}"), &format!("2026-03-01T09:0{number}:00Z"), &[]);
    }
    assert_eq!(read(home.path(), NOW).unwrap().limits["primary"]["used_percent"], 10.0);
    // One more, and the log with the limits is out of reach.
    rollout(home.path(), "plain-9", "2026-03-01T09:09:00Z", &[]);
    assert_eq!(read(home.path(), NOW), None);
}

#[test]
fn nothing_is_read_without_a_method_that_can_be_done_from_files() {
    let home = Scratch::new("limits-none");
    rollout(
        home.path(),
        "one",
        "2026-03-01T09:30:00Z",
        &[codex_limits("2026-03-01T09:20:00Z", limits(40.0))],
    );
    assert!(read(home.path(), NOW).is_some(), "the logs do hold limits");
    // With forward slashes: a backslash begins an escape in a TOML string, and Windows takes both.
    let logs = home.path().join(".codex/sessions").display().to_string().replace('\\', "/");
    let definition = |extra: &str| {
        let text = format!("name = \"robo\"\nprograms = [\"robo\"]\ncommand = [\"robo\"]\n{extra}");
        AgentDefinition::from_toml(&text).unwrap()
    };
    let history = |format: &str| format!("[history]\npath = \"{logs}\"\nformat = \"{format}\"\n");
    let read = |definition: &AgentDefinition| read_limits(definition, home.path(), at(NOW), &never);

    // A user-defined agent that names the Codex method and Codex logs is read the same way.
    let like_codex = definition(&format!("limits = \"codex\"\n{}", history("codex")));
    assert_eq!(read(&like_codex).unwrap().limits["primary"]["used_percent"], 40.0);

    // No method named: nothing.
    assert_eq!(read(&definition(&history("codex"))), None);
    // The Codex method without Codex logs: nothing.
    assert_eq!(read(&definition("limits = \"codex\"\n")), None);
    assert_eq!(read(&definition(&format!("limits = \"codex\"\n{}", history("claude")))), None);
    // Claude Code leaves no limits in its files: nothing, whatever the logs hold.
    assert_eq!(read(&definition(&format!("limits = \"claude\"\n{}", history("codex")))), None);
    assert_eq!(read(AgentSet::builtin().get("claude").unwrap()), None);
    // No logs at all (the agent was never used here): nothing.
    assert_eq!(read_limits(&codex(), &home.path().join("nobody"), at(NOW), &never), None);
}

#[test]
fn reading_ends_with_nothing_when_told_to_stop() {
    let home = Scratch::new("limits-stop");
    let mut records = Vec::new();
    for _ in 0..2_000 {
        records.push(codex_message("2026-03-01T09:10:00Z", "assistant", "Still working"));
    }
    records.push(codex_limits("2026-03-01T09:20:00Z", limits(40.0)));
    rollout(home.path(), "one", "2026-03-01T09:30:00Z", &records);
    assert!(read(home.path(), NOW).is_some());

    // Stopped before the first file is opened, however short that file is.
    let short = Scratch::new("limits-stop-short");
    rollout(
        short.path(),
        "one",
        "2026-03-01T09:30:00Z",
        &[codex_limits("2026-03-01T09:20:00Z", limits(40.0))],
    );
    assert!(read(short.path(), NOW).is_some());
    let at_once = || true;
    assert_eq!(read_limits(&codex(), short.path(), at(NOW), &at_once), None);
    // Not stopped when the file is opened, stopped when asked again inside it.
    let asked = Cell::new(0);
    let inside = || {
        asked.set(asked.get() + 1);
        asked.get() > 1
    };
    assert_eq!(read_limits(&codex(), home.path(), at(NOW), &inside), None);
    assert!(asked.get() >= 2);
}
