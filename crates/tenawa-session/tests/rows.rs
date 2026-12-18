//! The session row: its fields, its JSON shape, and where each value comes from.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use common::{HOST, build, host, inside_row, labels, named, no_agents, reporting, row_in, shell, status};
use tenawa_core::engine::{LABEL_KEPT, LABEL_ORIGIN, LABEL_SEEN, ORIGIN_CAPTURED, ORIGIN_OPENED};
use tenawa_session::{
    AgentLookup, Audience, ExitedSession, ForegroundInput, HostContext, Lifecycle, Origin, SessionEntry,
    SessionRow, SessionState, StatusInput, TerminalInput, WaitKind, build_sessions, count_states,
    local_address, qualified_id, session_entry,
};

const RULE_KEYS: [&str; 18] = [
    "id",
    "host",
    "name",
    "title",
    "folder",
    "program",
    "agent",
    "state",
    "wait_kind",
    "msg",
    "turn",
    "unseen",
    "muted",
    "kept",
    "hidden",
    "origin",
    "parent",
    "since",
];

/// The top-level keys of a serialized row, in the order they are written.
fn keys_in_order(row: &SessionRow) -> Vec<String> {
    let text = serde_json::to_string(row).unwrap();
    let mut found: Vec<(usize, String)> = serde_json::to_value(row)
        .unwrap()
        .as_object()
        .unwrap()
        .keys()
        .map(|key| (text.find(&format!("\"{key}\":")).unwrap(), key.clone()))
        .collect();
    found.sort();
    found.into_iter().map(|(_, key)| key).collect()
}

#[test]
fn an_inside_row_has_exactly_the_keys_of_the_rule_in_its_order() {
    // A bare shell: every nullable value is null and must still be written.
    let row = inside_row(&host(), shell("t1"));
    assert_eq!(keys_in_order(&row), RULE_KEYS);
}

#[test]
fn an_outside_row_has_the_same_keys_without_hidden() {
    let sessions = build(&host(), &[shell("t1")], Audience::Outside);
    let expected: Vec<&str> = RULE_KEYS.into_iter().filter(|key| *key != "hidden").collect();
    assert_eq!(keys_in_order(&sessions.rows[0]), expected);
}

#[test]
fn a_bare_shell_row_is_null_where_the_rule_allows_null() {
    let json = serde_json::to_value(inside_row(&host(), shell("t1"))).unwrap();
    for key in ["name", "agent", "wait_kind", "parent", "since"] {
        assert!(json[key].is_null(), "{key}");
    }
    assert_eq!(json["state"], "none");
    assert_eq!(json["origin"], "engine");
    assert_eq!(json["hidden"], false);
}

#[test]
fn a_row_reads_back_from_its_json() {
    let mut terminal = named(reporting("t1", "blocked"), "api");
    terminal.status = Some(StatusInput { kind: Some("question".to_string()), ..status("blocked") });
    for audience in [Audience::Inside, Audience::Outside] {
        let row = build(&host(), std::slice::from_ref(&terminal), audience).rows.remove(0);
        let json = serde_json::to_value(&row).unwrap();
        assert_eq!(serde_json::from_value::<SessionRow>(json).unwrap(), row);
    }
}

#[test]
fn id_is_the_bare_address_and_host_is_this_computer() {
    let row = inside_row(&host(), shell("t7"));
    assert_eq!(row.id, "t7");
    assert_eq!(row.host, HOST);
    assert_eq!(row.qualified_id(), "mb/t7");
}

#[test]
fn the_host_address_form_and_back() {
    assert_eq!(qualified_id("studio", "t5"), "studio/t5");
    assert_eq!(local_address("studio", "studio/t5"), "t5");
    assert_eq!(local_address("studio", "t5"), "t5");
    assert_eq!(local_address("studio", "mb/t5"), "mb/t5");
    assert_eq!(local_address("studio", "studiot5"), "studiot5");
}

