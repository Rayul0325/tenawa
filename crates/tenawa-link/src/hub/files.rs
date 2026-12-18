//! What the hub does for files: whether a joined computer can carry one, the
//! four orders about one, and the table of the transfers whose streams the
//! main computer's entrance takes.
//!
//! # A file on the line
//!
//! A file does not travel in a message (a message is at most
//! [`crate::wire::MAX_PACKET_BYTES`]). The opener of a transfer (the file
//! module of the main computer's program: `remote::files::far` for a download,
//! `remote::files::far_upload` for an upload) asks the joined computer with an order, and the file
//! goes as the stream of the transfer that the *joined computer* dials
//! ([`crate::Transport::send_stream`], [`crate::Transport::take_stream`]):
//!
//! - **a download** (the file is on the joined computer): [`Hub::open_download`]
//!   makes the transfer, [`Download::send`] orders the computer to open the
//!   file and send it, and [`Download::reader`] gives the [`Pieces`] of the
//!   stream when the computer dials it;
//! - **an upload** (the file is for the joined computer): [`Hub::open_upload`]
//!   makes the transfer, [`Upload::take`] orders the computer to take the
//!   stream, and [`Upload::writer`] gives the [`PieceSink`] of the stream when
//!   it dials it. When the body is closed on the joined side it says so
//!   ([`crate::wire::Up::Ended`]) and the hub asks whoever opened the transfer
//!   ([`EndAsker`]) whether to put the file under its name: the hub does not
//!   judge, it carries the question and the answer.
//!
//! # The transfer table
//!
//! A transfer has a fresh random number, made where no ticket and no link is
//! in reach ([`transfer_number`]): no ticket, and nothing made from one, is in
//! any message or request of the line. Its entry in the table is owned by the
//! handle that opener holds ([`Download`], [`Upload`]): when the handle is
//! dropped the entry is gone (the hub outlives a service that puts itself
//! together anew, the memory of the opener does not), and with it the
//! transfer's streams are cut. [`Hub::removed`] cuts every transfer of that
//! computer too.
//!
//! The entrance takes a stream only for a transfer that was ordered on the
//! computer that dials it and is open now, once ([`Hub::stream_for`]).

use super::{Heard, Hub, no_word, unavailable, unknown};
use crate::Seat;
use crate::stream::{Cut, PieceSink, Pieces, pieces};
use crate::wire::{Landed, Looked, Order, Saved, WireCaller};
use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;
use tenawa_core::{ErrorCode, ToolError, ToolResult};
use tenawa_tools::BoxFuture;
use tokio::sync::oneshot;
use tokio::time::Instant;

/// The most bytes one stream may hold: the largest file that is carried.
pub const MAX_STREAM_BYTES: u64 = 64 * 1024 * 1024;

/// Whether a joined computer can carry a file now, as far as the main
/// computer knows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FileCarry {
    /// It is not joined, or it is not there right now.
    OutOfReach,
    /// It is there, and has not asked since it said hello: it is not known
    /// what it can do.
    NotHeard,
    /// It is there, and did not say that it can carry files.
    NoWord,
    /// It is there, and said that it can.
    Yes,
}

/// Whoever opened an upload answers the end of it: the hub passes the byte
/// count that the joined computer says its body holds, and the answer back
/// (within the time of a short question, `Timing::ask`; no answer then is "drop
/// it"; and an end of a transfer whose stream was never taken, or whose time is
/// over, is not asked at all).
///
/// **A matching byte count is not enough to say yes.** When the main
/// computer's side of the stream breaks, is cut or runs out of time, the
/// answer body ends cleanly on the joined computer's side (the route cannot do
/// otherwise), and the joined computer says an end that holds exactly the bytes
/// that came before. Say yes only when the opener's own writer ended whole (all
/// that was meant to be sent, finished) and within the time of the transfer.
///
/// For whoever implements it (the file module of the main computer's program does,
/// in `remote::files::far_upload`):
/// 1. Record whether the writer ended whole **before** letting the
///    [`PieceSink`] go: finishing or dropping the sink is what ends the answer
///    body, and the end can be asked right after.
/// 2. The hub drops the future of [`EndAsker::ended`] at `Timing::ask`: what it
///    does must be safe to cut at any await.
/// 3. A yes is not the last word: the joined computer may have given the end up
///    meanwhile (its own deadline, its watch), so the answer of [`Upload::take`]
///    is the authority on whether a file exists.
pub trait EndAsker: Send + Sync {
    /// Whether the file that holds `bytes` bytes is to be put under its name.
    fn ended(&self, bytes: u64) -> BoxFuture<'_, bool>;
}

