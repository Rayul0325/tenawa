//! The computers a tool can reach, for the main computer and for a joined
//! one: the two implementations of `tenawa_tools::Computers` this crate
//! brings.
//!
//! - [`MainComputers`]: this computer, and every joined computer through
//!   the [`Hub`].
//! - [`MemberComputers`]: this computer directly, and everything else (the
//!   main computer and the other joined ones) through the main computer
//!   ([`MemberLink`]).
//!
//! Either way a row of another computer carries its id as
//! `<host>/<address>` and that computer's name as `host`, whatever that
//! computer wrote there itself; this computer's own rows stay bare.

use crate::hub::Hub;
use crate::member::MemberLink;
use crate::wire::{Down, Up, WireCaller, WireComputer, WireSessions};
use futures_util::future::join_all;
use serde_json::Value;
use std::sync::Arc;
use tenawa_core::{ErrorCode, ToolError, ToolResult};
use tenawa_session::{Audience, HostSessions, local_address, qualified_id};
use tenawa_tools::{BoxFuture, Caller, ComputerSessions, Computers, HiddenSessions, ThisComputer};

/// The name a joined computer shows for the main computer until the main
/// computer has said its own.
pub const MAIN_UNNAMED: &str = "main";

/// The sessions of the computer `host` as another computer shows them:
/// every id (and every parent) is `<host>/<address>`, and `host` is the
/// name this side knows that computer by.
pub(crate) fn as_seen_from_elsewhere(host: &str, sessions: WireSessions) -> HostSessions {
    let qualified = |id: &str| qualified_id(host, local_address(host, id));
    let mut seen = HostSessions { rows: sessions.rows, exited: sessions.exited };
    for row in &mut seen.rows {
        row.id = qualified(&row.id);
        row.host = host.to_string();
        row.parent = row.parent.as_deref().map(qualified);
    }
    for exited in &mut seen.exited {
        exited.id = qualified(&exited.id);
        exited.host = host.to_string();
    }
    seen
}

fn own_work(tool: &str, host: &str) -> ToolError {
    ToolError::new(
        ErrorCode::Internal,
        format!("`{tool}` was sent to \"{host}\", which is this computer; a tool does its own work here."),
    )
}

/// The computers of the main computer: itself and the joined ones.
#[derive(Debug, Clone)]
pub struct MainComputers {
    hub: Hub,
    this: Arc<ThisComputer>,
}

impl MainComputers {
    /// The computers behind `hub` (whose computer is this one).
    pub fn new(hub: Hub) -> MainComputers {
        let this = hub.this();
        MainComputers { hub, this }
    }

    fn this(&self) -> &Arc<ThisComputer> {
        &self.this
    }
}

impl Computers for MainComputers {
    fn this_host(&self) -> &str {
        self.this().host()
    }

    fn hosts(&self) -> Vec<String> {
        let mut hosts = vec![self.this().host().to_string()];
        hosts.extend(self.hub.member_hosts().into_iter().filter(|host| host != self.this().host()));
        hosts
    }

    fn sessions<'a>(
        &'a self,
        audience: Audience,
        host: Option<&'a str>,
    ) -> BoxFuture<'a, Vec<ComputerSessions>> {
        Box::pin(async move {
            let this = self.this().host().to_string();
            let mut answers = Vec::new();
            if host.is_none_or(|host| host == this) {
                answers.push(ComputerSessions { sessions: self.this().sessions(audience).await, host: this });
            }
            let members: Vec<String> = self
                .hub
                .member_hosts()
                .into_iter()
                .filter(|member| member != self.this().host() && host.is_none_or(|host| host == member))
                .collect();
            let asked = join_all(members.iter().map(|member| self.hub.sessions_of(member, audience.into())));
            for (member, sessions) in members.iter().zip(asked.await) {
                answers.push(ComputerSessions {
                    host: member.clone(),
                    sessions: sessions.map(|sessions| as_seen_from_elsewhere(member, sessions)),
                });
            }
            answers
        })
    }

    fn hidden(&self) -> BoxFuture<'_, ToolResult<HiddenSessions>> {
        Box::pin(async move {
            let mut hidden = HiddenSessions::new();
            hidden.add_now(self.this().host(), self.this().hidden()?);
            let members = self.hub.member_hosts();
            let asked = join_all(members.iter().map(|member| self.hub.hidden_of(member))).await;
            for (member, marks) in members.iter().zip(asked) {
                match marks {
                    // Its hidden sessions, and the ones that ended hidden:
                    // the entries about those are kept where the sessions
                    // lived, and what they keep out of sight (history
                    // lines, alerts of the ledger) is kept here.
                    Some(marks) => hidden.add_now(member, marks),
                    // It cannot say right now which of its sessions are
                    // hidden: until it can, none of them is shown to an
                    // outside caller. What it said earlier does not count;
                    // a session may have been hidden since.
                    None => hidden.add_all(member),
                }
            }
            Ok(hidden)
        })
    }

    fn run<'a>(
        &'a self,
        host: &'a str,
        caller: &'a Caller,
        tool: &'a str,
        input: Value,
    ) -> BoxFuture<'a, ToolResult> {
        Box::pin(async move {
            if host == self.this().host() {
                return Err(own_work(tool, host));
            }
            let caller = WireCaller::leaving(self.this().host(), caller);
            self.hub.run_on(host, caller, tool, input).await
        })
    }
}