#[test]
fn name_title_program_message_turn_and_parent_are_carried_from_the_engine() {
    let terminal = TerminalInput {
        address: "t9".to_string(),
        name: Some("api".to_string()),
        title: "✳ fixing tests".to_string(),
        parent: Some("t3".to_string()),
        status: Some(StatusInput { msg: "running cargo test".to_string(), ..status("working") }),
        turn: 12,
        foreground: Some(ForegroundInput { name: "node".to_string(), ..ForegroundInput::default() }),
        ..TerminalInput::default()
    };
    let row = inside_row(&host(), terminal);
    assert_eq!(row.name.as_deref(), Some("api"));
    assert_eq!(row.title, "✳ fixing tests");
    assert_eq!(row.program, "node");
    assert_eq!(row.msg, "running cargo test");
    assert_eq!(row.turn, 12);
    assert_eq!(row.parent.as_deref(), Some("t3"));
}

#[test]
fn folder_is_the_programs_folder_now() {
    let row = inside_row(&host(), shell("t1"));
    assert_eq!(row.folder, "/now");
}

#[test]
fn folder_is_the_launch_folder_when_no_program_is_reported() {
    let terminal = TerminalInput { foreground: None, ..shell("t1") };
    let row = inside_row(&host(), terminal);
    assert_eq!(row.folder, "/launch");
    assert_eq!(row.program, "");
}

#[test]
fn folder_is_the_launch_folder_when_the_programs_folder_is_not_known() {
    let mut terminal = shell("t1");
    terminal.foreground = Some(ForegroundInput { name: "zsh".to_string(), ..ForegroundInput::default() });
    assert_eq!(inside_row(&host(), terminal).folder, "/launch");
}

#[test]
fn agent_is_the_definition_matching_the_program_and_its_arguments() {
    let mut terminal = shell("t1");
    terminal.foreground = Some(ForegroundInput {
        name: "node".to_string(),
        argv: vec!["node".to_string(), "/opt/bin/claude".to_string()],
        cwd: "/now".to_string(),
    });
    let lookup = |program: &str, argv: &[String]| {
        (program == "node" && argv.iter().any(|arg| arg.ends_with("/claude"))).then(|| "claude".to_string())
    };
    let sessions = build_sessions(&host(), &[terminal, shell("t2")], &lookup, Audience::Inside);
    assert_eq!(sessions.rows[0].agent.as_deref(), Some("claude"));
    assert_eq!(sessions.rows[1].agent, None);
}

#[test]
fn a_silent_agent_program_is_unknown_and_a_silent_other_program_is_none() {
    let lookup = |program: &str, _argv: &[String]| (program == "codex").then(|| "codex".to_string());
    let mut agent = shell("t1");
    agent.foreground = Some(ForegroundInput { name: "codex".to_string(), ..ForegroundInput::default() });
    let sessions = build_sessions(&host(), &[agent, shell("t2")], &lookup, Audience::Inside);
    assert_eq!(sessions.rows[0].state, SessionState::Unknown);
    assert_eq!(sessions.rows[1].state, SessionState::None);
}

#[test]
fn a_terminal_without_a_program_has_no_agent() {
    let everything = |_program: &str, _argv: &[String]| Some("claude".to_string());
    let terminal = TerminalInput { foreground: None, ..shell("t1") };
    let sessions = build_sessions(&host(), &[terminal], &everything, Audience::Inside);
    assert_eq!(sessions.rows[0].agent, None);
    assert_eq!(sessions.rows[0].state, SessionState::None);
}

/// What the agent-definition crate will hand over: its own type.
struct Definitions;

impl AgentLookup for Definitions {
    fn agent_for(&self, program: &str, _argv: &[String]) -> Option<String> {
        (program == "zsh").then(|| "shell-agent".to_string())
    }
}

#[test]
fn another_crates_type_can_be_the_agent_lookup() {
    let sessions = build_sessions(&host(), &[shell("t1")], &Definitions, Audience::Inside);
    assert_eq!(sessions.rows[0].agent.as_deref(), Some("shell-agent"));
}

