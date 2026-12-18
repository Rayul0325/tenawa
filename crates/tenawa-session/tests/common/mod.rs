//! Small builders shared by the rule tests.
#![allow(dead_code)]

use tenawa_session::{
    Audience, ForegroundInput, HostContext, HostSessions, SessionRow, SessionState, StatusInput,
    TerminalInput, build_sessions,
};

pub const HOST: &str = "mb";

/// This computer with no marks.
pub fn host() -> HostContext {
    HostContext { host: HOST.to_string(), ..HostContext::default() }
}

/// This computer with these sessions hidden.
pub fn host_hiding(ids: &[&str]) -> HostContext {
    HostContext { hidden: ids.iter().map(|id| (*id).to_string()).collect(), ..host() }
}

/// A live terminal running a bare shell that never reported a status.
pub fn shell(address: &str) -> TerminalInput {
    TerminalInput {
        address: address.to_string(),
        cwd: "/launch".to_string(),
        foreground: Some(ForegroundInput {
            name: "zsh".to_string(),
            argv: vec!["-zsh".to_string()],
            cwd: "/now".to_string(),
        }),
        ..TerminalInput::default()
    }
}

/// A live terminal whose program reports `word`.
pub fn reporting(address: &str, word: &str) -> TerminalInput {
    TerminalInput { status: Some(status(word)), ..shell(address) }
}

pub fn named(mut terminal: TerminalInput, name: &str) -> TerminalInput {
    terminal.name = Some(name.to_string());
    terminal
}

pub fn status(word: &str) -> StatusInput {
    StatusInput { state: word.to_string(), ..StatusInput::default() }
}

pub fn labels(pairs: &[(&str, &str)]) -> std::collections::BTreeMap<String, String> {
    pairs.iter().map(|(key, value)| ((*key).to_string(), (*value).to_string())).collect()
}

/// An agent lookup that knows no agent.
pub fn no_agents(_program: &str, _argv: &[String]) -> Option<String> {
    None
}

pub fn build(ctx: &HostContext, terminals: &[TerminalInput], audience: Audience) -> HostSessions {
    build_sessions(ctx, terminals, &no_agents, audience)
}

/// The row of a single running terminal as an inside caller gets it.
pub fn inside_row(ctx: &HostContext, terminal: TerminalInput) -> SessionRow {
    let mut sessions = build(ctx, &[terminal], Audience::Inside);
    assert_eq!(sessions.rows.len(), 1, "expected exactly one running session");
    sessions.rows.remove(0)
}

/// A parentless, visible row in `state`, for rules that start from a row.
pub fn row_in(state: SessionState) -> SessionRow {
    SessionRow { state, ..inside_row(&host(), shell("t1")) }
}
