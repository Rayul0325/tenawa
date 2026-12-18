//! A terminal started to show another one through the engine's `attach` is no
//! session: judged by the argument vector it was launched with, never by what
//! runs in it now.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use common::{HOST, build, host, labels, no_agents, shell};
use tenawa_core::ErrorCode;
use tenawa_core::engine::{LABEL_ORIGIN, ORIGIN_CAPTURED, ORIGIN_OPENED};
use tenawa_session::{
    Audience, ForegroundInput, Lifecycle, SessionEntry, TerminalInput, build_sessions, session_entry,
};

const BOTH: [Audience; 2] = [Audience::Inside, Audience::Outside];

fn words(argv: &[&str]) -> Vec<String> {
    argv.iter().map(|word| (*word).to_string()).collect()
}

/// A live terminal launched with `argv` whose foreground program is the
/// engine's `attach` right now. The foreground is the same in every test that
/// expects the terminal to be no session, so that only a rule that reads it
/// (instead of the launch vector) can be told apart from the right one.
fn launched_with(address: &str, argv: &[&str]) -> TerminalInput {
    TerminalInput {
        argv: words(argv),
        foreground: Some(ForegroundInput {
            name: "herdr-core".to_string(),
            argv: words(&["herdr-core", "attach", "t1"]),
            cwd: "/now".to_string(),
        }),
        ..shell(address)
    }
}

fn entry(terminal: &TerminalInput, audience: Audience) -> SessionEntry {
    session_entry(&host(), terminal, &no_agents, audience)
}

/// The terminal is nothing at all to the audience: not a row, not a finished
/// session, not a name or an address anybody can find.
fn assert_no_session(terminal: &TerminalInput) {
    for audience in BOTH {
        assert_eq!(entry(terminal, audience), SessionEntry::Absent, "{audience:?}");
        let sessions = build(&host(), std::slice::from_ref(terminal), audience);
        assert!(sessions.rows.is_empty() && sessions.exited.is_empty(), "{audience:?}");
        let error = sessions.find(&terminal.address).unwrap_err();
        assert_eq!(error.code, ErrorCode::NotFound, "{audience:?}");
        assert!(!sessions.is_exited(&terminal.address), "{audience:?}");
        assert!(sessions.find(&format!("{HOST}/{}", terminal.address)).is_err(), "{audience:?}");
    }
}

/// The terminal is a running session to the audience.
fn assert_a_session(terminal: &TerminalInput) {
    for audience in BOTH {
        let sessions = build(&host(), std::slice::from_ref(terminal), audience);
        let ids: Vec<&str> = sessions.rows.iter().map(|row| row.id.as_str()).collect();
        assert_eq!(ids, [terminal.address.as_str()], "{audience:?} {:?}", terminal.argv);
    }
}

#[test]
fn b1_a_terminal_launched_with_the_engines_attach_is_no_session_to_anybody() {
    let viewer = launched_with("t5", &["/opt/herdr/bin/herdr-core", "attach", "t1"]);
    assert_no_session(&viewer);
}

#[test]
fn b2_an_attach_that_a_shell_was_launched_to_run_is_found_wherever_it_stands() {
    let viewer = launched_with(
        "t5",
        &["/bin/zsh", "-lic", "\"$@\"; exec \"$0\" -li", "/bin/zsh", "hc", "attach", "t1"],
    );
    assert_no_session(&viewer);
}

#[test]
fn b3_a_terminal_tenawa_opened_or_captured_stays_a_session_whatever_it_was_launched_with() {
    for origin in [ORIGIN_OPENED, ORIGIN_CAPTURED] {
        for argv in [
            words(&["hc", "attach", "t1"]),
            words(&["/bin/zsh", "-lic", "\"$@\"; exec \"$0\" -li", "/bin/zsh", "hc", "attach", "t1"]),
        ] {
            let mut terminal = shell("t5");
            terminal.argv = argv;
            terminal.labels = labels(&[(LABEL_ORIGIN, origin)]);
            assert_a_session(&terminal);
        }
    }
}

#[test]
fn b4_what_only_looks_like_an_attach_stays_a_session() {
    let launches: [&[&str]; 8] = [
        &["hc", "read", "t5"],
        // Another word stands between the engine and `attach`.
        &["hc", "--session", "x", "attach", "t5"],
        // Words of one element are one word.
        &["claude", "run hc attach t5"],
        &["run hc attach t5"],
        // The pair the other way round, and each word alone.
        &["attach", "hc"],
        &["hc"],
        &["attach", "t5"],
        // A program whose file name only ends like the engine's.
        &["/usr/local/bin/xhc", "attach", "t5"],
    ];
    for argv in launches {
        let mut terminal = shell("t5");
        terminal.argv = words(argv);
        assert_a_session(&terminal);
    }
    // No argument vector at all (the engine did not say).
    assert_a_session(&shell("t5"));
}

#[test]
fn b5_a_viewer_that_ended_leaves_no_record_of_having_been_there() {
    let viewer = TerminalInput {
        life: Lifecycle::Finished,
        // Unwrapped, and under the engine's other file name.
        ..launched_with("t5", &["/opt/herdr/bin/herdr-core", "attach", "t1"])
    };
    assert_no_session(&viewer);
    // A finished terminal that was no viewer is the record the other half of
    // this test is measured against.
    let mut other = shell("t6");
    other.life = Lifecycle::Finished;
    other.name = Some("done".to_string());
    let sessions = build_sessions(&host(), &[viewer, other], &no_agents, Audience::Outside);
    assert!(sessions.rows.is_empty());
    assert_eq!(sessions.exited.iter().map(|exited| exited.id.as_str()).collect::<Vec<_>>(), ["t6"]);
}

#[test]
fn b6_a_shell_that_runs_the_engines_attach_now_stays_a_session() {
    // Launched as a shell; the person typed `hc attach` in it. The foreground
    // comes and goes while the terminal lives, so it decides nothing.
    let mut terminal = launched_with("t5", &["/bin/zsh"]);
    terminal.labels = labels(&[]);
    assert_a_session(&terminal);
    terminal.argv = Vec::new();
    assert_a_session(&terminal);
}