#[test]
fn the_state_table_result_lands_in_the_row() {
    let mut terminal = reporting("t1", "blocked");
    terminal.status = Some(StatusInput { kind: Some("permission".to_string()), ..status("blocked") });
    let row = inside_row(&host(), terminal);
    assert_eq!(row.state, SessionState::Blocked);
    assert_eq!(row.wait_kind, Some(WaitKind::Permission));
    assert!(!row.unseen);
}

#[test]
fn done_is_unseen_until_the_seen_label_names_the_current_turn() {
    let mut terminal = TerminalInput { turn: 5, ..reporting("t1", "done") };
    terminal.labels = labels(&[(LABEL_SEEN, "4")]);
    let row = inside_row(&host(), terminal.clone());
    assert_eq!((row.state, row.unseen), (SessionState::Done, true));

    terminal.labels = labels(&[(LABEL_SEEN, "5")]);
    let row = inside_row(&host(), terminal);
    assert_eq!((row.state, row.unseen), (SessionState::Idle, false));
}

#[test]
fn origin_is_the_engine_label() {
    let with = |value: &str| TerminalInput { labels: labels(&[(LABEL_ORIGIN, value)]), ..shell("t1") };
    assert_eq!(inside_row(&host(), with(ORIGIN_CAPTURED)).origin, Origin::Captured);
    assert_eq!(inside_row(&host(), with(ORIGIN_OPENED)).origin, Origin::Opened);
}

#[test]
fn a_session_without_the_origin_label_is_an_engine_session() {
    let row = inside_row(&host(), shell("t1"));
    assert_eq!(row.origin, Origin::Engine);
}

#[test]
fn an_origin_label_tenawa_never_writes_is_an_engine_session() {
    let terminal = TerminalInput { labels: labels(&[(LABEL_ORIGIN, "borrowed")]), ..shell("t1") };
    assert_eq!(inside_row(&host(), terminal).origin, Origin::Engine);
}

#[test]
fn origin_words() {
    for (origin, word) in
        [(Origin::Captured, "captured"), (Origin::Opened, "opened"), (Origin::Engine, "engine")]
    {
        assert_eq!(serde_json::to_value(origin).unwrap(), word);
        assert_eq!(origin.as_str(), word);
    }
}

#[test]
fn kept_is_the_engine_label_set_to_true() {
    let with = |value: &str| TerminalInput { labels: labels(&[(LABEL_KEPT, value)]), ..shell("t1") };
    assert!(inside_row(&host(), with("true")).kept);
    assert!(!inside_row(&host(), with("false")).kept);
    assert!(!inside_row(&host(), with("")).kept);
    assert!(!inside_row(&host(), shell("t1")).kept);
}

#[test]
fn kept_is_written_for_any_origin() {
    // Rule 3.1: marking a session that is not captured is not an error; the
    // row just says kept:true.
    let terminal = TerminalInput {
        labels: labels(&[(LABEL_KEPT, "true"), (LABEL_ORIGIN, ORIGIN_OPENED)]),
        ..shell("t1")
    };
    let row = inside_row(&host(), terminal);
    assert!(row.kept);
    assert_eq!(row.origin, Origin::Opened);
}

#[test]
fn muted_is_tenawas_own_mark() {
    let ctx = HostContext { muted: ["t2".to_string()].into(), ..host() };
    let sessions = build(&ctx, &[shell("t1"), shell("t2")], Audience::Inside);
    assert!(!sessions.rows[0].muted);
    assert!(sessions.rows[1].muted);
    assert!(ctx.is_muted("t2"));
    assert!(!ctx.is_muted("t1"));
}

#[test]
fn since_is_carried_or_null() {
    let ctx =
        HostContext { since: [("t2".to_string(), "2026-11-17T09:00:00Z".to_string())].into(), ..host() };
    let sessions = build(&ctx, &[shell("t1"), shell("t2")], Audience::Inside);
    assert_eq!(sessions.rows[0].since, None);
    assert_eq!(sessions.rows[1].since.as_deref(), Some("2026-11-17T09:00:00Z"));
}