/// Which way the file goes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Direction {
    /// From the joined computer (its request carries the file).
    Download,
    /// To the joined computer (the answer carries the file).
    Upload,
}

/// What a stream's other half is, for whoever waits for the stream.
enum Arrival {
    Reader(Pieces),
    Writer(PieceSink),
}

/// One transfer of the table.
struct Entry {
    /// The joined computer it was ordered on.
    host: String,
    direction: Direction,
    /// When the transfer's time is over.
    until: Instant,
    /// How many bytes a stream into the main computer may hold.
    limit: u64,
    /// Where the other half of the stream goes when it is taken.
    arrival: Option<oneshot::Sender<Arrival>>,
    /// Who answers the end of an upload.
    asker: Option<Arc<dyn EndAsker>>,
    /// The halves of the stream that was taken.
    cuts: Vec<Arc<Cut>>,
}

impl Drop for Entry {
    /// An entry that is gone cuts what runs through it.
    fn drop(&mut self) {
        for cut in &self.cuts {
            cut.cut();
        }
    }
}

/// The transfers that are open now.
#[derive(Default)]
pub(super) struct Transfers {
    table: Mutex<HashMap<String, Entry>>,
}

impl Transfers {
    fn table(&self) -> MutexGuard<'_, HashMap<String, Entry>> {
        self.table.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The transfers of the computer `host` are over.
    pub(super) fn cut_those_of(&self, host: &str) {
        // (Dropped after the lock is let go: an entry cuts what runs through it.)
        let gone: Vec<Entry> = {
            let mut table = self.table();
            let ids: Vec<String> =
                table.iter().filter(|(_, entry)| entry.host == host).map(|(id, _)| id.clone()).collect();
            ids.iter().filter_map(|id| table.remove(id)).collect()
        };
        drop(gone);
    }

    fn remove(&self, id: &str) {
        let gone = self.table().remove(id);
        drop(gone);
    }

    /// How many transfers are open.
    pub(super) fn len(&self) -> usize {
        self.table().len()
    }
}

/// A fresh number for a transfer: 128 random bits. It is made from nothing but
/// the operating system's randomness: it takes no ticket and no link, so there
/// is nothing of either in it.
fn transfer_number() -> Result<String, ToolError> {
    const DIGITS: &[u8; 16] = b"0123456789abcdef";
    let mut bytes = [0u8; 16];
    getrandom::fill(&mut bytes).map_err(|_| {
        ToolError::new(ErrorCode::Internal, "The main computer could not make a number for the transfer.")
    })?;
    let mut number = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        number.push(char::from(DIGITS[usize::from(byte >> 4)]));
        number.push(char::from(DIGITS[usize::from(byte & 0x0f)]));
    }
    Ok(number)
}

/// The handle of an open transfer: the entry of the table lives as long as it.
struct Handle {
    hub: Hub,
    id: String,
    until: Instant,
    arrival: Mutex<Option<oneshot::Receiver<Arrival>>>,
}

impl Drop for Handle {
    fn drop(&mut self) {
        self.hub.inner.transfers.remove(&self.id);
    }
}

impl Handle {
    /// The time the transfer has left, in milliseconds.
    fn left_ms(&self) -> u64 {
        u64::try_from(self.until.saturating_duration_since(Instant::now()).as_millis()).unwrap_or(u64::MAX)
    }

