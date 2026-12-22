//! tenawa alerts: outgoing notifications about watched sessions
//!
//! Alerts only go out; nothing comes in. This crate is the whole of them on
//! the main computer, which is the only one that numbers, records and sends
//! them. A computer that is joined to a main one runs the same watcher
//! without its deciding side ([`Watcher::for_member`]) and passes what it
//! sees on; the main computer's watcher takes that in ([`Inlet`]).
//!
//! - [`Decider`] decides: which alert is born when a session changes its
//!   state, and what is sent to which target at which moment (at once with
//!   retries and one reminder for `needs_you` and `error`, collected into a
//!   batch for `done` and `exited`). It does nothing itself and never reads
//!   a clock: time goes in, [`Action`]s come out. Every state change enters
//!   through its one entrance, [`Decider::session_changed`], whichever
//!   computer the session runs on.
//! - [`Watcher`] does: it follows the engine, feeds the decider, writes the
//!   ledger and starts the deliveries. [`Watcher::run`] is the one future
//!   the service runs.
//! - [`WebhookSender`], [`TerminalSender`] and [`ChannelSender`] are the
//!   three ways out, with the real ones ([`HttpWebhookSender`],
//!   [`EngineTerminalSender`]; for a `channel` target the service puts in
//!   its own, which hands the text to a waiting bridge, and [`NoBridge`]
//!   reaches nothing) and room for fakes in tests.
//! - [`tools`] gives the tool `alert_targets` to `tenawa_tools::builtin_tools`.
//! - [`text`] is what an alert says, in English or Korean.
//!
//! # What always holds
//!
//! - For a target that chose them, `needs_you` and `error` are sent the
//!   moment they are born and retried without end until they arrive or the
//!   session leaves that state. Muting does not touch them.
//! - A hidden session is never alerted about: it is not watched, so no
//!   alert about it is ever born.
//! - A target's key is read from the store at the moment of a delivery and
//!   handed to the sender. It is in no result, error, log line or debug
//!   output; neither is a webhook's full address.

mod decide;
mod send;
pub mod text;
mod tool;
mod watch;

pub use decide::{
    Action, Decider, EXIT_GRACE_SECONDS, MAX_ENDED, SendId, SessionChange, SessionFacts, SessionNow,
    Standing, Token, terminal_session,
};
pub use send::{
    ChannelSender, EngineTerminalSender, HttpWebhookSender, NoBridge, SenderError, Senders,
    TERMINAL_SEND_LIMIT, TerminalSender, WebhookRequest, WebhookSender,
};
pub use tool::{is_channel_name, tools};
pub use watch::{Inlet, Journal, NoJournal, Outlet, Report, Reported, Watcher, WatcherOptions};