#[test]
fn marks_and_since_may_be_keyed_by_the_host_address_form() {
    let ctx = HostContext {
        hidden: ["mb/t1".to_string()].into(),
        muted: ["mb/t1".to_string()].into(),
        since: [("mb/t1".to_string(), "2026-11-17T09:00:00Z".to_string())].into(),
        ..host()
    };
    let row = inside_row(&ctx, shell("t1"));
    assert_eq!(row.hidden, Some(true));
    assert!(row.muted);
    assert_eq!(row.since.as_deref(), Some("2026-11-17T09:00:00Z"));
}

#[test]
fn marks_of_another_host_do_not_apply() {
    let ctx = HostContext {
        hidden: ["studio/t1".to_string()].into(),
        muted: ["studio/t1".to_string()].into(),
        ..host()
    };
    let row = inside_row(&ctx, shell("t1"));
    assert_eq!(row.hidden, Some(false));
    assert!(!row.muted);
}

#[test]
fn a_finished_terminal_is_not_listed() {
    let finished = TerminalInput { life: Lifecycle::Finished, foreground: None, ..named(shell("t2"), "old") };
    let sessions = build(&host(), &[shell("t1"), finished.clone(), shell("t3")], Audience::Inside);
    let ids: Vec<&str> = sessions.rows.iter().map(|row| row.id.as_str()).collect();
    assert_eq!(ids, ["t1", "t3"]);
    let exited =
        ExitedSession { id: "t2".to_string(), host: HOST.to_string(), name: Some("old".to_string()) };
    assert_eq!(sessions.exited.as_slice(), std::slice::from_ref(&exited));
    assert_eq!(session_entry(&host(), &finished, &no_agents, Audience::Inside), SessionEntry::Exited(exited));
}

#[test]
fn one_terminal_alone_gives_the_same_row_as_in_the_list() {
    let terminal = named(reporting("t4", "working"), "api");
    let listed = inside_row(&host(), terminal.clone());
    assert_eq!(
        session_entry(&host(), &terminal, &no_agents, Audience::Inside),
        SessionEntry::Running(Box::new(listed))
    );
}

#[test]
fn each_state_of_the_table_is_counted_in_its_own_bucket() {
    let cases = [
        (SessionState::Working, "working"),
        (SessionState::Blocked, "blocked"),
        (SessionState::Error, "error"),
        (SessionState::Done, "done"),
        (SessionState::Idle, "idle"),
        (SessionState::Unknown, "unknown"),
        (SessionState::None, "none"),
    ];
    for (state, bucket) in cases {
        let rows = [row_in(state.clone()), row_in(state)];
        let mut expected = serde_json::to_value(count_states(&[])).unwrap();
        expected[bucket] = 2.into();
        assert_eq!(serde_json::to_value(count_states(&rows)).unwrap(), expected, "{bucket}");
    }
}

#[test]
fn a_passed_through_word_and_an_exited_row_are_in_no_bucket() {
    let rows = [
        row_in(SessionState::Other("paused".to_string())),
        row_in(SessionState::Other("none".to_string())),
        row_in(SessionState::Exited),
    ];
    assert_eq!(count_states(&rows), count_states(&[]));
}

#[test]
fn counts_are_taken_from_the_rows_that_are_built() {
    let sessions = build(&host(), &[reporting("t1", "working"), shell("t2"), shell("t3")], Audience::Inside);
    let counts = count_states(&sessions.rows);
    assert_eq!((counts.working, counts.none), (1, 2));
}

#[test]
fn counts_of_nothing_are_all_zero_and_have_exactly_the_seven_keys() {
    let json = serde_json::to_value(count_states(&[])).unwrap();
    let keys: Vec<&str> = json.as_object().unwrap().keys().map(String::as_str).collect();
    let mut expected = ["working", "blocked", "error", "done", "idle", "unknown", "none"];
    expected.sort_unstable();
    assert_eq!(keys, expected);
    assert!(json.as_object().unwrap().values().all(|count| count == 0));
}