    /// The other half of the stream, when the joined computer dials it, within
    /// `within`.
    async fn arrival(&self, within: Duration) -> Result<Arrival, ToolError> {
        let waiting = self.arrival.lock().unwrap_or_else(PoisonError::into_inner).take();
        let Some(waiting) = waiting else {
            return Err(ToolError::new(
                ErrorCode::Internal,
                "The stream of this transfer was asked for already.",
            ));
        };
        match tokio::time::timeout(within, waiting).await {
            Ok(Ok(arrived)) => Ok(arrived),
            // The entry went: the computer was removed, or the transfer let go.
            Ok(Err(_)) => Err(ToolError::new(
                ErrorCode::Timeout,
                "The transfer was cut before its stream came; what was asked of the computer may still happen.",
            )),
            Err(_) => Err(ToolError::new(
                ErrorCode::Timeout,
                "The computer did not open the stream of the transfer in time; what was asked of it may still happen.",
            )),
        }
    }
}

/// A download that was ordered on a joined computer: the file is on that
/// computer. Dropping it ends the transfer.
pub struct Download {
    handle: Handle,
    host: String,
}

impl std::fmt::Debug for Download {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.debug_struct("Download").field("host", &self.host).finish_non_exhaustive()
    }
}

/// An upload that was ordered on a joined computer: the file is for that
/// computer. Dropping it ends the transfer.
pub struct Upload {
    handle: Handle,
    host: String,
}

impl std::fmt::Debug for Upload {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.debug_struct("Upload").field("host", &self.host).finish_non_exhaustive()
    }
}

impl Download {
    /// The transfer's number (not a ticket and not made from one).
    pub fn number(&self) -> &str {
        &self.handle.id
    }

    /// Order the computer to open the file that [`Hub::file_look`] described
    /// and to send it as the stream of this transfer, within the time the
    /// transfer has left. `age_s` is how old the address is that the transfer
    /// was made for. `Ok` is "opened".
    ///
    /// `host_unavailable`: nothing was sent. `timeout`: it may have been
    /// handed over and carried out, and the stream may still come.
    pub async fn send(&self, session: &str, looked: &Looked, age_s: u64) -> ToolResult<()> {
        let order = Order::FileSend {
            transfer: self.handle.id.clone(),
            session: session.to_string(),
            name: looked.name.clone(),
            size: looked.size,
            mark: looked.mark.clone(),
            age_s,
            left_ms: self.handle.left_ms(),
        };
        let hub = &self.handle.hub;
        hub.order(&self.host, order, hub.inner.timing.ask, ErrorCode::Timeout).await.map(|_| ())
    }

    /// The pieces of the stream, when the computer dials it, within `within`.
    /// They end when the stream ends and break when it breaks; they never
    /// hold more bytes than were declared when the transfer was opened.
    /// `timeout` when no stream comes in time (or the transfer is cut first).
    pub async fn reader(&self, within: Duration) -> ToolResult<Pieces> {
        match self.handle.arrival(within).await? {
            Arrival::Reader(pieces) => Ok(pieces),
            Arrival::Writer(_) => {
                Err(ToolError::new(ErrorCode::Internal, "The stream of a download is not a writer."))
            }
        }
    }
}

impl Upload {
    /// The transfer's number (not a ticket and not made from one).
    pub fn number(&self) -> &str {
        &self.handle.id
    }

    /// Order the computer to take the stream of this transfer into the folder
    /// that [`Hub::file_landing`] named, under `name`, within the time the
    /// transfer has left. `declared` is the length the sender promised, when
    /// it promised one. The answer is the name the file was put under, where
    /// and how many bytes, and it comes when the transfer is over, not when
    /// the order was taken.
    ///
    /// `host_unavailable`: nothing was sent. `timeout`: it may have been
    /// handed over and carried out, and the file may be there.
    pub async fn take(
        &self,
        session: &str,
        landed: &Landed,
        name: &str,
        declared: Option<u64>,
        age_s: u64,
    ) -> ToolResult<Saved> {
        let left_ms = self.handle.left_ms();
        let order = Order::FileTake {
            transfer: self.handle.id.clone(),
            session: session.to_string(),
            folder: landed.folder.clone(),
            mark: landed.mark.clone(),
            name: name.to_string(),
            declared,
            age_s,
            left_ms,
        };
        let hub = &self.handle.hub;
        let limit = Duration::from_millis(left_ms) + hub.inner.timing.ask;
        let saved = hub.order(&self.host, order, limit, ErrorCode::Timeout).await?;
        serde_json::from_value(saved).map_err(|_| {
            ToolError::new(
                ErrorCode::Internal,
                "The computer answered with a saved file nobody can read; the file may be there.",
            )
        })
    }

