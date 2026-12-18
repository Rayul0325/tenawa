//! The joined computer's side of a file crossing the line: what it needs
//! from whatever works on its disk (the [`Hand`]), and the runner of one
//! transfer.
//!
//! The main computer orders ([`crate::wire::Order::FileLook`],
//! [`FileLanding`](crate::wire::Order::FileLanding),
//! [`FileSend`](crate::wire::Order::FileSend),
//! [`FileTake`](crate::wire::Order::FileTake)), and a joined computer that has
//! a hand attached says so with every standing question
//! ([`crate::wire::FILES_WORD`]): without a hand it says nothing, and the main
//! computer never hands it one of these orders.
//!
//! # The hand
//!
//! Nothing here touches a disk or an engine: the [`Hand`] does, and it is the
//! one thing this crate does not have (the file module of the entry point
//! implements it, and the tests of this crate have fakes). It answers the two
//! short questions, opens a file for sending ([`Sending`]), starts a piece for
//! taking ([`Taking`]) and says whether the session a transfer is about is
//! still in sight.
//!
//! # The runner
//!
//! One transfer is one run, and every run has what a transfer of the main
//! computer has, of its own (nothing of the main computer's memory of
//! addresses reaches here):
//!
//! - **its watch**: every [`WATCH_EVERY`] it asks the hand whether the session
//!   is in sight, and stops when it is not;
//! - **its deadline**: the time the main computer said the transfer has left;
//! - **its clean-up**: on every path that does not end with the file put
//!   under its name, the hand is told to remove the piece. The hand is asked
//!   to put the file under its name ([`Taking::put`], which is where the name
//!   is used) only after the main computer said "put it"
//!   ([`crate::wire::Down::Verdict`]).

use crate::stream::{PieceSink, pieces};
use crate::wire::{Down, FILES_WORD, Landed, Looked, Saved, Up, unwrap_answer};
use crate::{MAX_STREAM_BYTES, Packet, Transport};
use bytes::Bytes;
use serde_json::Value;
use std::io;
use std::sync::Arc;
use std::time::Duration;
use tenawa_core::{ErrorCode, ToolError, ToolResult};
use tenawa_store::Secret;
use tenawa_tools::{BoxFuture, Caller};

/// How often a run asks the hand whether the session is still in sight.
pub const WATCH_EVERY: Duration = Duration::from_secs(2);

/// What the main computer ordered for a transfer in which this computer sends
/// a file ([`crate::wire::Order::FileSend`]).
#[derive(Debug, Clone, PartialEq)]
pub struct SendSpec {
    pub transfer: String,
    pub session: String,
    /// What [`Hand::look`] answered earlier.
    pub name: String,
    pub size: u64,
    pub mark: Value,
    /// How old the address is that the transfer was made for, in whole seconds, rounded down, by
    /// the main computer's clock. A second bound, not the judgement: the hand judges from the
    /// moment its own mark says it looked at the file, and from the earlier of that and this.
    pub age_s: u64,
    /// The time the transfer has left.
    pub left: Duration,
}

/// What the main computer ordered for a transfer in which this computer takes
/// a file ([`crate::wire::Order::FileTake`]).
#[derive(Debug, Clone, PartialEq)]
pub struct TakeSpec {
    pub transfer: String,
    pub session: String,
    /// What [`Hand::landing`] answered earlier.
    pub folder: String,
    pub mark: Value,
    /// The name the sender gave the file (the hand makes a safe name of it).
    pub name: String,
    /// The length the sender promised, when it promised one.
    pub declared: Option<u64>,
    /// How old the address is, in whole seconds, rounded down (a second bound, as for [`SendSpec`]).
    pub age_s: u64,
    pub left: Duration,
}

