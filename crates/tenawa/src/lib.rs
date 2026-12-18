//! tenawa entry points: the background service, the command line, stdio
//! MCP and the remote MCP entrance.
//!
//! # How the parts fit
//!
//! - [`service`] is the background service (`tenawa serve`): one per data
//!   folder. It owns the store and the one long-lived dispatcher (the
//!   runaway guard, the "since" times), listens on the inside channel and
//!   runs the background jobs.
//! - [`channel`] is the inside channel: a Unix socket in the data folder
//!   that only the owner's account can reach, never a network port. The
//!   command line and stdio MCP reach the tools through it, so both call
//!   the same tools through the same dispatcher. When the service cannot be
//!   reached the answer is `server_unreachable`.
//! - [`cli`] is the command line: the command table, and the 21 tools as
//!   `tenawa <tool> --<key> <value> ...`, derived from each tool's declared
//!   input ([`cli::tool`]).
//! - [`mcp`] is stdio MCP (`tenawa mcp`), the caller `stdio`. With
//!   `--channel <name>` it is also a channel for Claude Code: [`bridge`] is
//!   its part that waits at the service, [`meeting`] the service's part
//!   that the alerts of a `channel` target are handed to.
//! - [`assemble`] is the one place where the tool set, the dispatcher, the
//!   operations of the inside channel and the background jobs are put
//!   together.
//! - [`upkeep`] holds the service's own jobs: ending captured sessions
//!   whose holder is gone, forgetting the marks of ended sessions, deleting
//!   old history, and starting the engine when `engine_start` is `self`.
//! - [`ops`] holds the operations of the inside channel, among them `hide`
//!   and `unhide`, which exist for inside callers only and are not tools.
//! - Several computers: the service is put together either as the main
//!   computer (which a computer that knows no other is too) or as one
//!   joined to a main computer ([`assemble::Link`]), with the line between
//!   them from `tenawa-link`. `tenawa join` and `tenawa leave`
//!   ([`cli::join`]) change which of the two it is; the running service
//!   notices and puts itself together anew ([`service`]). Joined computers
//!   arrive at the remote entrance's listener ([`remote::link`]), and a
//!   computer's request to join waits for a person there like a login.
//! - [`remote`] is the remote MCP entrance, the one door for callers from
//!   outside: MCP over streamable HTTP on `127.0.0.1` only (a tunnel in
//!   front of it is another layer's), admitted by a key or by the token of
//!   an approved login, through the same dispatcher as everything else. It
//!   also holds the MCP standard login, which a person decides on the main
//!   computer by confirmation number, and the operations behind the
//!   commands `approve`, `deny`, `pending`, `keys` and `connections`. The
//!   service adds it with [`remote::attach`].
//!
//! # Where later layers add
//!
//! | To add | Do |
//! |---|---|
//! | a tool | one line in [`assemble::extra_tools`] |
//! | a background job of the service (a listener, a watcher) | one line in [`assemble::extra_jobs`] |
//! | something a command needs from the running service | an [`channel::Op`], one line in [`assemble::extra_ops`] |
//! | a command | a module in [`cli`] and one line in [`cli::commands`] |
//!
//! # No hidden inputs
//!
//! `main` reads the process once ([`process::Process`]) and hands it to
//! [`run`]. Nothing in this library reads the environment, the current
//! folder or the host name by itself.

pub mod assemble;
pub mod bridge;
pub mod channel;
pub mod cli;
pub mod health;
pub mod job;
pub mod lang;
pub mod mcp;
pub mod meeting;
pub mod ops;
pub mod pipe_listener;
pub mod process;
pub mod profile;
pub mod remote;
#[cfg(unix)]
pub mod service;
#[cfg(windows)]
#[path = "service_windows.rs"]
pub mod service;
pub mod service_body;
pub mod upkeep;

pub use process::Process;

/// Run the program for `process` on the real standard output and standard
/// error, and return its exit code.
pub fn run(process: &Process) -> u8 {
    let (mut out, mut err) = (std::io::stdout(), std::io::stderr());
    cli::run(process, &mut cli::Out { out: &mut out, err: &mut err })
}