/// The computers of a joined computer: itself, and the rest through the
/// main computer.
#[derive(Debug, Clone)]
pub struct MemberComputers {
    link: MemberLink,
}

impl MemberComputers {
    /// The computers behind `link` (whose computer is this one).
    pub fn new(link: MemberLink) -> MemberComputers {
        MemberComputers { link }
    }

    fn this(&self) -> &Arc<ThisComputer> {
        self.link.this()
    }

    /// The names of the other computers, the main one first.
    fn others(&self) -> Vec<String> {
        let state = self.link.state();
        let main = state.main_host.unwrap_or_else(|| MAIN_UNNAMED.to_string());
        let mut others = vec![main];
        for other in state.others {
            if other != self.this().host() && !others.contains(&other) {
                others.push(other);
            }
        }
        others
    }

    /// The sessions of the other computers (or of `only`), as the main
    /// computer gives them.
    async fn elsewhere(&self, audience: Audience, only: Option<&str>) -> Vec<ComputerSessions> {
        let up = Up::Sessions { host: only.map(str::to_string), audience: audience.into() };
        let failure = match self.link.ask(&up, self.link.timing().ask + self.link.timing().ask).await {
            Ok(Down::Sessions { computers }) => {
                return computers
                    .into_iter()
                    .map(|WireComputer { host, sessions }| ComputerSessions {
                        sessions: sessions.map(|sessions| as_seen_from_elsewhere(&host, sessions)).map_err(
                            |error| {
                                ToolError::from_json(&error).unwrap_or_else(|| {
                                    ToolError::new(
                                        ErrorCode::HostUnavailable,
                                        format!(
                                            "The computer \"{host}\" could not be asked for its sessions."
                                        ),
                                    )
                                })
                            },
                        ),
                        host,
                    })
                    .collect();
            }
            Ok(_) => self.link.unreachable(),
            Err(error) => error,
        };
        // Nobody could be asked: every other computer is out of reach
        // from here, for the same reason.
        self.others()
            .into_iter()
            .filter(|other| only.is_none_or(|only| only == other))
            .map(|host| ComputerSessions { host, sessions: Err(failure.clone()) })
            .collect()
    }
}

impl Computers for MemberComputers {
    fn this_host(&self) -> &str {
        self.this().host()
    }

    fn hosts(&self) -> Vec<String> {
        let mut hosts = vec![self.this().host().to_string()];
        hosts.extend(self.others());
        hosts
    }

    fn sessions<'a>(
        &'a self,
        audience: Audience,
        host: Option<&'a str>,
    ) -> BoxFuture<'a, Vec<ComputerSessions>> {
        Box::pin(async move {
            let this = self.this().host().to_string();
            let mut answers = Vec::new();
            if host.is_none_or(|host| host == this) {
                // This computer's own sessions need nobody else.
                answers.push(ComputerSessions { sessions: self.this().sessions(audience).await, host: this });
            }
            if host != Some(self.this().host()) {
                answers.extend(self.elsewhere(audience, host).await);
            }
            answers
        })
    }

    fn hidden(&self) -> BoxFuture<'_, ToolResult<HiddenSessions>> {
        // Only a call the main computer handed over runs here for an
        // outside caller, and it is about this computer's sessions.
        Box::pin(async move {
            let mut hidden = HiddenSessions::new();
            hidden.add_now(self.this().host(), self.this().hidden()?);
            for other in self.others() {
                hidden.add_all(&other);
            }
            Ok(hidden)
        })
    }

    fn run<'a>(
        &'a self,
        host: &'a str,
        caller: &'a Caller,
        tool: &'a str,
        input: Value,
    ) -> BoxFuture<'a, ToolResult> {
        Box::pin(async move {
            if host == self.this().host() {
                return Err(own_work(tool, host));
            }
            let up = Up::Run {
                host: Some(host.to_string()),
                caller: WireCaller::leaving(self.this().host(), caller),
                tool: tool.to_string(),
                input,
            };
            self.link.outcome_of(&up, self.link.timing().call).await
        })
    }

    fn is_joined(&self) -> bool {
        true
    }

    fn on_main<'a>(
        &'a self,
        caller: &'a Caller,
        tool: &'a str,
        input: Value,
    ) -> Option<BoxFuture<'a, ToolResult>> {
        Some(Box::pin(async move {
            let up = Up::Run {
                host: None,
                caller: WireCaller::leaving(self.this().host(), caller),
                tool: tool.to_string(),
                input,
            };
            self.link.outcome_of(&up, self.link.timing().call).await
        }))
    }

    fn unknown_host(&self, host: &str) -> ToolError {
        // Which computers there are, only the main computer knows.
        if self.link.state().reachable {
            ToolError::new(ErrorCode::HostUnknown, format!("No computer is named \"{host}\"."))
        } else {
            self.link.unreachable()
        }
    }
}