/// What a joined computer needs of whatever works on its disk. See the module
/// documentation.
pub trait Hand: Send + Sync {
    /// The file `path` below the start folder of the session `session`, as
    /// `caller` may see it (a session `caller` may not see is not found).
    fn look<'a>(
        &'a self,
        caller: &'a Caller,
        session: &'a str,
        path: &'a str,
    ) -> BoxFuture<'a, ToolResult<Looked>>;

    /// Where a file may be put for the session `session`, as `caller` may see
    /// it.
    fn landing<'a>(&'a self, caller: &'a Caller, session: &'a str) -> BoxFuture<'a, ToolResult<Landed>>;

    /// Open the file `order` is about, for sending. A file that is not the one
    /// that was looked at, or a session that is hidden now or ended hidden
    /// since the address was made, is refused.
    fn open_send<'a>(&'a self, order: &'a SendSpec) -> BoxFuture<'a, ToolResult<Box<dyn Sending>>>;

    /// Start a piece for the file `order` is about: nothing is under its name
    /// yet.
    fn start_take<'a>(&'a self, order: &'a TakeSpec) -> BoxFuture<'a, ToolResult<Box<dyn Taking>>>;

    /// Whether the session `session` is in sight, for the watch of a run:
    /// `age_s` is how old the address is that the transfer was made for, now
    /// (the age the order carried plus the time the run has run, rounded up), so
    /// that a session that is hidden now or ended hidden since the address was
    /// made is not in sight. (A session that was hidden and shown again is.)
    fn in_sight<'a>(&'a self, session: &'a str, age_s: u64) -> BoxFuture<'a, bool>;
}

/// A file that is open for sending.
pub trait Sending: Send {
    /// The next piece of the file, `None` at its end.
    fn next(&mut self) -> BoxFuture<'_, io::Result<Option<Bytes>>>;

    /// The file is not needed any more, however the run ended.
    fn close(self: Box<Self>) -> BoxFuture<'static, ()>;
}

/// A piece of a file that is being taken: bytes that are written but not under
/// their name yet.
pub trait Taking: Send {
    /// Write the next bytes of the file.
    fn write<'a>(&'a mut self, piece: &'a [u8]) -> BoxFuture<'a, io::Result<()>>;

    /// No more bytes come: close what was written.
    fn close(&mut self) -> BoxFuture<'_, io::Result<()>>;

    /// Put the file under its name (the name is asked for, and a session that
    /// went out of sight meanwhile refuses). Called only after the main
    /// computer said so. `put` consumes the piece, so the runner cannot remove
    /// it afterwards: **on every `Err` the hand has removed the piece itself.**
    fn put(self: Box<Self>) -> BoxFuture<'static, ToolResult<Saved>>;

    /// Remove the piece: the file is not to be had.
    fn remove(self: Box<Self>) -> BoxFuture<'static, ()>;
}

/// The words a joined computer says in its standing question, given whether it
/// has a hand attached.
pub(crate) fn words(hand_attached: bool) -> Vec<String> {
    if hand_attached { vec![FILES_WORD.to_string()] } else { Vec::new() }
}

fn broke() -> ToolError {
    ToolError::new(ErrorCode::Internal, "The stream of the transfer broke before it was whole.")
}

fn too_much() -> ToolError {
    ToolError::new(ErrorCode::Internal, "The stream of the transfer held more bytes than were declared.")
}

fn out_of_sight() -> ToolError {
    ToolError::new(ErrorCode::NotFound, "The session of the transfer is not in sight any more.")
}

fn timed_out() -> ToolError {
    ToolError::new(ErrorCode::Timeout, "The transfer did not end within its time.")
}

fn not_put() -> ToolError {
    ToolError::new(ErrorCode::Internal, "The main computer said that the file is not to be kept.")
}

fn disk() -> ToolError {
    ToolError::new(ErrorCode::Internal, "The file could not be written on this computer.")
}

/// What one run of a transfer works with.
pub(crate) struct Runner {
    pub(crate) hand: Arc<dyn Hand>,
    pub(crate) transport: Arc<dyn Transport>,
    pub(crate) key: Secret,
    /// How long a short message of the run may take.
    pub(crate) ask: Duration,
}

impl Runner {
    /// Wait while the session is in sight; when it is not, say so. `age_s` is
    /// the age of the address when the run began: the hand is told how old it
    /// is at each look.
    async fn watch(&self, session: &str, age_s: u64) -> ToolError {
        let began = tokio::time::Instant::now();
        loop {
            tokio::time::sleep(WATCH_EVERY).await;
            // Rounded up: the hand never judges from a moment later than the run's beginning.
            let age = age_s.saturating_add(began.elapsed().as_secs()).saturating_add(1);
            if !self.hand.in_sight(session, age).await {
                return out_of_sight();
            }
        }
    }

