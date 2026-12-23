//! tenawa tools: the single call path and the tool implementations
//!
//! Every tool call, whoever makes it and through whichever entrance (remote
//! MCP, stdio MCP, command line), goes through one [`Dispatcher`]:
//!
//! find the tool → check the level → check the input → runaway guard → run →
//! write the call to the history.
//!
//! For an outside caller (a connection) the result is redacted on its way
//! out and hidden sessions do not exist. Inside callers (command line, stdio)
//! may do everything, see hidden sessions and get results unredacted.
//!
//! # Writing a tool
//!
//! A tool is a type that implements [`Tool`]: its name (one of the 21 in
//! `tenawa_core::TOOLS`; level and effect come from that table, never from
//! the tool), the input it accepts ([`InputSpec`]) and `run`, which gets the
//! [`Call`] (engine, store, agent definitions, settings, host name, clock,
//! caller, the other computers) and the checked [`Input`].
//!
//! Tools are registered without editing a shared file: each of the modules
//! [`read`], [`deliver`], [`create`] and [`search`] has a `tools()` function,
//! and [`builtin_tools`] assembles them together with tools another crate
//! passes in.
//!
//! What a tool does not do itself:
//!
//! - It does not check its level, count itself, redact, or write history:
//!   the dispatcher does. It names what it is aimed at only by using
//!   [`Call::session`], [`Call::sessions`] or [`Call::place`] (or, for a
//!   session it creates, [`Call::aim_at`]).
//! - It does not list engine terminals to find a session: [`Call::session`]
//!   resolves an `id` into a row the caller may see (`not_found`,
//!   `ambiguous`, `host_unknown`), and a hidden session does not exist
//!   there for an outside caller. The tool says with [`Finished`] what a
//!   finished session is: `not_found` for a tool that only reads,
//!   `not_running` for one that acts on the session. Anything else that names a
//!   session (a history line, an alert, a raw engine record) is filtered
//!   with [`Call::hidden`].
//! - It does its work only for this computer. For a session or a `host` of
//!   another computer it hands the call over ([`Call::forward`]).
//! - It does not read the clock ([`Call::now`]) or the environment.
//!
//! # What else is here
//!
//! - [`redact`]: the redaction of everything that leaves the computer (pure;
//!   the alert delivery reuses it for webhook bodies).
//! - [`engine_api`]: which engine functions a raw engine call refuses, and
//!   whether a function changes something.
//! - [`Computers`]: the computers a tool can reach. This crate knows exactly
//!   one, this computer ([`ThisComputer`]); the layer that joins several
//!   (`tenawa-link`) passes its own implementation to
//!   [`ToolContext::with_computers`]. A row of another computer carries its
//!   id as `<host>/<address>`; this computer's own ids are bare. On a
//!   computer that is joined to a main one, what only the main computer
//!   keeps is asked there ([`Call::on_main`]).
//! - [`SinceTracker`]: when the service saw each session enter its state.
//! - [`screen`]: reading a screen and its token the same way everywhere.
//! - [`Clock`]: the injected clock. Nothing in this crate reads the system
//!   clock except [`SystemClock`], which the entry point passes in.

mod caller;
mod clock;
mod computers;
mod context;
pub mod create;
pub mod deliver;
mod dispatch;
pub mod engine_api;
pub mod first_question;
mod guard;
mod input;
pub mod read;
pub mod redact;
pub mod screen;
pub mod search;
mod sessions;
mod since;
mod tool;
mod withheld;

pub use caller::Caller;
pub use clock::{Clock, ManualClock, SystemClock, rfc3339};
pub use computers::{
    ComputerSessions, Computers, HiddenSessions, Sight, ThisComputer, ThisComputerOnly, address_still_theirs,
    addresses_taken, held_by_engine, is_record_of, terminal_input,
};
pub use context::{Call, FoundSession, Place, Target, ToolContext};
pub use dispatch::{Dispatcher, UNKNOWN_TOOL};
pub use guard::{RunawayGuard, SlowDown, Ticket};
pub use input::{Input, InputSpec, Kind, Param};
pub use sessions::{Finished, SessionsView};
pub use since::SinceTracker;
pub use tool::{
    BoxFuture, DEFAULT_TIME_LIMIT, SharedTool, Tool, ToolInfo, ToolSet, ToolSetError, builtin_tools,
    builtin_tools_for, builtin_tools_with_home,
};
pub use withheld::{MAX_WITHHELD, Receipt, Withheld};