    /// The sink of the stream, when the computer dials it, within `within`.
    /// What is put into it goes to the computer; it holds at most
    /// [`MAX_STREAM_BYTES`]. `timeout` when no stream comes in time (or the
    /// transfer is cut first).
    pub async fn writer(&self, within: Duration) -> ToolResult<PieceSink> {
        match self.handle.arrival(within).await? {
            Arrival::Writer(sink) => Ok(sink),
            Arrival::Reader(_) => {
                Err(ToolError::new(ErrorCode::Internal, "The stream of an upload is not a reader."))
            }
        }
    }
}

impl Hub {
    /// Whether the joined computer `host` can carry a file now: out of reach,
    /// not heard since it said hello, heard without the word, or yes. This is
    /// what a tool asks before it makes anything for a file of a joined
    /// computer.
    pub fn can_carry_files(&self, host: &str) -> FileCarry {
        let members = self.members();
        let Some(member) = members.get(host) else { return FileCarry::OutOfReach };
        if !self.connected(member) {
            return FileCarry::OutOfReach;
        }
        match member.can {
            Heard::Nothing => FileCarry::NotHeard,
            Heard::NoWord => FileCarry::NoWord,
            Heard::Word => FileCarry::Yes,
        }
    }

    /// What `host` is told when it cannot carry a file: nothing was sent.
    fn cannot_carry(&self, host: &str) -> Option<ToolError> {
        match self.can_carry_files(host) {
            FileCarry::Yes => None,
            FileCarry::NoWord => Some(no_word()),
            FileCarry::NotHeard => Some(unavailable(host)),
            FileCarry::OutOfReach => Some(if self.member_hosts().iter().any(|known| known == host) {
                unavailable(host)
            } else {
                unknown(host)
            }),
        }
    }

    /// Look at the file `path` below the start folder of the session `session`
    /// of the joined computer `host`, as `caller` may: name, size, and a mark
    /// only that computer reads. Reads nothing that changes anything, so what
    /// does not come back in time is `host_unavailable`.
    pub async fn file_look(
        &self,
        host: &str,
        caller: WireCaller,
        session: &str,
        path: &str,
    ) -> ToolResult<Looked> {
        let order = Order::FileLook { caller, session: session.to_string(), path: path.to_string() };
        let said = self.order(host, order, self.inner.timing.ask, ErrorCode::HostUnavailable).await?;
        serde_json::from_value(said).map_err(|_| unreadable(host, "a file"))
    }

    /// The folder that the joined computer `host` would put a file in for the
    /// session `session`, as `caller` may: the folder as text and a mark only
    /// that computer reads. Like [`Hub::file_look`] it changes nothing.
    pub async fn file_landing(&self, host: &str, caller: WireCaller, session: &str) -> ToolResult<Landed> {
        let order = Order::FileLanding { caller, session: session.to_string() };
        let said = self.order(host, order, self.inner.timing.ask, ErrorCode::HostUnavailable).await?;
        serde_json::from_value(said).map_err(|_| unreadable(host, "a folder"))
    }

    /// Open the transfer of a file that is on the joined computer `host`.
    /// `declared` is how many bytes its stream may hold at most, `time` how
    /// long the whole transfer may take. Nothing is sent: `host_unavailable`
    /// when the computer is out of reach or not heard yet, `unsupported` when
    /// it did not say that it can carry files.
    pub fn open_download(&self, host: &str, declared: u64, time: Duration) -> ToolResult<Download> {
        let handle = self.open(host, Direction::Download, declared.min(MAX_STREAM_BYTES), time, None)?;
        Ok(Download { handle, host: host.to_string() })
    }