    /// Send the file as the stream of the transfer, until the main computer
    /// has it whole, the watch finds the session out of sight, the deadline
    /// passes or the stream breaks. The file is let go of in every case.
    pub(crate) async fn send(&self, spec: &SendSpec, mut source: Box<dyn Sending>) -> ToolResult<()> {
        let (sink, body) = pieces();
        let outcome = {
            let streaming = async {
                self.transport
                    .send_stream(&self.key, &spec.transfer, body, spec.left)
                    .await
                    .map_err(|_| broke())
            };
            // Only a file that cannot be read ends the run from this side.
            let feeding = async {
                match feed(&mut *source, sink).await {
                    Err(error) => error,
                    Ok(()) => std::future::pending().await,
                }
            };
            tokio::select! {
                biased;
                sent = streaming => sent,
                error = feeding => Err(error),
                error = self.watch(&spec.session, spec.age_s) => Err(error),
                () = tokio::time::sleep(spec.left) => Err(timed_out()),
            }
        };
        source.close().await;
        outcome
    }

    /// Take the stream of the transfer into the piece, until it ended and the
    /// main computer said whether the file is to be kept; then put it under
    /// its name, or remove the piece. The piece is removed in every case but
    /// one: the watch finds the session out of sight, the deadline passes, the
    /// stream breaks or holds more than was declared, or the main computer says
    /// "drop it".
    pub(crate) async fn take(&self, spec: &TakeSpec, mut taking: Box<dyn Taking>) -> ToolResult<Saved> {
        let outcome = {
            let working = self.pull(spec, &mut *taking);
            tokio::select! {
                biased;
                put = working => put,
                error = self.watch(&spec.session, spec.age_s) => Err(error),
                () = tokio::time::sleep(spec.left) => Err(timed_out()),
            }
        };
        match outcome {
            // Only now is the file asked to be put under its name.
            Ok(true) => taking.put().await,
            Ok(false) => {
                taking.remove().await;
                Err(not_put())
            }
            Err(error) => {
                taking.remove().await;
                Err(error)
            }
        }
    }

    /// The stream into the piece, and the end said to the main computer.
    /// Whether the file is to be put under its name.
    async fn pull(&self, spec: &TakeSpec, taking: &mut dyn Taking) -> ToolResult<bool> {
        let mut body =
            self.transport.take_stream(&self.key, &spec.transfer, spec.left).await.map_err(|_| broke())?;
        let most = spec.declared.unwrap_or(MAX_STREAM_BYTES).min(MAX_STREAM_BYTES);
        let mut total: u64 = 0;
        while let Some(piece) = body.next().await {
            let piece = piece.map_err(|_| broke())?;
            total += piece.len() as u64;
            if total > most {
                return Err(too_much());
            }
            taking.write(&piece).await.map_err(|_| disk())?;
        }
        taking.close().await.map_err(|_| disk())?;
        let ended = serde_json::to_value(Up::Ended { transfer: spec.transfer.clone(), bytes: total })
            .map_err(|_| {
                ToolError::new(ErrorCode::Internal, "The end of the transfer could not be written.")
            })?;
        let packet = Packet { key: Some(self.key.clone()), body: ended };
        let answer = self.transport.carry(packet, self.ask).await.map_err(|_| broke())?;
        match unwrap_answer(&answer) {
            Ok(Down::Verdict { put }) => Ok(put),
            Ok(_) => Err(ToolError::new(
                ErrorCode::Internal,
                "The main computer answered something else than was asked.",
            )),
            Err(error) => Err(error),
        }
    }
}

/// Put the pieces of the file into the stream; the stream ends with the file.
async fn feed(source: &mut dyn Sending, mut sink: PieceSink) -> ToolResult<()> {
    loop {
        match source.next().await {
            Ok(Some(piece)) => {
                if sink.send(piece).await.is_err() {
                    return Err(broke());
                }
            }
            Ok(None) => {
                sink.finish();
                return Ok(());
            }
            Err(error) => {
                sink.fail(error);
                return Err(ToolError::new(ErrorCode::Internal, "The file could not be read to its end."));
            }
        }
    }
}
