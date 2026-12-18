//! tenawa link: several computers joined under one main computer
//!
//! One computer is the main one: it has the outside address and takes the
//! outside connections. Any other computer joins it (`tenawa join`), is
//! approved there by a person, and from then on dials the main computer
//! and keeps that line. The main computer never needs a way in to a
//! joined one, and every service still listens on its own computer only.
//!
//! # Trust, plainly
//!
//! Joining is a decision about trust in both directions, and it is as
//! wide as the product rules say:
//!
//! - **The main computer may run anything on a joined computer.** Every
//!   tool call the main computer hands over is run there, with the caller
//!   the main computer names. Whoever controls the main computer controls
//!   the sessions of every joined one.
//! - **A joined computer's inside callers may do everything on every
//!   computer.** Its command line and its stdio MCP are inside callers
//!   everywhere: they see hidden sessions of other computers, get results
//!   unredacted and are bound by no level. Whoever controls a joined
//!   computer controls the sessions of all of them.
//! - What stays on the main computer alone: approving requests, issuing
//!   keys, managing connections, and the alerts (their numbers, their
//!   ledger, their targets, their sending).
//!
//! So: join only computers that are yours.
//!
//! # What holds on the line
//!
//! - **Encrypted or not at all.** The main address must be `https://`
//!   ([`main_address`]); anything else is `invalid_input` before a byte is
//!   sent. The certificate is always checked; an authority of the owner's
//!   own can be trusted in addition, checking cannot be switched off
//!   ([`HttpsTransport`]).
//! - **Nothing before the approval.** A computer that asks to join gets a
//!   confirmation number and a ticket ([`ask_to_join`]); a person at the
//!   main computer decides. Only then is the join key handed out, once
//!   ([`collect`]). The joined computer keeps it in its owner-only data
//!   folder; the main computer keeps its non-reversible form, as a
//!   `member` connection.
//! - **Every message is tied to that key** and looked up anew each time
//!   ([`Hub`]): revoking the connection on the main computer, or
//!   `tenawa leave` on the joined one, ends the line and the trust.
//! - **A call that crosses is run by the receiving computer's own
//!   dispatcher, as the caller it really came from.** An outside
//!   connection stays that connection with its level, so the level check,
//!   the redaction and the hidden sessions hold on every computer; an
//!   inside caller of the computer `host` is `<host>:cli` / `<host>:stdio`
//!   in the history. What a joined computer sends over its line can only
//!   ever be a call of its own inside callers.
//! - **A hidden session stays hidden.** The computer it lives on leaves it
//!   out before anything goes to an outside caller, tells the alerts
//!   nothing of its text and nothing that could become an alert, and a
//!   computer whose hidden marks nobody knows shows nothing to an outside
//!   caller until it has said them. With its hidden sessions a computer
//!   says which of its sessions ended hidden, and when: what the main
//!   computer recorded about one of them (up to its end, and after it
//!   until another session is made under its address) stays out of
//!   outside view. The main computer says with its question how long it
//!   keeps its ledger and its history, and the joined computer keeps its
//!   entries about those sessions at least as long.
//! - **Out of reach is not ended.** A joined computer that is not there
//!   drops out of the lists (`connected: false`, calls aimed at it are
//!   `host_unavailable`), and no `exited` alert is made for its sessions.
//!   A joined computer that does not reach the main one still handles its
//!   own sessions; everything else is `main_unreachable`.
//!
//! # The parts
//!
//! - [`transport`]: **the boundary.** [`Transport`] (the joined side
//!   carries one message and brings the answer back) and [`Entrance`]
//!   (the main side takes one message and gives the answer). Everything
//!   below is written against these two and does not know how the bytes
//!   travel. [`HttpsTransport`] is the first way; another one replaces it
//!   without touching the rest.
//! - [`wire`]: the messages.
//! - [`stream`] and `far`: a file crosses the line as one stream per
//!   transfer ([`Pieces`], [`PieceSink`]); the joined computer's side of one
//!   transfer works through a [`Hand`] that whatever has the disk gives it.
//! - [`Hub`]: the main computer's side behind the entrance: who is joined,
//!   who is there (noticed within [`Timing::hold`] + [`Timing::grace`]),
//!   and the orders for each joined computer.
//! - [`MemberLink`]: the joined computer's side: the line it keeps, the
//!   orders it does, and the picture of its sessions it passes on for the
//!   alerts (kept while the line is down, said when it is back).
//! - [`MainComputers`] and [`MemberComputers`]: the two implementations of
//!   `tenawa_tools::Computers`, which send every tool call to the right
//!   computer.
//! - [`LinkedTerminalSender`]: typing an alert into a `terminal` target on
//!   whichever computer its session lives.
//! - [`JoinDesk`]: where requests to join wait on the main computer (the
//!   entry point implements it over its list of waiting requests).
//! - [`set_hidden`]: the hidden mark, written where the session lives.

mod computers;
mod far;
mod https;
mod hub;
mod join;
mod marks;
mod member;
mod senders;
pub mod stream;
pub mod transport;
pub mod wire;

pub use computers::{MAIN_UNNAMED, MainComputers, MemberComputers};
pub use far::{Hand, SendSpec, Sending, TakeSpec, Taking, WATCH_EVERY};
pub use https::{FILE_PATH, HttpsTransport, LINK_PATH, TRANSFER_HEADER};
pub use hub::{Download, EndAsker, FileCarry, Hub, MAX_QUEUED, MAX_STREAM_BYTES, MemberStatus, Upload};
pub use join::{
    COLLECT_RETRY, JOIN_STEP_LIMIT, JoinDesk, JoinTicket, ask_to_join, await_outcome, collect, host_name,
    main_address, tell_leaving,
};
pub use marks::set_hidden;
pub use member::{LinkState, MAX_AT_ONCE, MAX_REMEMBERED, MemberLink};
pub use senders::LinkedTerminalSender;
pub use stream::{PieceSink, Pieces, SendError, pieces};
pub use transport::{Entrance, Packet, Seat, Transport, TransportError};
pub use wire::{JoinAnswer, MAX_PACKET_BYTES};

use std::time::Duration;

/// The times of the line.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Timing {
    /// How long the main computer holds a joined computer's standing
    /// question before it answers "nothing".
    pub hold: Duration,
    /// How long after its last question a joined computer still counts as
    /// connected.
    pub grace: Duration,
    /// How often the main computer looks at who is joined and who is there.
    pub check: Duration,
    /// How long a short question may take (sessions, a picture, a mark).
    pub ask: Duration,
    /// How long a tool call on another computer may take: longer than the
    /// longest time limit of any tool, so that it is the tool's own limit
    /// that ends a call and never the line's.
    pub call: Duration,
    /// The first pause before a joined computer tries a line again.
    pub retry_first: Duration,
    /// The longest such pause.
    pub retry_most: Duration,
    /// A joined computer sends its picture at the latest this often.
    pub refresh: Duration,
}

impl Default for Timing {
    /// A joined computer that vanishes is noticed within eight seconds, a
    /// main computer that vanishes within fifteen.
    fn default() -> Timing {
        Timing {
            hold: Duration::from_secs(5),
            grace: Duration::from_secs(3),
            check: Duration::from_secs(1),
            ask: Duration::from_secs(10),
            call: Duration::from_secs(420),
            retry_first: Duration::from_millis(500),
            retry_most: Duration::from_secs(5),
            refresh: Duration::from_secs(30),
        }
    }
}
