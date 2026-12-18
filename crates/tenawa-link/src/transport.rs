//! The boundary: how a message gets from a joined computer to the main one
//! and its answer back. Everything else in this crate (who is there, which
//! computer a call goes to, the alerts, joining) is written against these
//! two traits and does not know how the bytes travel.
//!
//! - [`Transport`] is the joined computer's side: carry one message to the
//!   main computer and bring its answer back. The joined computer always
//!   dials; the main computer never needs a way in to it.
//! - [`Entrance`] is the main computer's side: whatever brings a message in
//!   hands it over and sends back what it is given.
//!
//! The first way of travelling is HTTPS ([`crate::HttpsTransport`] and the
//! `link` address of the main computer's remote entrance). Another way (a
//! private network of tenawa's own) is another pair of implementations.
//!
//! A file does not travel as a message (a message is at most
//! [`crate::wire::MAX_PACKET_BYTES`]): it travels as the stream of one
//! transfer, one stream per transfer, and the joined computer always dials it
//! ([`Transport::send_stream`], [`Transport::take_stream`]; the main
//! computer's side is [`Entrance::open_stream`]). The pieces of a stream are
//! [`crate::stream::Pieces`] and [`crate::stream::PieceSink`], which know
//! nothing of how the bytes travel either.
//!
//! A message travels with the join key of the computer that sent it
//! ([`Packet::key`]), except the two that ask to join. The key is checked
//! behind the entrance, for every message, by the same code whichever way
//! it came.

use crate::stream::{PieceSink, Pieces};
use serde_json::Value;
use std::time::Duration;
use tenawa_core::{ErrorCode, ToolError};
use tenawa_store::Secret;
use tenawa_tools::BoxFuture;
use tokio::time::Instant;

/// One message on its way to the main computer.
#[derive(Debug, Clone)]
pub struct Packet {
    /// The join key of the sending computer; `None` before it has one.
    pub key: Option<Secret>,
    /// The message ([`crate::wire::Up`] as JSON).
    pub body: Value,
}

/// Why a message did not get an answer. Never holds a key or an address.
///
/// Only [`TransportError::Unreachable`] and [`TransportError::Untrusted`]
/// say that nothing was sent. After any other failure the message may have
/// arrived, and what it asked for may have been done.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum TransportError {
    /// No connection could be made.
    #[error("the main computer cannot be reached")]
    Unreachable,
    /// A connection was there, but no answer came within the limit.
    #[error("the main computer did not answer in time")]
    Silent,
    /// A connection was there, and it broke before an answer came. The
    /// message may have arrived.
    #[error("the connection to the main computer broke before its answer came")]
    Cut,
    /// The other end could not prove that it is the main computer (its
    /// certificate is not trusted here). Nothing was sent to it.
    #[error("the main computer's address did not prove who it is (its certificate is not trusted here)")]
    Untrusted,
    /// Something answered, but not a tenawa that takes joined computers.
    #[error("the main computer's address did not answer like a tenawa main computer ({0})")]
    Broken(String),
}

/// The joined computer's side of the line.
pub trait Transport: Send + Sync {
    /// Carry `packet` to the main computer and bring back its (wrapped)
    /// answer, waiting at most `limit`.
    fn carry(&self, packet: Packet, limit: Duration) -> BoxFuture<'_, Result<Value, TransportError>>;

    /// Send `body` to the main computer as the stream of the transfer
    /// `transfer` (the file goes up: the body of the request is the file),
    /// and bring back whether the main computer took it whole, waiting at
    /// most `limit` for all of it. Opened with the join key, like a message.
    ///
    /// A way of travelling that cannot carry a stream says nothing was sent
    /// (the default).
    fn send_stream<'a>(
        &'a self,
        _key: &'a Secret,
        _transfer: &'a str,
        _body: Pieces,
        _limit: Duration,
    ) -> BoxFuture<'a, Result<(), TransportError>> {
        Box::pin(async { Err(TransportError::Unreachable) })
    }

    /// Open the stream of the transfer `transfer` and bring back its pieces
    /// (the file comes down: the body of the answer is the file). The pieces
    /// end when the main computer ends the stream, and break when the stream
    /// breaks; `limit` is how long all of it may take.
    ///
    /// A way of travelling that cannot carry a stream says nothing was sent
    /// (the default).
    fn take_stream<'a>(
        &'a self,
        _key: &'a Secret,
        _transfer: &'a str,
        _limit: Duration,
    ) -> BoxFuture<'a, Result<Pieces, TransportError>> {
        Box::pin(async { Err(TransportError::Unreachable) })
    }
}

/// Where a stream that a joined computer opened goes on the main computer's
/// side.
#[derive(Debug)]
pub enum Seat {
    /// The body of the request is the file: put every piece of it into `sink`
    /// (which says when it is too much, or when nobody reads), and answer when
    /// the body has ended. Not later than `until`.
    Receive { sink: PieceSink, until: Instant },
    /// The body of the answer is the file: send what `pieces` give, until
    /// they end. Not later than `until`.
    Give { pieces: Pieces, until: Instant },
}

/// The main computer's side of the line.
pub trait Entrance: Send + Sync {
    /// Take one message and give the (wrapped) answer to send back.
    fn receive(&self, packet: Packet) -> BoxFuture<'_, Value>;

    /// A joined computer dials the stream of the transfer `transfer` with
    /// `key`. Who it is is settled before anything of the stream is read, and
    /// the stream is taken only for a transfer that was ordered on that
    /// computer and is open now, once. `not_found` for a transfer that is
    /// none of those (they are not told apart), `unauthorized` for a key that
    /// is no joined computer's.
    ///
    /// An entrance that takes no streams says so (the default).
    fn open_stream<'a>(
        &'a self,
        _key: Option<Secret>,
        _transfer: &'a str,
    ) -> BoxFuture<'a, Result<Seat, ToolError>> {
        Box::pin(async {
            Err(ToolError::new(ErrorCode::Unsupported, "This entrance takes no streams of files."))
        })
    }
}