    /// Open the transfer of a file for the joined computer `host`, with whoever
    /// answers its end. Nothing is sent: see [`Hub::open_download`].
    pub fn open_upload(&self, host: &str, time: Duration, asker: Arc<dyn EndAsker>) -> ToolResult<Upload> {
        let handle = self.open(host, Direction::Upload, MAX_STREAM_BYTES, time, Some(asker))?;
        Ok(Upload { handle, host: host.to_string() })
    }

    /// How many transfers are open (for the owner's checks).
    pub fn open_transfers(&self) -> usize {
        self.inner.transfers.len()
    }

    fn open(
        &self,
        host: &str,
        direction: Direction,
        limit: u64,
        time: Duration,
        asker: Option<Arc<dyn EndAsker>>,
    ) -> ToolResult<Handle> {
        if let Some(refusal) = self.cannot_carry(host) {
            return Err(refusal);
        }
        let id = transfer_number()?;
        let until = Instant::now() + time;
        let (sender, receiver) = oneshot::channel();
        let entry = Entry {
            host: host.to_string(),
            direction,
            until,
            limit,
            arrival: Some(sender),
            asker,
            cuts: Vec::new(),
        };
        self.inner.transfers.table().insert(id.clone(), entry);
        Ok(Handle { hub: self.clone(), id, until, arrival: Mutex::new(Some(receiver)) })
    }

    /// The seat of the stream that the joined computer `host` dials for the
    /// transfer `transfer`: only for a transfer that was ordered on that
    /// computer and is open now, once. `not_found` otherwise, however it is
    /// otherwise (they are not told apart).
    pub(super) fn stream_for(&self, host: &str, transfer: &str) -> ToolResult<Seat> {
        let missing =
            || ToolError::new(ErrorCode::NotFound, "There is no such transfer open for this computer.");
        let mut table = self.inner.transfers.table();
        let entry = table.get_mut(transfer).filter(|entry| entry.host == host).ok_or_else(missing)?;
        if Instant::now() >= entry.until {
            return Err(missing());
        }
        // Once: what the opener waits on is given to the first stream and to no other.
        let arrival = entry.arrival.take().ok_or_else(missing)?;
        let (into, out_of) = pieces();
        let (cut_in, cut_out) = (Cut::new(), Cut::new());
        let (sink, pieces) = (into.bounded(entry.limit, cut_in.clone()), out_of.cut_with(cut_out.clone()));
        entry.cuts = vec![cut_in, cut_out];
        let until = entry.until;
        let (arrived, seat) = match entry.direction {
            Direction::Download => (Arrival::Reader(pieces), Seat::Receive { sink, until }),
            // The joined computer reads what the opener writes.
            Direction::Upload => (Arrival::Writer(sink), Seat::Give { pieces, until }),
        };
        // Nobody waits for it any more (the opener let go): the entry goes with its handle.
        arrival.send(arrived).map_err(|_| missing())?;
        Ok(seat)
    }

    /// The end of the upload `transfer`, said by `host`: whether the file that
    /// holds `bytes` bytes is to be put under its name. Only when whoever
    /// opened the transfer says so, once. Nobody to ask (the entry is gone, it
    /// is another computer's, it was asked already): it is to be dropped.
    pub(super) async fn ended(&self, host: &str, transfer: &str, bytes: u64) -> bool {
        let asker = {
            let mut table = self.inner.transfers.table();
            table
                .get_mut(transfer)
                .filter(|entry| entry.host == host)
                // Structurally nothing to put: no stream was ever taken for the transfer, or its time
                // is over. (Whoever opened it is not asked.)
                .filter(|entry| entry.arrival.is_none() && Instant::now() < entry.until)
                .and_then(|entry| entry.asker.take())
        };
        match asker {
            // An asker that gives no answer within the time of a short question has said no: the joined
            // computer gave the end up at that time (and removed the piece) anyway.
            Some(asker) => {
                tokio::time::timeout(self.inner.timing.ask, asker.ended(bytes)).await.unwrap_or(false)
            }
            None => false,
        }
    }
}

/// What a computer answered that nobody can read, for a read-only question.
fn unreadable(host: &str, what: &str) -> ToolError {
    ToolError::new(
        ErrorCode::HostUnavailable,
        format!("The computer \"{host}\" answered with {what} nobody can read."),
    )
}
