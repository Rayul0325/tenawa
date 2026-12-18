//! File links: the one-time addresses by which a browser fetches one file of
//! a session's folder, or puts one file into it.
//!
//! # What a link is
//!
//! A chat app's `full` connection calls the tool `file_link`. With the action
//! `download`, a session and a path, the answer is an address below the
//! outside address (`/file?ticket=<32 hexadecimal characters>`): whoever
//! holds it can fetch that one file once within [`FILE_LINK_LIFE_S`]
//! seconds. With the action `upload` and a session, the answer is such an
//! address too, and whoever holds it can put one file into the folder
//! `tenawa-received` of the folder the session was started in, once. The
//! answer also holds a `request`, a second random value that opens nothing at
//! the entrance: the app asks the action `status` with it what became of the
//! upload. **The address is its own key**: nothing else is asked at the
//! entrance. Opening it (`GET`) shows a page and uses nothing up (a chat app
//! or a browser may open an address in advance): for a download the file's
//! name and size and one button, which sends the file as a stream (`POST`);
//! for an upload a place to choose a file and a script that sends it
//! (`PUT`). A `POST` on an upload link and a `PUT` on a download link open
//! nothing.
//!
//! # What is kept, and where
//!
//! [`FileLinks`] is the memory of the links, in memory only: it is made once
//! when the service is put together and handed to the tool and to the
//! entrance ([`super::Remote`]), and dies with the service as a waiting
//! login does. Of a ticket only its SHA-256 is kept ([`secret::form_of`]).
//! The registry reads no clock: every moment is passed in.
//!
//! A link goes through these states, and the move from waiting to claimed
//! is made under the lock, in the same step that finds the link waiting (and
//! of the right direction): of two requests that come at the same moment,
//! one gets the file, or one puts its file in.
//!
//! ```text
//! waiting --POST/PUT--> claimed --last piece handed over, or put in place--> done
//!                          \---------cut, refused, too slow--> failed
//! ```
//!
//! Every request for a link that is claimed, done, failed, expired or
//! unknown is answered by the same page.
//!
//! The record of a download link is forgotten when its time is over (a link
//! being used stays until its transfer ends). The record of an upload link is
//! kept [`RESULT_KEPT_S`] seconds longer: after its end (the end of its
//! transfer, or of its time when nobody used it), so that the app that made it
//! can still ask `status`. Such records, kept only for their result, do not
//! count toward the [`MAX_FILE_LINKS`] links alive, and at most
//! [`MAX_RESULTS`] of them are kept: the oldest is forgotten first.
//!
//! # One transfer, one end
//!
//! From the moment a link is claimed there is one [`Transfer`], shared by
//! the request that pressed, the body of the answer (or, for an upload, the
//! request itself, which reads the body), and a task of its own. It holds the
//! transfer place and what the end does (the link is marked, the one line is
//! written to the log), and it ends exactly once, by whichever of these comes
//! first: the last piece was handed over, or the file was put in place under
//! its name (done); the body was dropped, or the file gave out or could not
//! be read, or a body of an upload ended with nothing, passed
//! [`MAX_FILE_BYTES`] or could not be written (failed); the request was
//! dropped, or refused, before a body existed (failed: no path leaves a link
//! claimed); [`TRANSFER_TIME`] passed since the claim, whether or not anybody
//! reads the body or sends one (failed); the watch, which asks every
//! [`WATCH_EVERY`] whether the link is still kept, its session is not out of
//! sight, and the connection that made it is still admitted (the question an
//! open tool call is asked: `server::still_admitted`; failed). The place is
//! free at the end, also while the connection still stands, and the body of a
//! download ends its answer short at its next look; the request of an upload
//! stops reading the body as soon as the transfer has ended.
//!
//! # What is looked at again at every use
//!
//! A hidden session does not exist for an outside caller, and neither does
//! its file, nor its folder: at the making ([`FileLink`] asks for the session
//! as an outside caller does, and again after the engine was asked for its
//! start folder), at every `GET`, `POST` and `PUT` ([`out_of_sight`]) and when
//! `status` is asked. A file that is fetched is opened without trusting its
//! name any more: it must still be the file the link was made for
//! ([`Source::is`]).
//!
//! # What an upload does with the disk
//!
//! The folder `tenawa-received` of the session's start folder is looked at
//! when the link is made (a link or a file by that name refuses the link),
//! and is created (mode 0700) when a file begins to arrive, unless it is
//! there; when it is there its mode is left alone. It is opened as a folder
//! without following a link, and everything after that is done inside that
//! handle, so that swapping the folder for a link under way changes nothing
//! ([`Piece`]). The bytes go into `.part-<random>` in it (created
//! exclusively, mode 0600) and are put under their name at the end: the
//! time of the end, a dash and the cleaned name the sender gave
//! ([`saved_name`]); the name is reserved by creating it exclusively and the
//! piece is renamed over the reserved file, so that no file is ever
//! replaced. When the transfer fails the piece is removed; when the service
//! dies under way it stays (nothing sweeps a folder of the owner's).
//!
//! None of this runs on a thread of the runtime that runs the service: the
//! making of the folder and the piece, every write of a piece
//! (`tokio::fs::File`), the putting under the name and the removal of a piece
//! are done in the blocking pool, and the request awaits them, so that a
//! folder on a disk that hangs cannot hold the threads the alerts and every
//! other answer need (it holds a thread of the pool until the disk answers;
//! while the file is being written the transfer still ends at its time).
//! From the last byte on the end is taken out of the transfer first
//! ([`Transfer::take_end`]: the clock, the watch and the drop of the request
//! find it ended and do nothing, so a last step on a disk that does not
//! answer holds its place and leaves the link `receiving` until the disk
//! answers), and one blocking step that owns the end and the piece
//! ([`last_step`]) asks again whether the transfer is wanted, puts the file
//! under its name and does the ending. No file enters the folder of a session
//! that is out of sight, but for one instant: a hide between that last
//! question and the rename is not seen. A blocking closure is not cancelled
//! when the request that awaits it is dropped, so no path between the last
//! byte and the ending leaves the link claimed, the place taken or a piece on
//! the disk, and no disk operation happens under the transfer's lock.
//!
//! # Sessions on joined computers
//!
//! A session that lives on a joined computer is served by a path beside this
//! one (`far.rs` for a download, `far_upload.rs` for an upload), and the hand
//! that works on that computer's disk is `hand.rs`. A link for such a session
//! holds what that computer answered and no path of this computer's disk; the
//! file passes through this computer's memory and never its disk, and an
//! uploaded file is saved on the computer the session lives on, under the time of
//! that computer's clock.

use super::address::{Addresses, FILE_PATH};
#[cfg(unix)]
use super::limits::MAX_SAME_NAME;
use super::limits::{
    FILE_LINK_LIFE_S, MAX_FILE_BYTES, MAX_FILE_LINKS, MAX_RESULTS, MAX_TRANSFERS, MAX_UPLOAD_NAME_BYTES,
    MAX_UPLOAD_NAME_CHARS, RESULT_KEPT_S, TRANSFER_TIME, WATCH_EVERY,
};
use super::{Remote, page, secret};
use crate::lang::Lang;
use bytes::Bytes;
use http_body_util::BodyExt;
use hyper::body::{Body, Frame, SizeHint};
#[cfg(unix)]
use rustix::fd::OwnedFd;
#[cfg(unix)]
use rustix::fs::{AtFlags, Mode, OFlags};
#[cfg(unix)]
use rustix::io::Errno;
use serde_json::json;
use std::convert::Infallible;
use std::net::SocketAddr;
#[cfg(unix)]
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::task::{Context, Poll, Waker};
use tenawa_core::{ErrorCode, ToolError, ToolResult};
use tenawa_engine::EngineExt;
use tenawa_store::Settings;
use tenawa_store::chrono::{DateTime, TimeDelta, Utc};
use tenawa_tools::{
    BoxFuture, Call, Finished, FoundSession, Input, InputSpec, Kind, SharedTool, Tool, ToolContext, rfc3339,
};
use tokio::io::{AsyncRead, AsyncWrite, AsyncWriteExt, ReadBuf};
use tokio::sync::{OwnedSemaphorePermit, Semaphore, watch};

mod far;
mod far_upload;
mod hand;

pub use far::{FarDownload, FarFile, page, press};
pub use far_upload::{FarLanding, get, put};
pub use hand::FileHand;

/// How many bytes of a file are read for one piece of the answer.
const CHUNK: usize = 64 * 1024;

#[cfg(test)]
thread_local! {
    /// Something a test lets happen once inside [`FileLinks::claim`], between
    /// its look at the link and its change of the link's state.
    static BETWEEN_THE_LOOK_AND_THE_CHANGE: std::cell::RefCell<Option<Box<dyn FnOnce()>>> =
        const { std::cell::RefCell::new(None) };
}

#[cfg(test)]
/// Something a test lets happen once at the end of the transfer of a link
/// (by the form of its ticket), at the moment the registry is told how it
/// came out, before the record is changed: what the disk looks like then.
static AT_THE_END_OF: std::sync::LazyLock<Mutex<std::collections::HashMap<String, TestHook>>> =
    std::sync::LazyLock::new(|| Mutex::new(std::collections::HashMap::new()));

#[cfg(test)]
type TestHook = Box<dyn FnOnce() + Send>;

/// The longest `path` a caller may give, in characters.
const MAX_PATH_CHARS: usize = 4096;
/// The longest session id a caller may give, in characters.
const MAX_ID_CHARS: usize = 200;
/// The longest `request` a caller may give, in characters (a request this
/// program made is 32).
const MAX_REQUEST_CHARS: usize = 200;

/// The actions of the tool.
const ACTIONS: &[&str] = &["download", "upload", "status"];

/// What the name of a piece of an upload that is being written begins with:
/// `.part-` and a random part.
#[cfg(unix)]
const PIECE_PREFIX: &str = ".part-";

/// The name an upload is saved under when the name that came with it has
/// nothing left to show after it is cleaned, is missing, or cannot be read.
const NAMELESS_UPLOAD: &str = "upload";

/// The folder of a session's start folder that received files go into.
fn received_folder_name() -> String {
    format!("{}-received", tenawa_core::names::PROGRAM)
}

// ---- the file a link is for ----

/// A file as it was when its link was made: where it is (the canonical
/// path), and what it was (device, inode, size and time of last change), so
/// that a file put in its place later is not sent.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Source {
    path: PathBuf,
    device: u64,
    inode: u64,
    size: u64,
    changed_s: i64,
    changed_ns: i64,
}

impl Source {
    #[cfg(unix)]
    fn of(path: PathBuf, meta: &std::fs::Metadata) -> Source {
        Source {
            path,
            device: meta.dev(),
            inode: meta.ino(),
            size: meta.len(),
            changed_s: meta.mtime(),
            changed_ns: meta.mtime_nsec(),
        }
    }

    /// Whether `meta` is of the file this was made from.
    #[cfg(unix)]
    fn is(&self, meta: &std::fs::Metadata) -> bool {
        meta.dev() == self.device
            && meta.ino() == self.inode
            && meta.len() == self.size
            && meta.mtime() == self.changed_s
            && meta.mtime_nsec() == self.changed_ns
    }

    /// The file's name, as a person is told it.
    pub fn name(&self) -> String {
        self.path.file_name().map_or_else(String::new, |name| name.to_string_lossy().into_owned())
    }

    /// The file's size in bytes, as it was when the link was made.
    pub fn size(&self) -> u64 {
        self.size
    }

    /// Open the file for a transfer. It is refused (`None`) unless it is
    /// still the file the link was made for: what is at the path must be a
    /// regular file (not a symbolic link: the canonical path made at the
    /// making holds none, so one that is there now was put there since; not a
    /// folder; not a pipe, which would be waited on for ever when opened),
    /// and what is opened must have the device, inode, size and time of last
    /// change it had.
    ///
    /// (The standard library cannot open without following a final
    /// symbolic link. A link put in the place of the file between the look
    /// and the open is caught by the comparison after the open: it leads to
    /// another file, or to the same one, which is then the file that was
    /// meant.)
    #[cfg(unix)]
    fn open_same(&self) -> Option<std::fs::File> {
        if !std::fs::symlink_metadata(&self.path).ok()?.file_type().is_file() {
            return None;
        }
        let file = std::fs::File::open(&self.path).ok()?;
        self.is(&file.metadata().ok()?).then_some(file)
    }
}

impl Source {
    /// Windows: no link is made for a file of this computer yet (see
    /// [`resolve`]), so no file is ever opened for one.
    #[cfg(windows)]
    fn open_same(&self) -> Option<std::fs::File> {
        None
    }
}

/// What a link is for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LinkKind {
    /// One file is sent.
    Download(Source),
    /// One file is sent that is on another computer, a joined one. It holds
    /// no path of this computer's disk and nothing that a function of this
    /// computer's disk takes: only what that computer answered when the link
    /// was made ([`FarFile`]).
    Far(FarFile),
    /// One file is received into this folder: the canonical start folder of
    /// the session and `tenawa-received` (which need not be there yet).
    Upload { folder: PathBuf },
    /// One file is received into a folder on another computer, a joined one. It
    /// holds no path of this computer's disk and nothing that a function of this
    /// computer's disk takes: only what that computer answered when the link was
    /// made ([`FarLanding`]).
    FarUpload(FarLanding),
}

/// Which way a transfer goes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Direction {
    /// A file goes out (`POST`).
    Download,
    /// A file comes in (`PUT`).
    Upload,
}

impl Direction {
    /// The word the service log and the tool use for it.
    fn word(self) -> &'static str {
        match self {
            Direction::Download => "download",
            Direction::Upload => "upload",
        }
    }
}

impl LinkKind {
    /// Which way a transfer of this link goes.
    pub fn direction(&self) -> Direction {
        match self {
            LinkKind::Download(_) | LinkKind::Far(_) => Direction::Download,
            LinkKind::Upload { .. } | LinkKind::FarUpload(_) => Direction::Upload,
        }
    }
}

/// What a file that was put in place came to: what `status` tells.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Received {
    /// The full path of the file.
    pub path: PathBuf,
    /// Its name: the time and the cleaned name.
    pub name: String,
    /// How many bytes it holds.
    pub bytes: u64,
}

/// How a transfer ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum End {
    /// The last byte of a download was handed over.
    Whole,
    /// The file of an upload was put in place.
    Received(Received),
    /// Cut, refused, too slow, or given out.
    Failed,
}

// ---- the memory ----

/// Where a link is in its life.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum State {
    /// Nobody has pressed the button, or sent a file.
    Waiting,
    /// A request took it: the file is being sent or received (or was refused).
    Claimed,
    /// The last byte was handed to the connection, or the received file was
    /// put in place.
    Done,
    /// The transfer was cut, refused or too slow.
    Failed,
}

#[derive(Debug)]
struct Link {
    /// The SHA-256 of the ticket.
    form: String,
    kind: LinkKind,
    /// The address of the session on this computer.
    session: String,
    /// The id of the connection that made it.
    maker: String,
    /// What `status` is asked with: only an upload link has one.
    request: Option<String>,
    ends_at: DateTime<Utc>,
    state: State,
    /// When its transfer ended, once it has.
    ended_at: Option<DateTime<Utc>>,
    /// What an upload that was received came to.
    received: Option<Received>,
}

impl Link {
    /// Whether it still counts as one of the links alive at `now`.
    fn alive(&self, now: DateTime<Utc>) -> bool {
        match self.state {
            State::Waiting => self.ends_at > now,
            State::Claimed => true,
            State::Done | State::Failed => false,
        }
    }

    /// What `status` tells of it at `now`.
    fn status_at(&self, now: DateTime<Utc>) -> Status {
        let state = match self.state {
            State::Waiting if self.ends_at > now => "waiting",
            State::Waiting => "expired",
            State::Claimed => "receiving",
            State::Done => "received",
            State::Failed => "failed",
        };
        Status {
            state,
            session: self.session.clone(),
            made_at: self.made_at(),
            received: self.received.clone(),
        }
    }

    /// When it was made.
    fn made_at(&self) -> DateTime<Utc> {
        self.ends_at - TimeDelta::seconds(FILE_LINK_LIFE_S)
    }

    /// When it was over at `now`: its transfer ended, or its time passed
    /// unused. `None` while it waits in time or is being used.
    fn over_at(&self, now: DateTime<Utc>) -> Option<DateTime<Utc>> {
        match self.state {
            State::Waiting => (self.ends_at <= now).then_some(self.ends_at),
            State::Claimed => None,
            State::Done | State::Failed => Some(self.ended_at.unwrap_or(self.ends_at)),
        }
    }

    /// Whether it is kept only for its result at `now`: an upload link that
    /// is over.
    fn is_result(&self, now: DateTime<Utc>) -> bool {
        matches!(self.kind, LinkKind::Upload { .. } | LinkKind::FarUpload(_)) && self.over_at(now).is_some()
    }

    /// Whether the memory still keeps it at `now`. A link being used is kept
    /// until its transfer ends. A download link is kept until its time is
    /// over. An upload link is kept [`RESULT_KEPT_S`] seconds after it is over.
    fn kept_at(&self, now: DateTime<Utc>) -> bool {
        match (&self.kind, self.state) {
            (_, State::Claimed) => true,
            (LinkKind::Download(_) | LinkKind::Far(_), _) => self.ends_at > now,
            (LinkKind::Upload { .. } | LinkKind::FarUpload(_), _) => {
                self.over_at(now).is_none_or(|over| over + TimeDelta::seconds(RESULT_KEPT_S) > now)
            }
        }
    }
}

/// The links alive are as many as may be.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Full {
    /// When the next one may be made, at the earliest.
    pub retry_after_s: u64,
}

/// What a request finds behind an address.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Found {
    pub kind: LinkKind,
    /// The address of the session on this computer.
    pub session: String,
    /// When the link was made.
    pub made_at: DateTime<Utc>,
    /// The id of the connection that made it.
    pub maker: String,
}

/// What `status` finds behind a `request`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Status {
    /// `waiting`, `receiving`, `received`, `failed` or `expired`.
    pub state: &'static str,
    /// The address of the session on this computer.
    pub session: String,
    /// When the link was made.
    pub made_at: DateTime<Utc>,
    /// What came in, when something did.
    pub received: Option<Received>,
}

struct Shared {
    links: Mutex<Vec<Link>>,
    /// Where the entrance listens, once it does (what [`super::Remote`]
    /// knows; the settings alone cannot say).
    bound: Mutex<Option<SocketAddr>>,
    slots: Arc<Semaphore>,
    /// The hub of the joined computers, on the main computer: what the files
    /// of a session on a joined computer go through. Set once, when the
    /// service is put together.
    hub: std::sync::OnceLock<tenawa_link::Hub>,
}

/// The memory of the file links of one service. Cheap to clone.
#[derive(Clone)]
pub struct FileLinks {
    shared: Arc<Shared>,
}

impl std::fmt::Debug for FileLinks {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.debug_struct("FileLinks").finish_non_exhaustive()
    }
}

impl Default for FileLinks {
    fn default() -> FileLinks {
        FileLinks::new()
    }
}

/// Forget the oldest of the records that are kept only for their result
/// while more than [`MAX_RESULTS`] are.
fn trim_results(links: &mut Vec<Link>, now: DateTime<Utc>) {
    let mut results: Vec<(DateTime<Utc>, usize)> = links
        .iter()
        .enumerate()
        .filter(|(_, link)| link.is_result(now))
        .filter_map(|(index, link)| link.over_at(now).map(|over| (over, index)))
        .collect();
    if results.len() <= MAX_RESULTS {
        return;
    }
    results.sort();
    let mut oldest: Vec<usize> =
        results[..results.len() - MAX_RESULTS].iter().map(|(_, index)| *index).collect();
    oldest.sort_unstable_by(|left, right| right.cmp(left));
    for index in oldest {
        links.remove(index);
    }
}

impl FileLinks {
    /// An empty memory that knows no entrance.
    pub fn new() -> FileLinks {
        FileLinks {
            shared: Arc::new(Shared {
                links: Mutex::new(Vec::new()),
                bound: Mutex::new(None),
                slots: Arc::new(Semaphore::new(MAX_TRANSFERS)),
                hub: std::sync::OnceLock::new(),
            }),
        }
    }

    fn links(&self) -> std::sync::MutexGuard<'_, Vec<Link>> {
        self.shared.links.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Where the entrance listens: told by [`super::Remote`] whenever that
    /// changes.
    pub(crate) fn set_bound(&self, bound: Option<SocketAddr>) {
        *self.shared.bound.lock().unwrap_or_else(PoisonError::into_inner) = bound;
    }

    /// Where the entrance listens now; `None` while it does not.
    pub fn bound(&self) -> Option<SocketAddr> {
        *self.shared.bound.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Let the files of the sessions on joined computers go through `hub`
    /// (the main computer's, which is the only one that has one). Without
    /// it, a session on another computer gets no link.
    pub fn set_hub(&self, hub: tenawa_link::Hub) {
        let _ = self.shared.hub.set(hub);
    }

    /// The hub of the joined computers, when this computer has one.
    pub fn hub(&self) -> Option<&tenawa_link::Hub> {
        self.shared.hub.get()
    }

    /// Keep a new link, alive until [`FILE_LINK_LIFE_S`] seconds after
    /// `now`: returns when that is. `form` is the SHA-256 of its ticket,
    /// `maker` the id of the connection that asked, `session` the address of
    /// the session on this computer. `Err` when [`MAX_FILE_LINKS`] are alive.
    pub fn make(
        &self,
        form: String,
        maker: &str,
        session: &str,
        kind: LinkKind,
        now: DateTime<Utc>,
    ) -> Result<DateTime<Utc>, Full> {
        self.push(form, None, maker, session, kind, now)
    }

    /// [`FileLinks::make`] for an upload link into `folder`, which `status`
    /// finds by `request`.
    pub fn make_upload(
        &self,
        form: String,
        request: String,
        maker: &str,
        session: &str,
        folder: PathBuf,
        now: DateTime<Utc>,
    ) -> Result<DateTime<Utc>, Full> {
        self.push(form, Some(request), maker, session, LinkKind::Upload { folder }, now)
    }

    fn push(
        &self,
        form: String,
        request: Option<String>,
        maker: &str,
        session: &str,
        kind: LinkKind,
        now: DateTime<Utc>,
    ) -> Result<DateTime<Utc>, Full> {
        let mut links = self.links();
        let alive: Vec<&Link> = links.iter().filter(|link| link.alive(now)).collect();
        if alive.len() >= MAX_FILE_LINKS {
            let soonest = alive.iter().map(|link| link.ends_at).min().unwrap_or(now);
            let wait = soonest.signed_duration_since(now).num_seconds();
            return Err(Full { retry_after_s: u64::try_from(wait).unwrap_or(0).max(1) });
        }
        let ends_at = now + TimeDelta::seconds(FILE_LINK_LIFE_S);
        links.push(Link {
            form,
            kind,
            session: session.to_string(),
            maker: maker.to_string(),
            request,
            ends_at,
            state: State::Waiting,
            ended_at: None,
            received: None,
        });
        trim_results(&mut links, now);
        Ok(ends_at)
    }

    /// What `form` leads to while its link waits and has not run out: for a
    /// page. Nothing is used up.
    pub fn peek(&self, form: &str, now: DateTime<Utc>) -> Option<Found> {
        let links = self.links();
        let link = links.iter().find(|link| link.form == form)?;
        (link.state == State::Waiting && link.ends_at > now).then(|| found(link))
    }

    /// Take the link `form` for a transfer in `direction`, once: it must be
    /// of that direction, waiting, and not have run out. A link of the other
    /// direction is left as it is. The check and the change of state are one
    /// step under the lock, so that of two requests at the same moment one
    /// finds it waiting.
    pub fn claim(&self, form: &str, now: DateTime<Utc>, direction: Direction) -> Option<Found> {
        let mut links = self.links();
        let link = links.iter_mut().find(|link| link.form == form)?;
        if link.kind.direction() != direction {
            return None;
        }
        if link.state != State::Waiting || link.ends_at <= now {
            return None;
        }
        #[cfg(test)]
        if let Some(meanwhile) = BETWEEN_THE_LOOK_AND_THE_CHANGE.with(|hook| hook.borrow_mut().take()) {
            meanwhile();
        }
        link.state = State::Claimed;
        Some(found(link))
    }

    /// The transfer of a claimed link is over at `now`: it came to `end`. A
    /// link that is not claimed is left as it is.
    pub fn finish(&self, form: &str, end: End, now: DateTime<Utc>) {
        #[cfg(test)]
        if let Some(hook) = AT_THE_END_OF.lock().unwrap_or_else(PoisonError::into_inner).remove(form) {
            hook();
        }
        let mut links = self.links();
        if let Some(link) = links.iter_mut().find(|link| link.form == form && link.state == State::Claimed) {
            link.ended_at = Some(now);
            match end {
                End::Whole => link.state = State::Done,
                End::Received(received) => {
                    link.state = State::Done;
                    link.received = Some(received);
                }
                End::Failed => link.state = State::Failed,
            }
        }
        trim_results(&mut links, now);
    }

    /// What became of the upload `request` that the connection `maker`
    /// made; `None` when there is no such upload, or another connection made
    /// it.
    pub fn status(&self, request: &str, maker: &str, now: DateTime<Utc>) -> Option<Status> {
        let links = self.links();
        let link =
            links.iter().find(|link| link.request.as_deref() == Some(request) && link.maker == maker)?;
        Some(link.status_at(now))
    }

    /// The connection `id` is revoked or removed: what it made is no longer
    /// served, and what became of its uploads is no longer told.
    pub fn connection_gone(&self, id: &str) {
        self.links().retain(|link| link.maker != id);
    }

    /// Whether a link of this form is still kept: it is not once the
    /// connection that made it is revoked or removed, or the sweep forgot it.
    pub fn holds(&self, form: &str) -> bool {
        self.links().iter().any(|link| link.form == form)
    }

    /// Forget what is over at `now`: a download link whose time is over, an
    /// upload link whose result has been kept [`RESULT_KEPT_S`] seconds, and
    /// the oldest results beyond [`MAX_RESULTS`]. A link that is being used
    /// stays until its transfer ends.
    pub fn sweep(&self, now: DateTime<Utc>) {
        let mut links = self.links();
        links.retain(|link| link.kept_at(now));
        trim_results(&mut links, now);
    }

    /// A place for one more transfer, if there is one. It is given back when
    /// the permit is dropped.
    pub fn slot(&self) -> Option<OwnedSemaphorePermit> {
        self.shared.slots.clone().try_acquire_owned().ok()
    }

    /// The state of the link of this ticket, for the tests.
    #[cfg(test)]
    pub(crate) fn state_of(&self, ticket: &str) -> Option<State> {
        let form = secret::form_of(ticket);
        self.links().iter().find(|link| link.form == form).map(|link| link.state)
    }

    /// The state of the link of this form, for the tests.
    #[cfg(test)]
    #[cfg(unix)]
    pub(crate) fn state_of_form(&self, form: &str) -> Option<State> {
        self.links().iter().find(|link| link.form == form).map(|link| link.state)
    }

    /// How many links are kept, for the tests.
    #[cfg(test)]
    #[cfg(unix)]
    pub(crate) fn kept(&self) -> usize {
        self.links().len()
    }

    /// How many links count as alive at `now`, for the tests.
    #[cfg(test)]
    #[cfg(unix)]
    pub(crate) fn alive(&self, now: DateTime<Utc>) -> usize {
        self.links().iter().filter(|link| link.alive(now)).count()
    }
}

fn found(link: &Link) -> Found {
    Found {
        kind: link.kind.clone(),
        session: link.session.clone(),
        made_at: link.made_at(),
        maker: link.maker.clone(),
    }
}

// ---- the tool ----

/// The tools of this module, for `extra_tools`: `file_link`, whose links
/// are kept in `links`.
pub fn tools(links: FileLinks) -> Vec<SharedTool> {
    vec![Arc::new(FileLink { links })]
}

struct FileLink {
    links: FileLinks,
}

fn invalid(message: impl Into<String>) -> ToolError {
    ToolError::new(ErrorCode::InvalidInput, message)
}

fn unsupported(message: impl Into<String>) -> ToolError {
    ToolError::new(ErrorCode::Unsupported, message)
}

/// What every refusal of `status` says: there is no such upload, or it is
/// not this caller's to ask about, or its session is out of sight. One
/// sentence for all of them.
fn no_such_upload() -> ToolError {
    ToolError::new(ErrorCode::NotFound, "There is no such upload.")
}

/// The refusal when [`MAX_FILE_LINKS`] links are alive.
fn too_many_links(full: Full) -> ToolError {
    ToolError::new(
        ErrorCode::SlowDown,
        format!("{MAX_FILE_LINKS} file links are alive already; try again in {} s.", full.retry_after_s),
    )
    .with("retry_after_s", full.retry_after_s)
}

impl Tool for FileLink {
    fn name(&self) -> &'static str {
        "file_link"
    }

    fn about(&self) -> &'static str {
        "Make a one-time address by which a browser moves one file between a person and a session's folder (for apps connected from outside; the file's contents never pass through the chat), or ask what became of one. Action `download`: an address from which one file of the folder the session was started in is fetched; for a session of a joined computer (id `<host>/<id>`) the path is a path on that computer. Action `upload`: an address by which one file is put into the folder `tenawa-received` of that folder, on the computer the session is on (for a session of a joined computer, id `<host>/<id>`, the folder is on that computer and the saved name begins with the time of that computer's clock); the answer holds a `request` to ask `status` with. Action `status`: what became of an upload (`waiting`, `receiving`, `received` with its `path`, `name` and `bytes`, `failed`, `expired`). Opening an address shows a page and uses nothing; the button (or the page's script) uses it, once. An address works for ten minutes and is its own key: share it only with the person who should get or give the file. Nothing tells the session that a file arrived: say so with `say`."
    }

    fn input(&self) -> InputSpec {
        InputSpec::new()
            .required(
                "action",
                Kind::Word(ACTIONS),
                "What to do: download, upload, or status (what became of an upload).",
            )
            .optional(
                "id",
                Kind::text(MAX_ID_CHARS),
                "For download and upload (required): the session: its id, `<host>/<id>`, or its name.",
            )
            .optional(
                "path",
                Kind::text(MAX_PATH_CHARS),
                "For download only (required): the file, relative to the folder the session was started in, or a full path inside it (on the computer the session is on). Not a folder, at most 64 MiB.",
            )
            .optional(
                "request",
                Kind::text(MAX_REQUEST_CHARS),
                "For status only (required): the `request` an upload answered with.",
            )
    }

    fn run<'a>(&'a self, call: &'a Call, input: Input) -> BoxFuture<'a, ToolResult> {
        Box::pin(async move {
            let action = input.required_text("action")?;
            belongs_to(action, &input)?;
            match action {
                "download" => self.download(call, &input).await,
                "upload" => self.upload(call, &input).await,
                _ => self.status_of(call, &input).await,
            }
        })
    }
}

/// Whether the inputs are the ones of `action`: each action takes its own
/// (`download`: `id` and `path`; `upload`: `id`; `status`: `request`), asks
/// for them, and refuses another action's input rather than ignoring it.
fn belongs_to(action: &str, input: &Input) -> ToolResult<()> {
    let own: &[&str] = match action {
        "download" => &["id", "path"],
        "upload" => &["id"],
        _ => &["request"],
    };
    for key in ["id", "path", "request"] {
        if input.has(key) && !own.contains(&key) {
            return Err(invalid(format!("`{key}` is not an input of `{action}`.")));
        }
    }
    if action != "status" && !input.has("id") {
        return Err(invalid("`id` is required."));
    }
    if action == "status" && !input.has("request") {
        return Err(invalid("`request` is required."));
    }
    Ok(())
}

impl FileLink {
    /// Who asks: a connection of an app that connected from outside. The
    /// first question of every action.
    fn maker_of(call: &Call) -> ToolResult<&str> {
        call.caller().connection_id().ok_or_else(|| {
            unsupported(
                "File links are made for the apps connected from outside; the command line and the sessions on this computer have no use for them.",
            )
        })
    }

    /// The addresses of the entrance, when an address that opens from outside
    /// can be given at all: the entrance listens, the settings do not close
    /// it, and there is an outside address.
    fn entrance_of(&self, call: &Call) -> ToolResult<Addresses> {
        let Some(bound) = self.links.bound() else {
            return Err(unsupported(
                "The remote entrance of this computer is not listening, so there is no address to give.",
            ));
        };
        let settings = call.settings();
        if super::http::closed_by_choice(settings).is_some() {
            return Err(unsupported(
                "The remote entrance of this computer is closed (this computer is joined to a main computer, or the entrance is switched off).",
            ));
        }
        let addresses = Addresses::new(settings, bound);
        if !addresses.is_outside() {
            return Err(unsupported(
                "This computer has no outside address, so an address that opens from outside cannot be given.",
            ));
        }
        Ok(addresses)
    }

    /// The folder the session `found` (a session of this computer) was
    /// started in, as the engine says: `(its address on this computer, the
    /// folder)`. The refusals, in this order: no start folder, the session
    /// hidden or finished while the engine was asked.
    async fn start_here(call: &Call, found: FoundSession) -> ToolResult<(String, PathBuf)> {
        // The folder the session was started in, as the engine says. The
        // row's own `folder` is where it is now, and a `cd` changes that.
        let terminal = call.engine().get(&found.row.id).await?;
        if !Path::new(&terminal.cwd).is_absolute() {
            return Err(ToolError::new(
                ErrorCode::EngineError,
                "The engine did not say which folder this session was started in.",
            ));
        }
        // The engine took its time: the session may be hidden or finished by now.
        call.session(&found.row.id, Finished::NotFound).await?;
        Ok((found.row.id, PathBuf::from(&terminal.cwd)))
    }

    /// `download`: see the module documentation. The refusals, in this
    /// order: who may ask and where a link can be made at all (nothing is
    /// said about any session before that), then the session, then the file.
    async fn download(&self, call: &Call, input: &Input) -> ToolResult {
        let maker = FileLink::maker_of(call)?;
        let path = input.text("path").ok_or_else(|| invalid("`path` is required for `download`."))?;
        let addresses = self.entrance_of(call)?;
        let found = call.session(input.required_text("id")?, Finished::NotFound).await?;
        if !found.here {
            // A session of a joined computer: the far path, beside this one.
            return self.far_download(call, maker, path, &addresses, &found).await;
        }
        let (session, start) = FileLink::start_here(call, found).await?;

        let wanted = path.to_string();
        let looked = tokio::task::spawn_blocking(move || resolve(&start, &wanted)).await;
        // The session may have been hidden or finished while the file was
        // looked at: nothing of the outcome (not even an error about the
        // file) is told of a session that is out of sight.
        call.session(&session, Finished::NotFound).await?;
        let source =
            looked.map_err(|_| ToolError::new(ErrorCode::Internal, "The file could not be looked at."))??;

        let ticket = secret::new_file_ticket().map_err(|error| {
            ToolError::new(ErrorCode::Internal, format!("tenawa could not make an address: {error}."))
        })?;
        let (name, bytes) = (source.name(), source.size());
        let ends_at = self
            .links
            .make(secret::form_of(&ticket), maker, &session, LinkKind::Download(source), call.now())
            .map_err(too_many_links)?;
        let url = format!("{}?ticket={ticket}", addresses.endpoint(FILE_PATH));
        Ok(json!({"url": url, "name": name, "bytes": bytes, "expires_at": rfc3339(ends_at)}))
    }

    /// `upload`: the refusals are those of `download`, in the same order and
    /// through the same code; then the folder `tenawa-received`, which is
    /// looked at and not created ([`landing`]): a link nobody uses leaves
    /// nothing behind. A session of a joined computer goes to the far path,
    /// beside this one ([`FileLink::far_upload`]).
    async fn upload(&self, call: &Call, input: &Input) -> ToolResult {
        let maker = FileLink::maker_of(call)?;
        let addresses = self.entrance_of(call)?;
        let found = call.session(input.required_text("id")?, Finished::NotFound).await?;
        if !found.here {
            return self.far_upload(call, maker, &addresses, &found).await;
        }
        let (session, start) = FileLink::start_here(call, found).await?;

        let looked = tokio::task::spawn_blocking(move || landing(&start)).await;
        // The session may have been hidden or finished while the folder was
        // looked at: nothing of the outcome (not even an error about the
        // folder) is told of a session that is out of sight.
        call.session(&session, Finished::NotFound).await?;
        let folder = looked
            .map_err(|_| ToolError::new(ErrorCode::Internal, "The folder could not be looked at."))??;

        let (ticket, request) = secret::new_file_ticket()
            .and_then(|ticket| Ok((ticket, secret::new_file_request()?)))
            .map_err(|error| {
                ToolError::new(ErrorCode::Internal, format!("tenawa could not make an address: {error}."))
            })?;
        let ends_at = self
            .links
            .make_upload(
                secret::form_of(&ticket),
                request.clone(),
                maker,
                &session,
                folder.clone(),
                call.now(),
            )
            .map_err(too_many_links)?;
        let url = format!("{}?ticket={ticket}", addresses.endpoint(FILE_PATH));
        Ok(json!({
            "url": url,
            "request": request,
            "folder": folder.to_string_lossy(),
            "expires_at": rfc3339(ends_at),
        }))
    }

    /// `status`: what became of an upload, for the connection that made its
    /// link and for no other. An unknown `request`, another connection's, and
    /// one whose session is out of sight are the one answer.
    fn status(&self, call: &Call, input: &Input) -> ToolResult {
        let maker = FileLink::maker_of(call)?;
        let request = input.required_text("request")?;
        let found = self.links.status(request, maker, call.now()).ok_or_else(no_such_upload)?;
        if out_of_sight_in(call.context(), &found.session, found.made_at) {
            return Err(no_such_upload());
        }
        let mut answer = json!({"state": found.state});
        if let Some(received) = found.received {
            answer["path"] = json!(received.path.to_string_lossy());
            answer["name"] = json!(received.name);
            answer["bytes"] = json!(received.bytes);
        }
        Ok(answer)
    }
}

/// The folder an upload into a session started in `start` goes to:
/// `<start>/tenawa-received`, with `start` made canonical (every symbolic
/// link followed). That folder is looked at without following a link: a link
/// or anything that is not a folder by that name refuses the upload, and a
/// folder that is not there is fine (it is created when a file arrives).
///
/// This is a guard against mistakes, not a wall: a folder is where a session
/// was started, and whoever may make links may start a session anywhere.
fn landing(start: &Path) -> ToolResult<PathBuf> {
    let start = std::fs::canonicalize(start)
        .map_err(|_| invalid("The folder this session was started in is not there any more."))?;
    let folder = start.join(received_folder_name());
    match std::fs::symlink_metadata(&folder) {
        Ok(meta) if meta.file_type().is_dir() => Ok(folder),
        Ok(_) => Err(invalid(
            "In the folder this session was started in, the name `tenawa-received` belongs to a link or a file, not a folder; nothing can be received into it.",
        )),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(folder),
        Err(_) => Err(invalid("The folder for received files could not be looked at.")),
    }
}

/// The file `path` names, for a session started in `start`: `path` is
/// relative to it or a full path. Both are made canonical (every symbolic
/// link followed), and the file must lie inside the folder, be a regular
/// file and be at most [`MAX_FILE_BYTES`] long. Its contents are not looked
/// at.
///
/// This is a guard against mistakes, not a wall: a folder is where a session
/// was started, and whoever may make links may start a session anywhere.
#[cfg(windows)]
fn resolve(_start: &Path, _path: &str) -> ToolResult<Source> {
    // Telling that a file is still the file the link was made for needs its
    // identity on the disk; how that is read on Windows is not decided.
    Err(ToolError::unsupported_on_windows("A link to a file"))
}

#[cfg(unix)]
fn resolve(start: &Path, path: &str) -> ToolResult<Source> {
    let folder = std::fs::canonicalize(start)
        .map_err(|_| invalid("The folder this session was started in is not there any more."))?;
    // A file that is not there and one that cannot be looked at are the one
    // answer: the two looks below (the real path, and what the file is) are
    // one and the same question to the caller.
    let not_there =
        |_: std::io::Error| invalid("There is no such file in the folder this session was started in.");
    // (A full path replaces the folder in `join`: both kinds of `path` go this way.)
    let file = std::fs::canonicalize(folder.join(path)).map_err(not_there)?;
    if !file.starts_with(&folder) {
        return Err(invalid("That file is outside the folder this session was started in."));
    }
    let meta = std::fs::metadata(&file).map_err(not_there)?;
    if !meta.is_file() {
        return Err(invalid("That is not a regular file."));
    }
    if meta.len() > MAX_FILE_BYTES {
        return Err(invalid(format!("That file is larger than {} MiB.", MAX_FILE_BYTES / (1024 * 1024))));
    }
    Ok(Source::of(file, &meta))
}

// ---- the requests of the entrance ----

/// What the entrance answers to a request for `/file`.
pub enum Served {
    /// A page, with the headers of the file pages.
    Page { status: u16, html: String },
    /// The page of an upload link, with the headers of the file pages and the
    /// permission for its one script.
    UploadPage(page::UploadPage),
    /// A short plain answer: what the script of the upload page is told. The
    /// connection ends after it (the body of the request may not have been
    /// read).
    Said { status: u16, text: &'static str },
    /// Too many requests came with an address that opens nothing.
    Wait { retry_after_s: u64 },
    /// All the places for a transfer are in use.
    Busy,
    /// The file.
    File(Box<Download>),
    /// A file that comes from a joined computer, as the stream of a transfer.
    FarFile(Box<FarDownload>),
}

/// A file on its way out.
pub struct Download {
    pub name: String,
    pub size: u64,
    pub body: FileBody,
}

/// The page every address that opens nothing gets: unknown, run out, used,
/// failed, or of a session that is hidden.
fn gone(lang: Lang) -> Served {
    Served::Page { status: 404, html: page::link_gone(lang) }
}

/// An address that opens nothing. Counted: past the bound it is refused
/// with the time to wait. (An address that works is never counted.)
fn wrong(remote: &Remote, lang: Lang, now: DateTime<Utc>) -> Served {
    match remote.limits().wrong_ticket(now) {
        Ok(()) => gone(lang),
        Err(retry_after_s) => Served::Wait { retry_after_s },
    }
}

/// Whether the session `session` of this computer is not to be shown to
/// whoever holds a link made at `made_at`: it is hidden, it ended hidden,
/// or this cannot be told. A file of such a session is never sent, and
/// nothing is received into its folder.
fn out_of_sight(remote: &Remote, session: &str, made_at: DateTime<Utc>) -> bool {
    out_of_sight_in(remote.dispatcher().context(), session, made_at)
}

/// [`out_of_sight`] for a tool, which has the context of its call and not
/// the entrance's state.
fn out_of_sight_in(context: &ToolContext, session: &str, made_at: DateTime<Utc>) -> bool {
    let this = context.this_computer();
    let Ok(now) = this.hidden() else { return true };
    let mut hidden = tenawa_tools::HiddenSessions::new();
    hidden.add_now(this.host(), now);
    hidden.hides(Some(this.host()), session) || hidden.ended_hidden(Some(this.host()), session, made_at)
}

/// The value of `ticket` in a query.
pub fn ticket_of(query: &str) -> Option<String> {
    form_urlencoded::parse(query.as_bytes())
        .find(|(name, _)| name == "ticket")
        .map(|(_, value)| value.into_owned())
}

/// `GET`: the page of a waiting link. Nothing is used up. A link of a
/// session that is out of sight gets the page of an address that opens
/// nothing, and is counted like one.
pub fn look(remote: &Remote, settings: &Settings, addresses: &Addresses, ticket: Option<&str>) -> Served {
    let lang = Lang::of(settings);
    let now = remote.now();
    let Some(ticket) = ticket else { return wrong(remote, lang, now) };
    let Some(found) = remote.files().peek(&secret::form_of(ticket), now) else {
        return wrong(remote, lang, now);
    };
    if out_of_sight(remote, &found.session, found.made_at) {
        return wrong(remote, lang, now);
    }
    match &found.kind {
        LinkKind::Download(source) => {
            let action = format!("{}?ticket={ticket}", addresses.endpoint(FILE_PATH));
            Served::Page { status: 200, html: page::download(lang, &source.name(), source.size(), &action) }
        }
        LinkKind::Upload { .. } => Served::UploadPage(page::upload(lang)),
        // Not reached by the entrance: a link of a joined computer's file or folder is
        // answered by [`page`] or [`get`] before this is called.
        LinkKind::Far(_) | LinkKind::FarUpload(_) => gone(lang),
    }
}

/// What a transfer asks while it is under way, besides whether its link is
/// still kept: whether the session of `found` is still in sight, and whether
/// the connection that made the link is still admitted, asked the way an open
/// call is asked (`server::still_admitted`, the one definition): not admitted
/// once it is revoked, this computer joined another, or the entrance is
/// switched off.
fn in_sight_question(remote: &Arc<Remote>, found: &Found) -> impl Fn() -> bool + Send + 'static {
    let (remote, session, made_at) = (remote.clone(), found.session.clone(), found.made_at);
    let maker = tenawa_tools::Caller::connection("file transfer", tenawa_core::Level::Full)
        .with_connection_id(found.maker.clone());
    move || !out_of_sight(&remote, &session, made_at) && super::server::still_admitted(remote.store(), &maker)
}

/// `POST`: take the link and send its file.
///
/// From the claim on, the transfer is one thing with one end ([`Transfer`]):
/// whatever leaves this function before the body is handed out (a refusal, or
/// the request being dropped while it waits for the file to be opened) ends it
/// as failed.
pub async fn take(remote: &Arc<Remote>, settings: &Settings, ticket: Option<&str>) -> Served {
    let lang = Lang::of(settings);
    let now = remote.now();
    // A place for the transfer first: when none is free the link stays
    // waiting, and its holder can press the button again.
    let Some(slot) = remote.files().slot() else { return Served::Busy };
    let Some(ticket) = ticket else { return wrong(remote, lang, now) };
    let form = secret::form_of(ticket);
    let Some(found) = remote.files().claim(&form, now, Direction::Download) else {
        return wrong(remote, lang, now);
    };
    // (Nothing waits between the claim and the transfer.)
    let ending = Ending::of(remote, form, Direction::Download);
    let pressing = Transfer::begin(slot, ending, in_sight_question(remote, &found));
    if out_of_sight(remote, &found.session, found.made_at) {
        // Out of sight at the button: the address opens nothing, and is
        // counted like one that does not; the link is over for good.
        pressing.fail();
        return wrong(remote, lang, now);
    }
    let LinkKind::Download(source) = found.kind else {
        // Not reached: a link of the other direction is not claimed above, and
        // a link of a joined computer's file is sent to [`press`] and never here.
        pressing.fail();
        return gone(lang);
    };
    let wanted = source.clone();
    let Ok(Some(file)) = tokio::task::spawn_blocking(move || wanted.open_same()).await else {
        // Not the file it was made for, or not there: the link is over for good.
        pressing.fail();
        return gone(lang);
    };
    let body = FileBody::new(file, source.size(), pressing.body());
    Served::File(Box::new(Download { name: sent_name(&source), size: source.size(), body }))
}

/// The name a file is saved under in the browser: the file's name without
/// the marks that turn a name around or cannot be seen (the same list the page
/// uses: [`page::is_shown`]); [`NAMELESS_DOWNLOAD`] when nothing is left.
fn sent_name(source: &Source) -> String {
    cleaned_download_name(&source.name())
}

/// [`sent_name`] for a name that is told: what a file of a joined computer is
/// saved under in the browser is cleaned by the one rule.
fn cleaned_download_name(name: &str) -> String {
    let name = page::without_marks(name);
    if name.trim().is_empty() { NAMELESS_DOWNLOAD.to_string() } else { name }
}

/// The name a file is saved under when its own name has nothing left to show.
const NAMELESS_DOWNLOAD: &str = "download";

// ---- receiving a file ----

/// What the script of the upload page is told when the file was received.
const RECEIVED: &str = "The file was received.";
/// ... when the file is empty (declared so, or the body ended with nothing)
/// or its body could not be read.
const NOTHING_TO_SAVE: &str = "The file is empty, or its body could not be read. Nothing was saved.";
/// ... when the file is larger than the entrance takes.
const TOO_BIG: &str = "The file is larger than this computer takes. Nothing was saved.";
/// ... when the transfer failed: the address may have been used or run out.
const NOT_SAVED: &str =
    "The file could not be received. This address may have been used or run out; ask for a new one.";

fn said(status: u16, text: &'static str) -> Served {
    Served::Said { status, text }
}

/// Why the reading of the body of an upload did not end with a file.
enum Refused {
    /// The body ended with nothing.
    Empty,
    /// The body is larger than the entrance takes.
    TooBig,
    /// The body could not be read (the sender went away).
    Broken,
    /// The piece could not be written.
    Disk,
}

/// What the sender of an upload that came to nothing is told.
fn told_for(refused: Refused) -> Served {
    match refused {
        Refused::Empty | Refused::Broken => said(400, NOTHING_TO_SAVE),
        Refused::TooBig => said(413, TOO_BIG),
        Refused::Disk => said(503, NOT_SAVED),
    }
}

/// Read `body` piece by piece into `file`: no piece is kept in memory beyond
/// the one in hand, and no more than [`MAX_FILE_BYTES`] is written. How many
/// bytes were written, when the body ended with some. `file` is a file whose
/// writes are done in the blocking pool (`tokio::fs::File`): no write of a
/// piece runs on a runtime thread, so that a disk that hangs cannot hold the
/// threads the rest of the service runs on.
async fn pump<B, W>(body: &mut B, file: &mut W, transfer: &Transfer) -> Result<u64, Refused>
where
    B: Body<Data = Bytes> + Unpin,
    W: AsyncWrite + Unpin,
{
    let mut total: u64 = 0;
    loop {
        let Some(frame) = body.frame().await else { break };
        let Ok(frame) = frame else { return Err(Refused::Broken) };
        let Ok(data) = frame.into_data() else { continue };
        total += data.len() as u64;
        if total > MAX_FILE_BYTES {
            return Err(Refused::TooBig);
        }
        if file.write_all(&data).await.is_err() {
            return Err(Refused::Disk);
        }
        transfer.sent.fetch_add(data.len() as u64, Ordering::SeqCst);
    }
    if total == 0 {
        return Err(Refused::Empty);
    }
    if file.flush().await.is_err() {
        return Err(Refused::Disk);
    }
    Ok(total)
}

/// `PUT`: take the link and receive the file it is for, read from `body` piece
/// by piece (the body does not go through the collectors of the other routes
/// and their bounds: its bounds are [`MAX_FILE_BYTES`] and the transfer's own
/// time). `file_name` is the header `x-file-name`.
///
/// Before the link is claimed (it stays waiting, nothing is written): no free
/// place for a transfer is `Busy`, a declared length of nothing is 400 and one
/// above [`MAX_FILE_BYTES`] is 413; none of these counts as a wrong address,
/// and none tells anything about a link. From the claim on, the transfer is
/// one thing with one end ([`Transfer`]) and every way out of this function
/// ends it: the guard `pressing` is dropped with the request.
pub async fn receive<B>(
    remote: &Arc<Remote>,
    settings: &Settings,
    ticket: Option<&str>,
    file_name: Option<&str>,
    mut body: B,
) -> Served
where
    B: Body<Data = Bytes> + Unpin,
{
    let lang = Lang::of(settings);
    let now = remote.now();
    let Some(slot) = remote.files().slot() else { return Served::Busy };
    match body.size_hint().exact() {
        Some(0) => return said(400, NOTHING_TO_SAVE),
        Some(declared) if declared > MAX_FILE_BYTES => return said(413, TOO_BIG),
        _ => {}
    }
    let Some(ticket) = ticket else { return wrong(remote, lang, now) };
    let form = secret::form_of(ticket);
    let Some(found) = remote.files().claim(&form, now, Direction::Upload) else {
        return wrong(remote, lang, now);
    };
    let ending = Ending::of(remote, form, Direction::Upload);
    let pressing = Transfer::begin(slot, ending, in_sight_question(remote, &found));
    if out_of_sight(remote, &found.session, found.made_at) {
        // Out of sight at the moment it was claimed: the address opens
        // nothing, is counted like one that does not, and is over for good.
        pressing.fail();
        return wrong(remote, lang, now);
    }
    let LinkKind::Upload { folder } = found.kind else {
        // Not reached: a link of the other direction is not claimed above.
        pressing.fail();
        return gone(lang);
    };
    // The folder is made and opened, and the piece made, in the blocking pool.
    let started = tokio::task::spawn_blocking(move || Piece::start(&folder).map(|started| (started, folder)))
        .await
        .ok()
        .flatten();
    let Some(((piece, file), folder)) = started else {
        return said(503, NOT_SAVED);
    };
    let mut written = Written::new(file);
    let transfer = pressing.transfer().clone();
    let mut over = transfer.over.subscribe();
    let pumped = tokio::select! {
        pumped = pump(&mut body, &mut written, &transfer) => pumped,
        // The transfer ended by itself (its time, the watch): nothing more is read.
        () = async { let _ = over.wait_for(|over| *over).await; } => return said(503, NOT_SAVED),
    };
    let total = match pumped {
        Ok(total) => total,
        Err(refused) => return told_for(refused),
    };
    // From the last byte on, the end is taken out of the transfer first: the
    // clock, the watch and the drop of this request find it ended and do
    // nothing. One step in the blocking pool then owns the end, the piece and
    // the written file (which is closed there): it asks again whether the
    // transfer is still wanted, puts the file under its name and does the
    // ending. It is not undone when this request is dropped (a blocking
    // closure is not cancelled), and no disk operation happens under the
    // transfer's lock.
    let stamp = remote.now();
    let name = saved_name(file_name);
    let Some(taken) = transfer.take_end() else {
        return said(503, NOT_SAVED);
    };
    let Some(file) = written.into_std() else {
        return said(503, NOT_SAVED);
    };
    let step = move || last_step(taken, piece, file, &folder, stamp, &name, total);
    match tokio::task::spawn_blocking(step).await {
        Ok(true) => said(201, RECEIVED),
        _ => said(503, NOT_SAVED),
    }
}

/// The last step of an upload, run in the blocking pool by the one that took
/// the end of the transfer: close the written file, ask whether the transfer
/// is still wanted (its link kept, its session in sight, its maker admitted:
/// the question the watch asks, [`Transfer::wanted`]), put the file under its
/// name and do the ending (received, with where it is; or failed, and the
/// piece is removed). No file is put under its name once the session is out
/// of sight, but for one instant: a hide between the question and the rename
/// is not seen. Whether the file was put in place.
fn last_step(
    taken: Taken,
    mut piece: Piece,
    file: std::fs::File,
    folder: &Path,
    stamp: DateTime<Utc>,
    name: &str,
    total: u64,
) -> bool {
    drop(file);
    if !taken.transfer().wanted() {
        piece.remove_now();
        taken.conclude(End::Failed);
        return false;
    }
    match piece.put(stamp, name) {
        Some(saved) => {
            let received = Received { path: folder.join(&saved), name: saved, bytes: total };
            taken.conclude(End::Received(received));
            true
        }
        None => {
            piece.remove_now();
            taken.conclude(End::Failed);
            false
        }
    }
}

// ---- what is written to the disk ----

/// Run `work` in the blocking pool when there is a runtime (a request that is
/// dropped, is dropped on a runtime thread), else where it is.
fn in_the_pool(work: impl FnOnce() + Send + 'static) {
    match tokio::runtime::Handle::try_current() {
        Ok(runtime) => {
            runtime.spawn_blocking(work);
        }
        Err(_) => work(),
    }
}

/// The file of the piece that is being written, written through the blocking
/// pool (`tokio::fs::File`). Where it ends up, it is closed in the pool:
/// [`Written::into_std`] gives it to the last step, which closes it there,
/// and a request that is dropped before that closes it there too.
struct Written(Option<tokio::fs::File>);

impl Written {
    fn new(file: std::fs::File) -> Written {
        Written(Some(tokio::fs::File::from_std(file)))
    }

    /// The file itself, once what was asked of it has been done: nothing is
    /// awaited. `None` when the file still has something under way (it is then
    /// closed in the pool, with this).
    fn into_std(mut self) -> Option<std::fs::File> {
        match self.0.take()?.try_into_std() {
            Ok(file) => Some(file),
            Err(file) => {
                self.0 = Some(file);
                None
            }
        }
    }
}

impl AsyncWrite for Written {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        bytes: &[u8],
    ) -> Poll<std::io::Result<usize>> {
        match self.0.as_mut() {
            Some(file) => Pin::new(file).poll_write(cx, bytes),
            None => Poll::Ready(Err(std::io::Error::other("the file is closed"))),
        }
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<std::io::Result<()>> {
        match self.0.as_mut() {
            Some(file) => Pin::new(file).poll_flush(cx),
            None => Poll::Ready(Ok(())),
        }
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<std::io::Result<()>> {
        match self.0.as_mut() {
            Some(file) => Pin::new(file).poll_shutdown(cx),
            None => Poll::Ready(Ok(())),
        }
    }
}

impl Drop for Written {
    fn drop(&mut self) {
        if let Some(file) = self.0.take() {
            in_the_pool(move || drop(file));
        }
    }
}

/// The piece of an upload that is being written, in the folder that received
/// files go into: `.part-<random>`. Everything is done inside the handle of
/// the folder, which was opened without following a link. The piece is
/// removed when this is dropped, unless it was put under its name.
#[cfg(unix)]
struct Piece {
    dir: Arc<OwnedFd>,
    name: String,
    /// Whether dropping removes the piece.
    armed: bool,
}

#[cfg(unix)]
impl Piece {
    /// Create the folder when it is not there (mode 0700; when it is there
    /// its mode is left alone), open it as a folder without following a
    /// link, and create the piece in it exclusively (mode 0600). `None` when any of this cannot be done: the name
    /// belongs to a link or a file, the folder is not there, or cannot be
    /// written.
    fn start(folder: &Path) -> Option<(Piece, std::fs::File)> {
        Piece::start_as(folder, &secret::new_piece_id().ok()?)
    }

    /// [`Piece::start`] with the random part of the piece's name given.
    fn start_as(folder: &Path, id: &str) -> Option<(Piece, std::fs::File)> {
        match rustix::fs::mkdir(folder, Mode::RWXU) {
            Ok(()) | Err(Errno::EXIST) => {}
            Err(_) => return None,
        }
        let dir = rustix::fs::open(
            folder,
            OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
            Mode::empty(),
        )
        .ok()?;
        let name = format!("{PIECE_PREFIX}{id}");
        // (Created exclusively: a name that is there already, a symbolic link
        // included, is refused and is not followed.)
        let file = rustix::fs::openat(
            &dir,
            name.as_str(),
            OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL | OFlags::CLOEXEC,
            Mode::RUSR | Mode::WUSR,
        )
        .ok()?;
        Some((Piece { dir: Arc::new(dir), name, armed: true }, std::fs::File::from(file)))
    }

    /// Put the piece under its name: the time of `stamp`, a dash, and `name`
    /// (`<time>-<name>`, then `<time>-2-<name>` and so on up to
    /// [`MAX_SAME_NAME`] of them). The name is reserved by creating it
    /// exclusively (no file is ever replaced, and no link is followed), and
    /// the piece is renamed over the reserved empty file inside the handle of
    /// the folder. The name it has now; `None` when none could be had.
    fn put(&mut self, stamp: DateTime<Utc>, name: &str) -> Option<String> {
        let time = stamp.format("%Y%m%d-%H%M%S").to_string();
        for number in 1..=MAX_SAME_NAME {
            let candidate =
                if number == 1 { format!("{time}-{name}") } else { format!("{time}-{number}-{name}") };
            let reserved = rustix::fs::openat(
                &*self.dir,
                candidate.as_str(),
                OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL | OFlags::CLOEXEC,
                Mode::RUSR | Mode::WUSR,
            );
            match reserved {
                Ok(reserved) => {
                    drop(reserved);
                    if rustix::fs::renameat(&*self.dir, self.name.as_str(), &*self.dir, candidate.as_str())
                        .is_ok()
                    {
                        self.armed = false;
                        return Some(candidate);
                    }
                    // The reserved empty file is not left behind.
                    let _ = rustix::fs::unlinkat(&*self.dir, candidate.as_str(), AtFlags::empty());
                    return None;
                }
                Err(Errno::EXIST) => {}
                Err(_) => return None,
            }
        }
        None
    }
}

#[cfg(unix)]
impl Piece {
    /// Remove the piece now, on this thread (for a thread that is already one
    /// of the blocking pool's).
    fn remove_now(&mut self) {
        if self.armed {
            self.armed = false;
            let _ = rustix::fs::unlinkat(&*self.dir, self.name.as_str(), AtFlags::empty());
        }
    }
}

#[cfg(unix)]
impl Drop for Piece {
    /// A piece that was not put in place is removed. When a runtime is there
    /// the removal is done in its blocking pool, so that a request that is
    /// dropped on a runtime thread does no file work there; else in place.
    fn drop(&mut self) {
        if !self.armed {
            return;
        }
        let (dir, name) = (self.dir.clone(), std::mem::take(&mut self.name));
        in_the_pool(move || {
            let _ = rustix::fs::unlinkat(&*dir, name.as_str(), AtFlags::empty());
        });
    }
}

/// The piece of an upload that is being written. On Windows none can be made:
/// writing a received file without following a link needs handles that are
/// not decided there, so an upload is never started. This type has no value.
#[cfg(windows)]
struct Piece(Infallible);

#[cfg(windows)]
impl Piece {
    fn start(_folder: &Path) -> Option<(Piece, std::fs::File)> {
        None
    }

    fn put(&mut self, _stamp: DateTime<Utc>, _name: &str) -> Option<String> {
        match self.0 {}
    }

    fn remove_now(&mut self) {
        match self.0 {}
    }
}

/// `text` with every `%XX` read as the byte it stands for, as UTF-8 (the
/// way `encodeURIComponent` writes a name: a `+` is a plus). `None` when a
/// `%` is not followed by two hexadecimal digits, or what comes out is not
/// UTF-8.
fn percent_decoded(text: &str) -> Option<String> {
    fn digit(byte: u8) -> Option<u8> {
        char::from(byte).to_digit(16).and_then(|digit| u8::try_from(digit).ok())
    }
    let bytes = text.as_bytes();
    let mut decoded = Vec::with_capacity(bytes.len());
    let mut at = 0;
    while at < bytes.len() {
        if bytes[at] == b'%' {
            let high = digit(*bytes.get(at + 1)?)?;
            let low = digit(*bytes.get(at + 2)?)?;
            decoded.push(high * 16 + low);
            at += 3;
        } else {
            decoded.push(bytes[at]);
            at += 1;
        }
    }
    String::from_utf8(decoded).ok()
}

/// The name an upload is saved under, from the header `x-file-name`: the
/// header percent-decoded as UTF-8, and cleaned: no `/`, no `\`, no control
/// character, none of the marks [`page::is_shown`] leaves out (the page's one
/// list), blanks at both ends dropped, at most [`MAX_UPLOAD_NAME_CHARS`]
/// characters and [`MAX_UPLOAD_NAME_BYTES`] bytes. A header that is missing or
/// cannot be decoded, or a name with nothing left, is [`NAMELESS_UPLOAD`].
/// (The time that the saved name begins with is put before it when the file
/// is put in place: [`Piece::put`].)
fn saved_name(header: Option<&str>) -> String {
    let Some(decoded) = header.and_then(percent_decoded) else { return NAMELESS_UPLOAD.to_string() };
    let shown: String =
        page::without_marks(&decoded).chars().filter(|character| !matches!(character, '/' | '\\')).collect();
    let mut cleaned = String::new();
    for character in shown.trim().chars() {
        if cleaned.chars().count() >= MAX_UPLOAD_NAME_CHARS
            || cleaned.len() + character.len_utf8() > MAX_UPLOAD_NAME_BYTES
        {
            break;
        }
        cleaned.push(character);
    }
    if cleaned.is_empty() { NAMELESS_UPLOAD.to_string() } else { cleaned }
}

// ---- one transfer ----

/// What is done when a transfer ends: the link is marked, and one line goes
/// to the service's log with the direction and the number of bytes: no
/// ticket, no address, no name.
struct Ending {
    links: FileLinks,
    form: String,
    log: crate::upkeep::Log,
    direction: Direction,
    /// The service's clock: when the transfer ended.
    now: Box<dyn Fn() -> DateTime<Utc> + Send + Sync>,
}

impl Ending {
    /// The end of the transfer of the link `form`, in `direction`.
    fn of(remote: &Arc<Remote>, form: String, direction: Direction) -> Ending {
        let clock = remote.clone();
        Ending {
            links: remote.files().clone(),
            form,
            log: remote.log(),
            direction,
            now: Box::new(move || clock.now()),
        }
    }

    fn end(self, moved: u64, end: End) {
        self.links.finish(&self.form, end, (self.now)());
        self.log.line(&format!("file transfer ended: {}, {moved} bytes", self.direction.word()));
    }
}

/// What a transfer holds until it ends.
struct Open {
    ending: Ending,
    /// The transfer place: free at the end.
    slot: OwnedSemaphorePermit,
    /// Whoever reads the body, to be woken when the transfer ends.
    waker: Option<Waker>,
}

/// One transfer, from the claim of its link to its end: shared by the
/// request that pressed ([`Pressing`]), the body of the answer, and a task of
/// its own that keeps the clock and the watch. See the module documentation.
struct Transfer {
    /// Whether the link of this transfer is still kept (a lookup under the
    /// lock of the memory): looked at before every piece, and by the watch.
    kept: Box<dyn Fn() -> bool + Send + Sync>,
    /// Whether the session is in sight and the connection that made the link
    /// still admitted (reads files: the hide marks, the settings and the
    /// connections): asked by the watch on its interval and, for an upload,
    /// by the last step right before the file is given its name.
    in_sight: Box<dyn Fn() -> bool + Send + Sync>,
    /// `None` once the transfer has ended.
    open: Mutex<Option<Open>>,
    /// The bytes handed over (or written) so far.
    sent: AtomicU64,
    /// Becomes true at the end, to stop the task of the transfer's own.
    over: watch::Sender<bool>,
}

impl Transfer {
    /// A transfer begins with the claim of its link: it holds `slot` and
    /// does `ending` at its end. A task of its own is started that ends it,
    /// as failed, [`TRANSFER_TIME`] from now (whether or not anybody reads
    /// the body, or sends one), and as soon as its link is no longer kept or
    /// `in_sight` says no, both asked every [`WATCH_EVERY`]. (Whether the link
    /// is kept is also looked at before every piece of a download; what
    /// `in_sight` asks reads files: the hide marks, the settings and the
    /// connections. It is asked on the interval only.) The task ends with the
    /// transfer.
    fn begin(
        slot: OwnedSemaphorePermit,
        ending: Ending,
        in_sight: impl Fn() -> bool + Send + Sync + 'static,
    ) -> Pressing {
        let (links, form) = (ending.links.clone(), ending.form.clone());
        let transfer = Arc::new(Transfer {
            kept: Box::new(move || links.holds(&form)),
            in_sight: Box::new(in_sight),
            open: Mutex::new(Some(Open { ending, slot, waker: None })),
            sent: AtomicU64::new(0),
            over: watch::Sender::new(false),
        });
        let deadline = tokio::time::Instant::now() + TRANSFER_TIME;
        tokio::spawn(keep(transfer.clone(), deadline));
        Pressing { transfer, armed: true }
    }

    /// End the transfer, once: the first call does what the end does, the
    /// later ones nothing.
    fn end(&self, whole: bool) {
        self.end_with(if whole { End::Whole } else { End::Failed });
    }

    /// [`Transfer::end`] with the way it came out.
    fn end_with(&self, end: End) {
        let open = self.open.lock().unwrap_or_else(PoisonError::into_inner).take();
        let Some(open) = open else { return };
        self.conclude(open, end);
    }

    /// Whether the transfer is still wanted: its link is still kept, its
    /// session is in sight and the connection that made the link is still
    /// admitted. What the watch asks every [`WATCH_EVERY`], and what the last
    /// step of an upload asks right before the file is given its name.
    fn wanted(&self) -> bool {
        (self.kept)() && (self.in_sight)()
    }

    /// Take the end out of the transfer: what a transfer holds until it
    /// ends (the place, what the end does), or `None` when something has
    /// ended it already. From then on the clock, the watch and the drop of
    /// the request's hold find it ended and do nothing; whoever took it ends
    /// the transfer with [`Taken::conclude`], and a [`Taken`] that is dropped
    /// without that ends it as failed. Nothing is done to the disk here, and
    /// the lock is let go before this returns.
    fn take_end(self: &Arc<Self>) -> Option<Taken> {
        let open = self.open.lock().unwrap_or_else(PoisonError::into_inner).take()?;
        Some(Taken { transfer: self.clone(), open: Some(open) })
    }

    /// What the end does, for the one who took the transfer's `open` part.
    fn conclude(&self, open: Open, end: End) {
        let Open { ending, slot, waker } = open;
        ending.end(self.sent.load(Ordering::SeqCst), end);
        drop(slot);
        self.over.send_replace(true);
        if let Some(waker) = waker {
            waker.wake();
        }
    }

    /// Whether the transfer is still under way; if it is, `waker` is woken
    /// when it ends.
    fn under_way(&self, waker: &Waker) -> bool {
        let mut open = self.open.lock().unwrap_or_else(PoisonError::into_inner);
        let Some(open) = open.as_mut() else { return false };
        match &mut open.waker {
            Some(known) if known.will_wake(waker) => {}
            slot => *slot = Some(waker.clone()),
        }
        true
    }
}

/// The end of a transfer, taken out of it ([`Transfer::take_end`]). Whoever
/// holds it ends the transfer with [`Taken::conclude`]; if it is dropped
/// without that (the closure that holds it is dropped unrun, or unwinds), the
/// transfer ends as failed: no path leaves the link claimed or its place
/// taken.
struct Taken {
    transfer: Arc<Transfer>,
    open: Option<Open>,
}

impl Taken {
    /// The transfer this end is of.
    fn transfer(&self) -> &Transfer {
        &self.transfer
    }

    /// End the transfer the way it came out.
    fn conclude(mut self, end: End) {
        if let Some(open) = self.open.take() {
            self.transfer.conclude(open, end);
        }
    }
}

impl Drop for Taken {
    fn drop(&mut self) {
        if let Some(open) = self.open.take() {
            self.transfer.conclude(open, End::Failed);
        }
    }
}

/// The task of a transfer's own: it ends the transfer, as failed, at
/// `deadline`, and when it is no longer wanted ([`Transfer::wanted`]); and it
/// ends itself with the transfer.
async fn keep(transfer: Arc<Transfer>, deadline: tokio::time::Instant) {
    let mut over = transfer.over.subscribe();
    loop {
        tokio::select! {
            () = async { let _ = over.wait_for(|over| *over).await; } => return,
            () = tokio::time::sleep_until(deadline) => {
                transfer.end(false);
                return;
            }
            () = tokio::time::sleep(WATCH_EVERY) => {
                if !transfer.wanted() {
                    transfer.end(false);
                    return;
                }
            }
        }
    }
}

/// The hold of the request that pressed, until a body exists: a refusal
/// ends the transfer as failed ([`Pressing::fail`]), and the body takes over
/// the transfer ([`Pressing::body`]). A request that is dropped while it
/// waits (hyper drops the request of a client that went away) is neither:
/// then this ends the transfer as failed when it is dropped. No path leaves
/// a link claimed. (The request of an upload keeps this to its return: what
/// it has not ended itself, dropping it ends as failed.)
struct Pressing {
    transfer: Arc<Transfer>,
    /// Whether dropping it ends the transfer.
    armed: bool,
}

impl Pressing {
    /// The request is refused: the transfer has failed.
    fn fail(mut self) {
        self.armed = false;
        self.transfer.end(false);
    }

    /// A body exists: it holds the transfer from here on.
    fn body(mut self) -> Arc<Transfer> {
        self.armed = false;
        self.transfer.clone()
    }

    /// The transfer, which this holds until it is dropped.
    fn transfer(&self) -> &Arc<Transfer> {
        &self.transfer
    }
}

impl Drop for Pressing {
    fn drop(&mut self) {
        if self.armed {
            self.transfer.end(false);
        }
    }
}

/// The body of an answer that is a file: read from the file piece by
/// piece as the connection takes it.
///
/// It sends exactly the size the link was made for. It looks at the
/// transfer before every piece, and ends early (so that the connection,
/// which promised that many bytes, is cut, and the person sees an incomplete
/// download) when the transfer has ended for any reason, when the file gives
/// out, or when it cannot be read; and when it is dropped before its end,
/// which is what a client that went away does. The time limit and the watch
/// are the transfer's own: they do not wait for the body to be read.
pub struct FileBody<R = tokio::fs::File> {
    file: R,
    left: u64,
    transfer: Arc<Transfer>,
}

impl FileBody {
    fn new(file: std::fs::File, size: u64, transfer: Arc<Transfer>) -> FileBody {
        FileBody::over(tokio::fs::File::from_std(file), size, transfer)
    }
}

impl<R> FileBody<R> {
    /// A body that reads `size` bytes from `reader`.
    fn over(reader: R, size: u64, transfer: Arc<Transfer>) -> FileBody<R> {
        FileBody { file: reader, left: size, transfer }
    }
}

impl<R> Drop for FileBody<R> {
    fn drop(&mut self) {
        // Dropped before its end: what a client that went away does.
        self.transfer.end(false);
    }
}

impl<R: AsyncRead + Unpin> Body for FileBody<R> {
    type Data = Bytes;
    type Error = Infallible;

    fn poll_frame(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
    ) -> Poll<Option<Result<Frame<Bytes>, Infallible>>> {
        let this = &mut *self;
        let transfer = &this.transfer;
        if !transfer.under_way(cx.waker()) {
            return Poll::Ready(None);
        }
        if !(transfer.kept)() {
            // Its connection is revoked or removed: nothing more is handed over.
            transfer.end(false);
            return Poll::Ready(None);
        }
        if this.left == 0 {
            transfer.end(true);
            return Poll::Ready(None);
        }
        let want = usize::try_from(this.left).map_or(CHUNK, |left| left.min(CHUNK));
        let mut buffer = vec![0u8; want];
        let mut read = ReadBuf::new(&mut buffer);
        match Pin::new(&mut this.file).poll_read(cx, &mut read) {
            Poll::Pending => Poll::Pending,
            Poll::Ready(Ok(())) => {
                let got = read.filled().len();
                if got == 0 {
                    // The file is shorter than it was.
                    transfer.end(false);
                    return Poll::Ready(None);
                }
                buffer.truncate(got);
                this.left -= got as u64;
                transfer.sent.fetch_add(got as u64, Ordering::SeqCst);
                if this.left == 0 {
                    // The last piece is on its way: nothing is left to send.
                    transfer.end(true);
                }
                Poll::Ready(Some(Ok(Frame::data(Bytes::from(buffer)))))
            }
            Poll::Ready(Err(_)) => {
                transfer.end(false);
                Poll::Ready(None)
            }
        }
    }

    fn size_hint(&self) -> SizeHint {
        SizeHint::with_exact(self.left)
    }
}

/// The `Content-Disposition` of a download: an attachment, with the name
/// written the way RFC 5987 does it (`filename*=UTF-8''…`): every byte of
/// the name's UTF-8 that is not one of the characters that may stand as
/// they are is written as `%` and two hexadecimal digits. A name can hold
/// anything (a quote, a line break), and none of it can end the header.
pub fn content_disposition(name: &str) -> String {
    const PLAIN: &[u8] = b"!#$&+-.^_`|~";
    let mut encoded = String::with_capacity(name.len());
    for byte in name.bytes() {
        if byte.is_ascii_alphanumeric() || PLAIN.contains(&byte) {
            encoded.push(char::from(byte));
        } else {
            encoded.push_str(&format!("%{byte:02X}"));
        }
    }
    format!("attachment; filename*=UTF-8''{encoded}")
}

#[cfg(test)]
#[cfg(unix)]
mod tests {
    use super::super::http::loopback;
    use super::super::limits::{WATCH_EVERY, WRONG_TICKETS_PER_MINUTE};
    use super::super::tests::{Bench, bench, bench_over};
    use super::*;
    use http_body_util::BodyExt;
    use serde_json::Value;
    use std::cell::{Cell, RefCell};
    use std::fs::File;
    use std::rc::Rc;
    use std::sync::Mutex as StdMutex;
    use std::time::{Duration, SystemTime};
    use tenawa_core::Level;
    use tenawa_engine::fake::FakeEngine;
    use tenawa_engine::{AttachRequest, Attachment, ChangeStream, Engine, EngineError, SubscribeOptions};
    use tenawa_store::Mark;
    use tenawa_tools::Caller;

    const OUTSIDE: &str = "[outside]\naddress = \"https://tenawa.test\"\nmade_by = \"manual\"\n";

    fn at(seconds: i64) -> DateTime<Utc> {
        DateTime::<Utc>::from_timestamp(1_800_000_000 + seconds, 0).unwrap()
    }

    fn life() -> i64 {
        FILE_LINK_LIFE_S
    }

    fn source(inode: u64) -> Source {
        Source {
            path: PathBuf::from("/nowhere/chart.png"),
            device: 1,
            inode,
            size: 10,
            changed_s: 0,
            changed_ns: 0,
        }
    }

    fn download(inode: u64) -> LinkKind {
        LinkKind::Download(source(inode))
    }

    /// A link of `form` made by `maker` for the session `t1` at `now`.
    fn make_one(
        links: &FileLinks,
        form: &str,
        maker: &str,
        now: DateTime<Utc>,
    ) -> Result<DateTime<Utc>, Full> {
        links.make(form.to_string(), maker, "t1", download(1), now)
    }

    /// `count` links made at `now`, with the forms `f0`, `f1`, ...
    fn fill(links: &FileLinks, count: usize, now: DateTime<Utc>) {
        for number in 0..count {
            make_one(links, &format!("f{number}"), "c1", now).unwrap();
        }
    }

    // ---- the memory: what a link is, and when ----

    #[test]
    fn a_link_shows_a_page_until_its_time_is_over_and_is_taken_once() {
        let links = FileLinks::new();
        let ends_at = make_one(&links, "f", "c1", at(0)).unwrap();
        assert_eq!(ends_at, at(life()));

        // For a page: up to the moment it ends, and as often as asked.
        for _ in 0..2 {
            let found = links.peek("f", at(life() - 1)).unwrap();
            assert_eq!((found.session.as_str(), found.kind), ("t1", download(1)));
            assert_eq!(found.made_at, at(0));
        }
        assert_eq!(links.peek("f", at(life())), None, "at the moment it ends it is over");
        assert_eq!(links.peek("other", at(0)), None);

        // A link whose time is over is not taken.
        assert!(links.claim("f", at(life()), Direction::Download).is_none());
        // A waiting link is taken once.
        assert!(links.claim("f", at(life() - 1), Direction::Download).is_some());
        assert_eq!(links.state_of_form("f"), Some(State::Claimed));
        assert!(links.claim("f", at(life() - 1), Direction::Download).is_none(), "taken once");
    }

    #[test]
    fn of_two_claims_at_the_same_moment_the_second_waits_and_finds_the_link_taken() {
        // The first claim is held between its look and its change (by a hook
        // that only a test has) while a second one is started: the second
        // must not get in until the first is done.
        let links = FileLinks::new();
        make_one(&links, "f", "c1", at(0)).unwrap();
        let second: Rc<RefCell<Option<std::thread::JoinHandle<Option<Found>>>>> = Rc::default();
        let got_in: Rc<Cell<bool>> = Rc::default();
        let (for_second, second_in_hook, got_in_hook) = (links.clone(), second.clone(), got_in.clone());
        BETWEEN_THE_LOOK_AND_THE_CHANGE.with(|hook| {
            *hook.borrow_mut() = Some(Box::new(move || {
                let started = std::thread::spawn(move || for_second.claim("f", at(1), Direction::Download));
                // Bounded: a second claim that is let in answers within a few
                // of these; one that waits for the lock does not.
                for _ in 0..200 {
                    if started.is_finished() {
                        break;
                    }
                    std::thread::sleep(Duration::from_millis(1));
                }
                got_in_hook.set(started.is_finished());
                *second_in_hook.borrow_mut() = Some(started);
            }));
        });
        assert!(links.claim("f", at(1), Direction::Download).is_some(), "the first one takes it");
        let started = second.borrow_mut().take().expect("the hook ran inside the first claim");
        assert!(!got_in.get(), "the second claim was let in between the look and the change of the first");
        assert!(started.join().unwrap().is_none(), "and when it was let in it found the link taken");
    }

    #[test]
    fn the_end_of_a_transfer_marks_a_link_that_is_in_use_and_no_other() {
        let links = FileLinks::new();
        fill(&links, 3, at(0));
        // A link nobody took is left as it is by an end that is told.
        links.finish("f0", End::Whole, at(2));
        links.finish("f0", End::Failed, at(2));
        assert_eq!(links.state_of_form("f0"), Some(State::Waiting));
        assert!(links.peek("f0", at(1)).is_some());

        for form in ["f1", "f2"] {
            assert!(links.claim(form, at(1), Direction::Download).is_some());
        }
        links.finish("f1", End::Whole, at(2));
        links.finish("f2", End::Failed, at(2));
        assert_eq!(links.state_of_form("f1"), Some(State::Done));
        assert_eq!(links.state_of_form("f2"), Some(State::Failed));
        // What is over is not used again, whatever is told afterwards.
        links.finish("f1", End::Failed, at(3));
        links.finish("f2", End::Whole, at(3));
        assert_eq!(links.state_of_form("f1"), Some(State::Done));
        assert_eq!(links.state_of_form("f2"), Some(State::Failed));
    }

    #[test]
    fn links_that_are_over_make_room_for_new_ones_and_links_in_use_do_not() {
        // What counts as alive. (How many may be alive is the bound, and the
        // test of the seventeenth link stands on it.)
        let links = FileLinks::new();
        fill(&links, 4, at(0));
        assert_eq!(links.alive(at(1)), 4);
        assert_eq!(links.alive(at(life())), 0, "waiting links whose time is over do not count");
        assert!(links.claim("f0", at(1), Direction::Download).is_some());
        assert!(links.claim("f1", at(1), Direction::Download).is_some());
        // Links that are done, or failed, do not count.
        links.finish("f0", End::Whole, at(2));
        links.finish("f1", End::Failed, at(2));
        assert_eq!(links.alive(at(2)), 2, "the two that still wait");
        assert_eq!(links.alive(at(life() + 100)), 0);
        // A new link finds room where the old ones are over.
        assert!(make_one(&links, "later", "c1", at(life())).is_ok());
    }

    #[test]
    fn links_in_use_count_toward_the_sixteen_when_a_link_is_made() {
        let links = FileLinks::new();
        fill(&links, MAX_FILE_LINKS, at(0));
        for number in 0..MAX_FILE_LINKS {
            assert!(links.claim(&format!("f{number}"), at(1), Direction::Download).is_some());
        }
        // All of them are being used, and each holds a place.
        assert!(make_one(&links, "one-too-many", "c1", at(2)).is_err());
        // Also when their own time is over while they are still being used (a
        // transfer may outlive the ten minutes of its link).
        let after = at(life() + 100);
        assert_eq!(links.alive(after), MAX_FILE_LINKS);
        assert!(make_one(&links, "still-too-many", "c1", after).is_err());
    }

    #[test]
    fn the_links_of_a_connection_that_is_gone_are_gone_with_it() {
        let links = FileLinks::new();
        make_one(&links, "mine", "c1", at(0)).unwrap();
        make_one(&links, "also mine", "c1", at(0)).unwrap();
        make_one(&links, "theirs", "c2", at(0)).unwrap();
        assert!(links.claim("also mine", at(1), Direction::Download).is_some(), "even one that is in use");
        links.connection_gone("c1");
        assert_eq!(links.kept(), 1);
        assert!(links.peek("theirs", at(1)).is_some());
        assert!(
            links.peek("mine", at(1)).is_none()
                && links.claim("also mine", at(1), Direction::Download).is_none()
        );
    }

    // ---- what is looked up in a query ----

    #[test]
    fn the_ticket_is_the_first_value_named_ticket_in_a_query() {
        assert_eq!(ticket_of("ticket=ab12").as_deref(), Some("ab12"));
        assert_eq!(ticket_of("a=1&ticket=ab%2012&b=2").as_deref(), Some("ab 12"));
        assert_eq!(ticket_of("a=1&ticket=x&ticket=y").as_deref(), Some("x"));
        assert_eq!(ticket_of("tickets=ab12&Ticket=cd"), None);
        assert_eq!(ticket_of(""), None);
    }

    // ---- the header of a download ----

    #[test]
    fn a_name_is_written_into_the_header_so_that_nothing_in_it_can_end_the_header() {
        let header = |name: &str| content_disposition(name);
        assert_eq!(header("chart.png"), "attachment; filename*=UTF-8''chart.png");
        // Hangul: three bytes of UTF-8 for each syllable.
        assert_eq!(header("파일.txt"), "attachment; filename*=UTF-8''%ED%8C%8C%EC%9D%BC.txt");
        // A quote, a space, a line break, the characters of the encoding itself.
        assert_eq!(header("a \"b\".txt"), "attachment; filename*=UTF-8''a%20%22b%22.txt");
        assert_eq!(header("x\r\ny%z'(1)*"), "attachment; filename*=UTF-8''x%0D%0Ay%25z%27%281%29%2A");
        // What may stand as it is.
        assert_eq!(header("A-z_0.9~!#$&+^`|"), "attachment; filename*=UTF-8''A-z_0.9~!#$&+^`|");
    }

    #[test]
    fn the_separators_of_a_header_are_written_with_a_percent_too() {
        // (The case of the digits is another guard's: compared in lower case.)
        assert_eq!(
            content_disposition("a;b,c=d.txt").to_ascii_lowercase(),
            "attachment; filename*=utf-8''a%3bb%2cc%3dd.txt"
        );
    }

    // ---- the tool ----

    struct Scene {
        bench: Bench,
        session: String,
        work: PathBuf,
        /// The id of a connection of the store, which makes the links of `made`.
        maker: String,
    }

    fn scene_with(name: &str, settings: &str) -> Scene {
        let bench = bench(name, settings);
        let (session, work) = put_session(&bench);
        let new = tenawa_store::NewConnection::Key { name: "maker".to_string(), level: Level::Full };
        let maker = bench.remote.store().create_connection(new, bench.remote.now()).unwrap().0.id;
        Scene { bench, session, work, maker }
    }

    fn scene(name: &str) -> Scene {
        scene_with(name, OUTSIDE)
    }

    /// A session of the bench's fake engine started in a new folder with a
    /// file of 120 KiB in it: `(address, folder)`.
    fn put_session(bench: &Bench) -> (String, PathBuf) {
        let work = bench.root.join("work");
        std::fs::create_dir_all(work.join("out")).unwrap();
        std::fs::write(work.join("out/chart.png"), vec![7u8; 120 * 1024]).unwrap();
        let session = bench.fake.add_terminal(json!({"name": "agent", "cwd": work.display().to_string()}));
        (session, work)
    }

    fn app() -> Caller {
        Caller::connection("bot", Level::Full).with_connection_id("c1")
    }

    async fn ask(bench: &Bench, session: &str, path: Option<&str>) -> ToolResult {
        let mut input = json!({"action": "download", "id": session});
        if let Some(path) = path {
            input["path"] = json!(path);
        }
        bench.remote.dispatcher().call(&app(), "file_link", input).await
    }

    async fn made(scene: &Scene) -> (String, Value) {
        let caller = Caller::connection("bot", Level::Full).with_connection_id(scene.maker.as_str());
        let input = json!({"action": "download", "id": scene.session, "path": "out/chart.png"});
        let result = scene.bench.remote.dispatcher().call(&caller, "file_link", input).await.unwrap();
        let ticket = result["url"].as_str().unwrap().rsplit('=').next().unwrap().to_string();
        (ticket, result)
    }

    #[tokio::test]
    async fn a_link_is_made_for_a_file_of_the_start_folder_and_answers_with_its_address() {
        let scene = scene("made");
        let (ticket, result) = made(&scene).await;
        assert_eq!(
            result["url"].as_str().unwrap(),
            format!("https://tenawa.test/file?ticket={ticket}"),
            "{result}"
        );
        assert_eq!(result["name"], "chart.png");
        assert_eq!(result["bytes"], 120 * 1024);
        assert_eq!(result["expires_at"], rfc3339(scene.bench.remote.now() + TimeDelta::seconds(life())));
        assert_eq!(result.as_object().unwrap().len(), 4, "{result}");
        assert_eq!(scene.bench.remote.files().state_of(&ticket), Some(State::Waiting));
        // The same file by its full path is the same file.
        let full = scene.work.join("out").join("chart.png");
        let again = ask(&scene.bench, &scene.session, Some(full.to_str().unwrap())).await.unwrap();
        assert_eq!(again["bytes"], 120 * 1024);
    }

    #[tokio::test]
    async fn where_no_address_can_be_given_no_link_is_made() {
        // The entrance does not listen (what the entrance knows, not what the settings say).
        let scene = scene("not-listening");
        scene.bench.remote.set_bound(None);
        let refused = ask(&scene.bench, &scene.session, Some("out/chart.png")).await.unwrap_err();
        assert_eq!(refused.code, ErrorCode::Unsupported, "{refused:?}");

        // The settings close the entrance: a computer joined to a main one,
        // or the entrance switched off, whatever still listens.
        for closed in ["role = \"member\"\n", "[remote]\nenabled = false\n"] {
            let scene = scene_with("closed", &format!("{closed}{OUTSIDE}"));
            let refused = ask(&scene.bench, &scene.session, Some("out/chart.png")).await.unwrap_err();
            assert_eq!(refused.code, ErrorCode::Unsupported, "{closed}: {refused:?}");
        }

        // No outside address: nothing that opens from outside.
        let scene = scene_with("no-address", "");
        let refused = ask(&scene.bench, &scene.session, Some("out/chart.png")).await.unwrap_err();
        assert_eq!(refused.code, ErrorCode::Unsupported, "{refused:?}");
        assert_eq!(scene.bench.remote.files().kept(), 0);
    }

    #[tokio::test]
    async fn what_the_caller_or_the_engine_leaves_out_is_refused() {
        let scene = scene("left-out");
        let no_path = ask(&scene.bench, &scene.session, None).await.unwrap_err();
        assert_eq!(no_path.code, ErrorCode::InvalidInput, "{no_path:?}");
        assert!(no_path.message.contains("`path` is required"), "{no_path:?}");
        // An input of another action is not this one's, and the inputs are bounded.
        let dispatcher = scene.bench.remote.dispatcher();
        let caller = app();
        let call = |input: Value| dispatcher.call(&caller, "file_link", input);
        let upload = call(json!({"action": "upload", "id": scene.session, "path": "out/chart.png"}))
            .await
            .unwrap_err();
        assert_eq!(upload.code, ErrorCode::InvalidInput, "{upload:?}");
        let long_path = call(json!({"action": "download", "id": scene.session, "path": "p".repeat(4097)}));
        let long_path = long_path.await.unwrap_err();
        assert!(long_path.message.contains("1 to 4096 characters"), "{long_path:?}");
        let long_id =
            call(json!({"action": "download", "id": "i".repeat(201), "path": "x"})).await.unwrap_err();
        assert!(long_id.message.contains("1 to 200 characters"), "{long_id:?}");

        // An engine that does not say where the session was started.
        let bench = bench("no-folder", OUTSIDE);
        let session = bench.fake.add_terminal(json!({"name": "agent", "cwd": ""}));
        let refused = ask(&bench, &session, Some("out/chart.png")).await.unwrap_err();
        assert_eq!(refused.code, ErrorCode::EngineError, "{refused:?}");
        assert_eq!(bench.remote.files().kept() + scene.bench.remote.files().kept(), 0);
    }

    /// An engine that answers as the in-memory one does, and lets something
    /// happen when it is asked for the facts of a terminal: after the
    /// answer is made, before it is handed back.
    /// What is done once, while the engine is asked.
    type Meanwhile = Arc<StdMutex<Option<Box<dyn FnOnce() + Send>>>>;

    struct HappensWhileAsked {
        fake: Arc<FakeEngine>,
        meanwhile: Meanwhile,
    }

    impl Engine for HappensWhileAsked {
        fn call<'a>(
            &'a self,
            method: &'a str,
            params: Value,
            timeout: Option<Duration>,
        ) -> BoxFuture<'a, Result<Value, EngineError>> {
            Box::pin(async move {
                let answer = self.fake.call(method, params, timeout).await;
                if method == "terminal.get"
                    && let Some(meanwhile) = self.meanwhile.lock().unwrap().take()
                {
                    meanwhile();
                }
                answer
            })
        }

        fn subscribe(&self, options: SubscribeOptions) -> ChangeStream {
            self.fake.subscribe(options)
        }

        fn attach(&self, request: AttachRequest) -> BoxFuture<'_, Result<Attachment, EngineError>> {
            self.fake.attach(request)
        }
    }

    #[tokio::test]
    async fn a_session_that_had_finished_before_the_call_gets_no_link() {
        let scene = scene("finished-before");
        scene.bench.fake.finish(&scene.session, 0);
        let refused = ask(&scene.bench, &scene.session, Some("out/chart.png")).await.unwrap_err();
        assert_eq!(refused.code, ErrorCode::NotFound, "{refused:?}");
        assert_eq!(scene.bench.remote.files().kept(), 0);
    }

    #[tokio::test]
    async fn a_session_that_is_hidden_or_finished_while_the_engine_is_asked_gets_no_link() {
        for (what, hides) in [("hidden", true), ("finished", false)] {
            let meanwhile: Meanwhile = Arc::default();
            let wrapped = meanwhile.clone();
            let bench = bench_over(&format!("meanwhile-{what}"), OUTSIDE, |fake| {
                Arc::new(HappensWhileAsked { fake, meanwhile: wrapped })
            });
            let (session, _) = put_session(&bench);
            let (store, fake, address) = (bench.remote.store().clone(), bench.fake.clone(), session.clone());
            *meanwhile.lock().unwrap() = Some(Box::new(move || {
                if hides {
                    store.set_mark(Mark::Hidden, &address).unwrap();
                } else {
                    fake.finish(&address, 0);
                }
            }));
            let refused = ask(&bench, &session, Some("out/chart.png")).await.unwrap_err();
            assert_eq!(refused.code, ErrorCode::NotFound, "{what}: {refused:?}");
            assert!(
                meanwhile.lock().unwrap().is_none(),
                "{what}: the engine was asked while the hook was set"
            );
            assert_eq!(bench.remote.files().kept(), 0, "{what}");
        }
    }

    #[test]
    fn a_session_hidden_while_the_engine_is_asked_is_told_nothing_before_any_file_work_is_asked_of_the_pool()
    {
        runtime_with_the_pool_held().block_on(async {
            let meanwhile: Meanwhile = Arc::default();
            let wrapped = meanwhile.clone();
            let bench = bench_over("meanwhile-pool-held", OUTSIDE, |fake| {
                Arc::new(HappensWhileAsked { fake, meanwhile: wrapped })
            });
            let (session, _) = put_session(&bench);
            let (store, address) = (bench.remote.store().clone(), session.clone());
            *meanwhile.lock().unwrap() = Some(Box::new(move || {
                store.set_mark(Mark::Hidden, &address).unwrap();
            }));
            // The pool is held: a call that asked it for anything would wait.
            let _release = hold_the_pool().await;
            let told =
                tokio::time::timeout(Duration::from_secs(5), ask(&bench, &session, Some("out/chart.png")))
                    .await
                    .expect("the call was answered without the pool");
            assert_eq!(told.unwrap_err().code, ErrorCode::NotFound);
        });
    }

    /// Another computer's session, in a stand-in for the layer that joins
    /// computers: `mb` has one session, `t1`.
    struct WithAnotherComputer {
        this: tenawa_tools::ThisComputerOnly,
    }

    impl tenawa_tools::Computers for WithAnotherComputer {
        fn this_host(&self) -> &str {
            self.this.0.host()
        }

        fn hosts(&self) -> Vec<String> {
            vec![self.this.0.host().to_string(), "mb".to_string()]
        }

        fn sessions<'a>(
            &'a self,
            audience: tenawa_session::Audience,
            host: Option<&'a str>,
        ) -> BoxFuture<'a, Vec<tenawa_tools::ComputerSessions>> {
            Box::pin(async move {
                let mut answers = Vec::new();
                if host.is_none_or(|host| host == self.this.0.host()) {
                    answers.extend(tenawa_tools::Computers::sessions(&self.this, audience, host).await);
                }
                if host.is_none_or(|host| host == "mb") {
                    let terminal = tenawa_session::TerminalInput {
                        address: "t1".to_string(),
                        name: Some("remote".to_string()),
                        cwd: "/mb/work".to_string(),
                        ..tenawa_session::TerminalInput::default()
                    };
                    let marks = tenawa_session::HostContext { host: "mb".to_string(), ..Default::default() };
                    let agents = |_: &str, _: &[String]| None;
                    let mut sessions = tenawa_session::build_sessions(&marks, &[terminal], &agents, audience);
                    for row in &mut sessions.rows {
                        row.id = row.qualified_id();
                    }
                    answers.push(tenawa_tools::ComputerSessions {
                        host: "mb".to_string(),
                        sessions: Ok(sessions),
                    });
                }
                answers
            })
        }

        fn hidden(&self) -> BoxFuture<'_, ToolResult<tenawa_tools::HiddenSessions>> {
            Box::pin(async { Ok(tenawa_tools::HiddenSessions::new()) })
        }

        fn run<'a>(
            &'a self,
            _host: &'a str,
            _caller: &'a Caller,
            _tool: &'a str,
            _input: Value,
        ) -> BoxFuture<'a, ToolResult> {
            Box::pin(async { Err(ToolError::new(ErrorCode::Internal, "nothing is handed over here")) })
        }
    }

    #[tokio::test]
    async fn a_session_of_another_computer_gets_no_link() {
        let scene = scene("another-computer");
        let this = scene.bench.remote.dispatcher().context().this_computer().clone();
        let others = Arc::new(WithAnotherComputer { this: tenawa_tools::ThisComputerOnly(this) });
        let context = scene.bench.remote.dispatcher().context().clone().with_computers(others);
        let links = scene.bench.remote.files().clone();
        let dispatcher = tenawa_tools::Dispatcher::new(
            context,
            tenawa_tools::builtin_tools(tools(links.clone())).unwrap(),
        );
        let refused = dispatcher
            .call(&app(), "file_link", json!({"action": "download", "id": "mb/t1", "path": "out/chart.png"}))
            .await
            .unwrap_err();
        assert_eq!(refused.code, ErrorCode::Unsupported, "{refused:?}");
        assert_eq!(links.kept(), 0);
        // This computer's own session through the same stand-in is served.
        let own = dispatcher
            .call(
                &app(),
                "file_link",
                json!({"action": "download", "id": scene.session, "path": "out/chart.png"}),
            )
            .await;
        assert!(own.is_ok(), "{own:?}");
    }

    #[tokio::test]
    async fn the_seventeenth_link_is_refused_with_the_time_until_the_first_runs_out() {
        let scene = scene("seventeen");
        let first = scene.bench.remote.now();
        for _ in 0..MAX_FILE_LINKS {
            ask(&scene.bench, &scene.session, Some("out/chart.png")).await.unwrap();
            scene.bench.pass(10);
        }
        // The first was made 160 s ago.
        let refused = ask(&scene.bench, &scene.session, Some("out/chart.png")).await.unwrap_err();
        assert_eq!(refused.code, ErrorCode::SlowDown, "{refused:?}");
        assert_eq!(refused.to_json()["retry_after_s"], life() - 10 * i64::try_from(MAX_FILE_LINKS).unwrap());
        assert_eq!(scene.bench.remote.files().kept(), MAX_FILE_LINKS);
        // With less than a second left on the first, the answer is still to
        // try in a second.
        let almost = first + TimeDelta::seconds(life()) - TimeDelta::milliseconds(500);
        let refused = scene.bench.remote.files().make("x".to_string(), "c1", "t1", download(1), almost);
        assert_eq!(refused.unwrap_err().retry_after_s, 1);
    }

    // ---- the entrance asks the memory ----

    fn addresses(bench: &Bench) -> Addresses {
        Addresses::new(&bench.settings(), loopback(4100))
    }

    fn page_of(served: &Served) -> (u16, String) {
        match served {
            Served::Page { status, html } => (*status, html.clone()),
            Served::Wait { .. } => panic!("told to wait"),
            Served::Busy => panic!("all places busy"),
            Served::File(_) | Served::FarFile(_) => panic!("a file, no page"),
            Served::UploadPage(_) => panic!("the page of an upload, no page of a download"),
            Served::Said { status, text } => panic!("said {status}: {text}"),
        }
    }

    fn file_of(served: Served) -> Download {
        match served {
            Served::File(download) => *download,
            other => panic!("no file: {:?}", page_of(&other)),
        }
    }

    #[tokio::test]
    async fn a_page_shows_the_file_only_while_the_link_waits() {
        let scene = scene("page");
        let bench = &scene.bench;
        let (ticket, _) = made(&scene).await;
        let (settings, addresses) = (bench.settings(), addresses(bench));
        let look = |ticket: &str| page_of(&look(&bench.remote, &settings, &addresses, Some(ticket)));

        let (status, html) = look(&ticket);
        assert_eq!(status, 200);
        assert!(html.contains("chart.png") && html.contains("120.0 KiB"), "{html}");
        assert!(html.contains(&format!("action=\"https://tenawa.test/file?ticket={ticket}\"")), "{html}");

        // Unknown and being used: one and the same page.
        let unknown = look("0123456789abcdef0123456789abcdef");
        assert_eq!(unknown.0, 404);
        let (used, _) = made(&scene).await;
        assert!(
            bench
                .remote
                .files()
                .claim(&secret::form_of(&used), bench.remote.now(), Direction::Download)
                .is_some()
        );
        assert_eq!(look(&used), unknown, "being used");
    }

    #[tokio::test]
    async fn a_request_without_a_ticket_opens_nothing_either() {
        let scene = scene("no-ticket");
        let bench = &scene.bench;
        let (settings, addresses) = (bench.settings(), addresses(bench));
        let page = crate::remote::page::link_gone(Lang::of(&settings));
        assert_eq!(page_of(&look(&bench.remote, &settings, &addresses, None)), (404, page.clone()));
        assert_eq!(page_of(&take(&bench.remote, &settings, None).await), (404, page));
        // They count as requests with an address that opens nothing: the
        // bound is reached by them, the ones above included.
        for _ in 2..WRONG_TICKETS_PER_MINUTE {
            assert_eq!(page_of(&look(&bench.remote, &settings, &addresses, None)).0, 404);
        }
        assert!(matches!(take(&bench.remote, &settings, None).await, Served::Wait { .. }));
    }

    #[tokio::test]
    async fn a_file_that_is_not_the_one_of_the_link_is_not_opened() {
        let scene = scene("same-file");
        let dir = scene.bench.root.join("identity");
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("a.bin");
        let modified = SystemTime::UNIX_EPOCH + Duration::new(1_000_000_000, 500);
        let write = |path: &Path, bytes: &[u8]| {
            std::fs::write(path, bytes).unwrap();
            File::options().write(true).open(path).unwrap().set_modified(modified).unwrap();
        };
        let fresh = |bytes: &[u8]| {
            write(&path, bytes);
            Source::of(path.clone(), &std::fs::metadata(&path).unwrap())
        };

        assert!(fresh(b"0123456789").open_same().is_some(), "the file itself");

        // Another file in its place with the size and the time of the first.
        let was = fresh(b"0123456789");
        write(&dir.join("b.bin"), b"abcdefghij");
        std::fs::rename(dir.join("b.bin"), &path).unwrap();
        assert!(was.open_same().is_none(), "another inode");

        // The same file, longer, with the time put back.
        let was = fresh(b"0123456789");
        let mut file = File::options().append(true).open(&path).unwrap();
        std::io::Write::write_all(&mut file, b"!").unwrap();
        file.set_modified(modified).unwrap();
        assert!(was.open_same().is_none(), "another size");

        // The same size, changed a few seconds later, and a few nanoseconds later.
        for later in [Duration::new(1_000_000_005, 500), Duration::new(1_000_000_000, 700)] {
            let was = fresh(b"0123456789");
            File::options()
                .write(true)
                .open(&path)
                .unwrap()
                .set_modified(SystemTime::UNIX_EPOCH + later)
                .unwrap();
            assert!(was.open_same().is_none(), "changed at {later:?}");
        }

        // A symbolic link in its place that leads to the very same file.
        let was = fresh(b"0123456789");
        std::fs::rename(&path, dir.join("real.bin")).unwrap();
        std::os::unix::fs::symlink(dir.join("real.bin"), &path).unwrap();
        assert!(was.open_same().is_none(), "a symbolic link");
        std::fs::remove_file(&path).unwrap();

        // A named pipe in its place: opening it would wait for ever for a
        // writer, so it is not opened at all.
        let was = fresh(b"0123456789");
        std::fs::remove_file(&path).unwrap();
        assert!(std::process::Command::new("mkfifo").arg(&path).status().unwrap().success());
        let (sender, receiver) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let _ = sender.send(was.open_same().is_none());
        });
        assert_eq!(
            receiver.recv_timeout(Duration::from_secs(5)),
            Ok(true),
            "a pipe is not opened, and nothing waits"
        );
        std::fs::remove_file(&path).unwrap();

        // A folder in its place, and nothing in its place.
        let was = fresh(b"0123456789");
        std::fs::remove_file(&path).unwrap();
        std::fs::create_dir(&path).unwrap();
        assert!(was.open_same().is_none(), "a folder");
        std::fs::remove_dir(&path).unwrap();
        assert!(was.open_same().is_none(), "nothing");
    }

    #[tokio::test]
    async fn a_link_whose_file_is_gone_fails_and_gets_the_page_of_an_address_that_opens_nothing() {
        let scene = scene("file-gone");
        let bench = &scene.bench;
        let (ticket, _) = made(&scene).await;
        std::fs::remove_file(scene.work.join("out/chart.png")).unwrap();
        let settings = bench.settings();
        let taken = take(&bench.remote, &settings, Some(&ticket)).await;
        let (status, html) = page_of(&taken);
        assert_eq!(status, 404);
        assert_eq!(html, crate::remote::page::link_gone(Lang::of(&settings)));
        assert_eq!(bench.remote.files().state_of(&ticket), Some(State::Failed));
    }

    #[tokio::test]
    async fn a_file_is_sent_whole_and_the_link_is_done_and_one_line_is_written() {
        let scene = scene("sent");
        let bench = &scene.bench;
        let (ticket, _) = made(&scene).await;
        let settings = bench.settings();
        let download = file_of(take(&bench.remote, &settings, Some(&ticket)).await);
        assert_eq!((download.name.as_str(), download.size), ("chart.png", 120 * 1024));
        assert_eq!(bench.remote.files().state_of(&ticket), Some(State::Claimed));
        let bytes = download.body.collect().await.unwrap().to_bytes();
        assert_eq!(bytes.len(), 120 * 1024);
        assert!(bytes.iter().all(|byte| *byte == 7));
        assert_eq!(bench.remote.files().state_of(&ticket), Some(State::Done));
        let log = bench.log();
        assert_eq!(log.matches("file transfer ended").count(), 1, "{log}");
        assert!(log.contains("file transfer ended: download, 122880 bytes"), "{log}");
        assert!(!log.contains(&ticket) && !log.contains("chart") && !log.contains("tenawa.test"), "{log}");
    }

    #[tokio::test]
    async fn a_transfer_that_is_dropped_before_its_end_has_failed() {
        let scene = scene("dropped");
        let bench = &scene.bench;
        let settings = bench.settings();
        // Dropped before a byte, and after a piece.
        let (untouched, _) = made(&scene).await;
        drop(file_of(take(&bench.remote, &settings, Some(&untouched)).await));
        assert_eq!(bench.remote.files().state_of(&untouched), Some(State::Failed));

        let (cut, _) = made(&scene).await;
        let mut download = file_of(take(&bench.remote, &settings, Some(&cut)).await);
        let frame = download.body.frame().await.unwrap().unwrap().into_data().unwrap();
        assert!(frame.len() <= CHUNK, "{}", frame.len());
        let first = frame.len();
        drop(download);
        assert_eq!(bench.remote.files().state_of(&cut), Some(State::Failed));
        let log = bench.log();
        assert_eq!(log.matches("file transfer ended").count(), 2, "{log}");
        assert!(log.contains(" 0 bytes"), "{log}");
        assert!(log.contains(&format!(" {first} bytes")), "{log}");
    }

    #[tokio::test]
    async fn an_empty_file_is_sent_and_the_link_is_done() {
        let scene = scene("empty");
        let bench = &scene.bench;
        std::fs::write(scene.work.join("out/empty.txt"), b"").unwrap();
        let result = ask(bench, &scene.session, Some("out/empty.txt")).await.unwrap();
        let ticket = result["url"].as_str().unwrap().rsplit('=').next().unwrap().to_string();
        let settings = bench.settings();
        let download = file_of(take(&bench.remote, &settings, Some(&ticket)).await);
        assert_eq!(download.size, 0);
        assert!(download.body.collect().await.unwrap().to_bytes().is_empty());
        assert_eq!(bench.remote.files().state_of(&ticket), Some(State::Done));
    }

    #[tokio::test]
    async fn a_transfer_whose_last_piece_was_taken_is_done_without_being_asked_for_more() {
        // The connection may let go of a body once the size it promised is
        // written, without asking it whether there is more.
        let scene = scene("last-piece");
        let bench = &scene.bench;
        let (ticket, _) = made(&scene).await;
        let settings = bench.settings();
        let mut download = file_of(take(&bench.remote, &settings, Some(&ticket)).await);
        let mut taken = 0;
        while taken < download.size {
            let frame = download.body.frame().await.unwrap().unwrap();
            taken += u64::try_from(frame.into_data().unwrap().len()).unwrap();
        }
        drop(download);
        assert_eq!(bench.remote.files().state_of(&ticket), Some(State::Done));
        assert!(bench.log().contains(" 122880 bytes"), "{}", bench.log());
    }

    #[tokio::test]
    async fn a_link_of_a_session_that_is_hidden_when_the_button_is_pressed_fails() {
        let scene = scene("hidden-at-the-button");
        let bench = &scene.bench;
        let (ticket, _) = made(&scene).await;
        bench.remote.store().set_mark(Mark::Hidden, &scene.session).unwrap();
        let settings = bench.settings();
        let taken = take(&bench.remote, &settings, Some(&ticket)).await;
        assert_eq!(page_of(&taken).0, 404);
        assert_eq!(bench.remote.files().state_of(&ticket), Some(State::Failed));
    }

    /// Let the tasks that were woken run: a few turns, never a wait.
    async fn settle() {
        for _ in 0..10 {
            tokio::task::yield_now().await;
        }
    }

    #[tokio::test]
    async fn a_body_ends_its_answer_short_at_its_next_look_once_its_transfer_has_ended() {
        let scene = scene("body-looks");
        let bench = &scene.bench;
        let (ticket, _) = made(&scene).await;
        let settings = bench.settings();
        let mut download = file_of(take(&bench.remote, &settings, Some(&ticket)).await);
        assert!(download.body.frame().await.unwrap().is_ok(), "a piece while it is under way");
        // However it ended (here: by hand, as the clock and the watch do).
        download.body.transfer.end(false);
        assert!(download.body.frame().await.is_none(), "what is read next is the end");
        assert_eq!(bench.log().matches("file transfer ended").count(), 1, "{}", bench.log());
    }

    #[test]
    fn a_press_that_is_dropped_before_its_body_exists_leaves_its_link_failed() {
        // One thread for blocking work, held by the test: the press waits for
        // the file to be opened behind it, for as long as the test says, and
        // so it is certainly waiting when it is dropped.
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .max_blocking_threads(1)
            .build()
            .unwrap();
        runtime.block_on(async {
            let scene = scene("press-dropped");
            let bench = &scene.bench;
            let (ticket, _) = made(&scene).await;
            let settings = bench.settings();
            let (release, held) = std::sync::mpsc::channel::<()>();
            let holding = tokio::task::spawn_blocking(move || held.recv());
            let first_ready = {
                let mut pressing = Box::pin(take(&bench.remote, &settings, Some(&ticket)));
                std::future::poll_fn(|cx| {
                    Poll::Ready(std::future::Future::poll(pressing.as_mut(), cx).is_ready())
                })
                .await
            }; // dropped, as hyper drops the request of a client that went away
            assert!(!first_ready, "the press was waiting for the file to be opened when it was dropped");
            assert_eq!(bench.remote.files().state_of(&ticket), Some(State::Failed));
            release.send(()).unwrap();
            holding.await.unwrap().unwrap();
        });
    }

    /// A transfer under way: its link is taken and nothing was read yet; `(scene, ticket, body)`.
    ///
    /// The transfer's own task has run once when this returns, so its first
    /// wait is counted from here. Without that turn a test that moves the
    /// clock right away can move it before the task ever looked at it: `take`
    /// waits for nothing when the file was opened before its first look at
    /// the opening, and the task's first wait then starts after the move
    /// (seen on Linux, 2026-12-05: the revoke test found no ended transfer).
    async fn under_way(name: &str) -> (Scene, String, FileBody) {
        let scene = scene(name);
        let (ticket, _) = made(&scene).await;
        let settings = scene.bench.settings();
        let download = file_of(take(&scene.bench.remote, &settings, Some(&ticket)).await);
        settle().await;
        (scene, ticket, download.body)
    }

    #[tokio::test]
    async fn a_transfer_under_way_is_cut_within_the_check_interval_after_its_session_is_hidden() {
        tokio::time::pause();
        let (scene, ticket, _body) = under_way("cut-by-hiding").await;
        let bench = &scene.bench;
        // As long as nothing changed, the checks let it go on.
        tokio::time::advance(WATCH_EVERY * 3).await;
        settle().await;
        assert_eq!(bench.remote.files().state_of(&ticket), Some(State::Claimed));
        bench.remote.store().set_mark(Mark::Hidden, &scene.session).unwrap();
        tokio::time::advance(WATCH_EVERY + Duration::from_secs(1)).await;
        settle().await;
        assert_eq!(bench.remote.files().state_of(&ticket), Some(State::Failed));
    }

    #[tokio::test]
    async fn a_transfer_under_way_is_cut_within_the_check_interval_after_its_connection_is_revoked() {
        // Nothing reads the body: the watch is what cuts it.
        tokio::time::pause();
        let (scene, ticket, _body) = under_way("cut-by-revoking").await;
        let bench = &scene.bench;
        bench.remote.connection_gone(&scene.maker);
        tokio::time::advance(WATCH_EVERY + Duration::from_secs(1)).await;
        settle().await;
        assert!(bench.remote.files().state_of(&ticket).is_none(), "its link is gone with its connection");
        assert_eq!(
            bench.log().matches("file transfer ended").count(),
            1,
            "the transfer ended: {}",
            bench.log()
        );
    }

    #[tokio::test]
    async fn a_transfer_under_way_is_cut_within_the_check_interval_after_the_store_forgets_its_connection() {
        // What a revoke after a new assembly looks like: the connection is
        // taken out of the store's list, and the memory still keeps the link.
        tokio::time::pause();
        let (scene, ticket, _body) = under_way("cut-by-the-store").await;
        let bench = &scene.bench;
        tokio::time::advance(WATCH_EVERY * 3).await;
        settle().await;
        assert_eq!(bench.remote.files().state_of(&ticket), Some(State::Claimed), "admitted: it goes on");
        assert!(bench.remote.store().revoke_connection(&scene.maker).unwrap());
        assert!(bench.remote.files().holds(&secret::form_of(&ticket)), "the memory still keeps the link");
        tokio::time::advance(WATCH_EVERY + Duration::from_secs(1)).await;
        settle().await;
        assert_eq!(bench.remote.files().state_of(&ticket), Some(State::Failed));
    }

    #[tokio::test]
    async fn a_transfer_under_way_is_cut_within_the_check_interval_after_the_entrance_is_switched_off() {
        tokio::time::pause();
        let (scene, ticket, _body) = under_way("cut-by-switching-off").await;
        let bench = &scene.bench;
        tokio::time::advance(WATCH_EVERY * 3).await;
        settle().await;
        assert_eq!(bench.remote.files().state_of(&ticket), Some(State::Claimed), "admitted: it goes on");
        let settings = bench.remote.store().config_dir().join(tenawa_store::SETTINGS_FILE);
        std::fs::write(settings, format!("[remote]\nenabled = false\n{OUTSIDE}")).unwrap();
        tokio::time::advance(WATCH_EVERY + Duration::from_secs(1)).await;
        settle().await;
        assert_eq!(bench.remote.files().state_of(&ticket), Some(State::Failed));
    }

    #[tokio::test]
    async fn the_task_of_a_transfer_ends_with_the_transfer() {
        let scene = scene("task-ends");
        let bench = &scene.bench;
        let (ticket, _) = made(&scene).await;
        let settings = bench.settings();
        let before = Arc::strong_count(&bench.remote);
        let download = file_of(take(&bench.remote, &settings, Some(&ticket)).await);
        assert!(
            Arc::strong_count(&bench.remote) > before,
            "the task of the transfer holds the entrance's state"
        );
        let bytes = download.body.collect().await.unwrap().to_bytes().len();
        assert_eq!(bytes, 120 * 1024);
        settle().await;
        assert_eq!(Arc::strong_count(&bench.remote), before, "the task ended with the transfer");
    }

    #[tokio::test]
    async fn a_transfer_under_way_hands_over_nothing_more_once_its_connection_is_revoked() {
        // No time passes: the body looks at its link before every piece.
        let (scene, ticket, mut body) = under_way("stops-by-revoking").await;
        scene.bench.remote.connection_gone(&scene.maker);
        assert!(body.frame().await.is_none(), "no piece after the revoke");
        assert!(scene.bench.remote.files().state_of(&ticket).is_none());
    }

    /// The name a link of `path` saves its file under.
    async fn saved_as(scene: &Scene, path: &str) -> String {
        let result = ask(&scene.bench, &scene.session, Some(path)).await.unwrap();
        let ticket = result["url"].as_str().unwrap().rsplit('=').next().unwrap().to_string();
        let settings = scene.bench.settings();
        file_of(take(&scene.bench.remote, &settings, Some(&ticket)).await).name
    }

    #[tokio::test]
    async fn a_file_is_saved_under_its_name_without_the_marks_that_turn_a_name_around() {
        let scene = scene("sent-name");
        // A mark that turns the name around and one that cannot be seen, in the middle.
        std::fs::write(scene.work.join("out/a\u{202e}b\u{200b}c.txt"), b"x").unwrap();
        assert_eq!(saved_as(&scene, "out/a\u{202e}b\u{200b}c.txt").await, "abc.txt");
        // A name of nothing but such marks is saved under a plain name.
        std::fs::write(scene.work.join("out/\u{202e}\u{200b}"), b"x").unwrap();
        assert_eq!(saved_as(&scene, "out/\u{202e}\u{200b}").await, NAMELESS_DOWNLOAD);
        // So is a name of nothing but blanks.
        std::fs::write(scene.work.join("out/   "), b"x").unwrap();
        assert_eq!(saved_as(&scene, "out/   ").await, NAMELESS_DOWNLOAD);
    }

    /// A reader that never has anything.
    struct Nothing;

    impl AsyncRead for Nothing {
        fn poll_read(
            self: Pin<&mut Self>,
            _: &mut Context<'_>,
            _: &mut ReadBuf<'_>,
        ) -> Poll<std::io::Result<()>> {
            Poll::Pending
        }
    }

    /// A waker that counts how often it is woken.
    #[derive(Default)]
    struct Counting(std::sync::atomic::AtomicUsize);

    impl std::task::Wake for Counting {
        fn wake(self: Arc<Self>) {
            self.0.fetch_add(1, Ordering::SeqCst);
        }
    }

    #[tokio::test]
    async fn the_end_of_a_transfer_wakes_whoever_waits_for_its_body() {
        let scene = scene("wakes");
        let bench = &scene.bench;
        let (ticket, _) = made(&scene).await;
        let form = secret::form_of(&ticket);
        assert!(bench.remote.files().claim(&form, bench.remote.now(), Direction::Download).is_some());
        let slot = bench.remote.files().slot().unwrap();
        let ending = Ending::of(&bench.remote, form, Direction::Download);
        let transfer = Transfer::begin(slot, ending, || true).body();
        let mut body = FileBody::over(Nothing, 10, transfer.clone());
        let woken = Arc::new(Counting::default());
        let waker = Waker::from(woken.clone());
        let mut cx = Context::from_waker(&waker);
        assert!(Pin::new(&mut body).poll_frame(&mut cx).is_pending());
        assert_eq!(woken.0.load(Ordering::SeqCst), 0);
        transfer.end(false);
        assert_eq!(woken.0.load(Ordering::SeqCst), 1, "the reader is told that there is nothing more");
    }

    #[tokio::test]
    async fn a_transfer_whose_file_gave_out_is_cut_short() {
        let scene = scene("gave-out");
        let bench = &scene.bench;
        let (ticket, _) = made(&scene).await;
        let settings = bench.settings();
        let download = file_of(take(&bench.remote, &settings, Some(&ticket)).await);
        File::options().write(true).open(scene.work.join("out/chart.png")).unwrap().set_len(1000).unwrap();
        let mut sent = 0;
        let mut body = download.body;
        for _ in 0..10 {
            match body.frame().await {
                Some(Ok(frame)) => sent += frame.into_data().map_or(0, |data| data.len()),
                _ => break,
            }
        }
        assert_eq!(sent, 1000, "what was left of it");
        assert_eq!(bench.remote.files().state_of(&ticket), Some(State::Failed));
    }

    /// A reader that cannot read.
    struct Unreadable;

    impl AsyncRead for Unreadable {
        fn poll_read(
            self: Pin<&mut Self>,
            _: &mut Context<'_>,
            _: &mut ReadBuf<'_>,
        ) -> Poll<std::io::Result<()>> {
            Poll::Ready(Err(std::io::Error::other("cannot be read")))
        }
    }

    #[tokio::test]
    async fn a_transfer_whose_file_cannot_be_read_is_cut_and_has_failed() {
        let scene = scene("no-read");
        let bench = &scene.bench;
        let (ticket, _) = made(&scene).await;
        let form = secret::form_of(&ticket);
        assert!(bench.remote.files().claim(&form, bench.remote.now(), Direction::Download).is_some());
        let slot = bench.remote.files().slot().unwrap();
        let ending = Ending::of(&bench.remote, form, Direction::Download);
        let mut body = FileBody::over(Unreadable, 1000, Transfer::begin(slot, ending, || true).body());
        assert!(body.frame().await.is_none(), "nothing could be sent, and the body is at its end");
        assert_eq!(bench.remote.files().state_of(&ticket), Some(State::Failed));
        assert!(bench.log().contains(" 0 bytes"), "{}", bench.log());
    }

    #[tokio::test]
    async fn a_fifth_transfer_waits_for_a_place_and_leaves_its_link_waiting() {
        let scene = scene("places");
        let bench = &scene.bench;
        let settings = bench.settings();
        let mut held = Vec::new();
        for _ in 0..MAX_TRANSFERS {
            let (ticket, _) = made(&scene).await;
            held.push(file_of(take(&bench.remote, &settings, Some(&ticket)).await));
        }
        let (fifth, _) = made(&scene).await;
        assert!(matches!(take(&bench.remote, &settings, Some(&fifth)).await, Served::Busy));
        assert_eq!(
            bench.remote.files().state_of(&fifth),
            Some(State::Waiting),
            "not used up by being turned away"
        );
        // (That a place is free again when a transfer ends is looked at with the
        // clock, in the test of a transfer nobody reads.)
        assert_eq!(held.len(), MAX_TRANSFERS);
    }

    // ---- hidden sessions ----

    #[tokio::test]
    async fn a_session_that_ended_hidden_or_whose_marks_cannot_be_read_is_out_of_sight() {
        let scene = scene("out-of-sight");
        let bench = &scene.bench;
        let session = scene.session.as_str();
        let before = bench.remote.now();
        assert!(!out_of_sight(&bench.remote, session, before), "a session nobody hid");

        // Hidden, and then ended: the mark is forgotten and an entry stays.
        bench.pass(60);
        let store = bench.remote.store();
        store.set_mark(Mark::Hidden, session).unwrap();
        assert!(store.forget_ended_mark(Mark::Hidden, session, bench.remote.now()).unwrap());
        assert!(store.marked(Mark::Hidden).unwrap().is_empty(), "no mark is left");
        assert!(out_of_sight(&bench.remote, session, before), "a link made before it ended");

        // The marks cannot be read: nothing is known, nothing is shown.
        let other = scene_with("unreadable", OUTSIDE);
        std::fs::write(other.bench.root.join("data/marks.json"), "not json").unwrap();
        assert!(out_of_sight(&other.bench.remote, &other.session, other.bench.remote.now()));
    }

    /// Count `times` requests as wrong addresses, so that the next one is the last that is answered.
    fn fill_the_count(bench: &Bench, times: u32) {
        for _ in 0..times {
            bench.remote.limits().wrong_ticket(bench.remote.now()).unwrap();
        }
    }

    #[tokio::test]
    async fn the_page_of_a_hidden_sessions_link_is_the_page_of_an_unknown_address_and_is_counted_like_it() {
        let scene = scene("hidden-page");
        let bench = &scene.bench;
        let (ticket, _) = made(&scene).await;
        bench.remote.store().set_mark(Mark::Hidden, &scene.session).unwrap();
        let (settings, addresses) = (bench.settings(), addresses(bench));
        let lang = Lang::of(&settings);
        let look = || look(&bench.remote, &settings, &addresses, Some(&ticket));
        // Before the bound: the page of an address that opens nothing, and
        // it is the last that is answered...
        fill_the_count(bench, WRONG_TICKETS_PER_MINUTE - 1);
        assert_eq!(page_of(&look()), (404, page::link_gone(lang)));
        // ... after the bound it is the same answer as for an unknown address.
        assert!(matches!(look(), Served::Wait { .. }), "the first was counted");
        assert!(matches!(wrong(&bench.remote, lang, bench.remote.now()), Served::Wait { .. }));
    }

    #[tokio::test]
    async fn the_button_of_a_hidden_sessions_link_is_the_page_of_an_unknown_address_and_is_counted_like_it() {
        let scene = scene("hidden-button");
        let bench = &scene.bench;
        let (ticket, _) = made(&scene).await;
        bench.remote.store().set_mark(Mark::Hidden, &scene.session).unwrap();
        let settings = bench.settings();
        let lang = Lang::of(&settings);
        fill_the_count(bench, WRONG_TICKETS_PER_MINUTE - 1);
        // The press is the last that is answered, and it is counted. (The
        // link has failed, so that the next press is a wrong address by
        // itself: what is looked at is that this one was counted.)
        assert_eq!(
            page_of(&take(&bench.remote, &settings, Some(&ticket)).await),
            (404, page::link_gone(lang))
        );
        assert!(matches!(wrong(&bench.remote, lang, bench.remote.now()), Served::Wait { .. }));
    }

    // ---- the folder a file must lie in ----

    #[tokio::test]
    async fn a_file_of_a_folder_whose_name_begins_like_the_start_folder_is_outside_it() {
        let scene = scene("sibling");
        let root = scene.bench.root.join("sibling-case");
        let (repo, evil) = (root.join("repo"), root.join("repo-evil"));
        std::fs::create_dir_all(&repo).unwrap();
        std::fs::create_dir_all(&evil).unwrap();
        std::fs::write(repo.join("mine.txt"), b"mine").unwrap();
        std::fs::write(evil.join("theirs.txt"), b"theirs").unwrap();
        assert!(resolve(&repo, "mine.txt").is_ok());
        let by_dots = resolve(&repo, "../repo-evil/theirs.txt").unwrap_err();
        assert_eq!(by_dots.code, ErrorCode::InvalidInput, "{by_dots:?}");
        assert!(by_dots.message.contains("outside the folder"), "{by_dots:?}");
        let full = evil.join("theirs.txt").display().to_string();
        let by_full_path = resolve(&repo, &full).unwrap_err();
        assert!(by_full_path.message.contains("outside the folder"), "{by_full_path:?}");
    }

    #[tokio::test]
    async fn a_start_folder_that_is_itself_a_symbolic_link_holds_the_files_it_leads_to() {
        let scene = scene("linked-start");
        let root = scene.bench.root.join("linked-start-case");
        let real = root.join("real");
        std::fs::create_dir_all(&real).unwrap();
        std::fs::write(real.join("a.txt"), b"a").unwrap();
        let start = root.join("start");
        std::os::unix::fs::symlink(&real, &start).unwrap();
        // The file is looked at by its real path; the folder it must lie in
        // is the real one too, whatever way the session was started in it.
        let source = resolve(&start, "a.txt").unwrap();
        assert_eq!(source.name(), "a.txt");
        assert!(resolve(&start, &real.join("a.txt").display().to_string()).is_ok());
    }

    // ---- connections that are gone ----

    #[tokio::test]
    async fn a_connection_that_is_removed_takes_its_links_with_it() {
        // A login that is dropped by the entrance (its approval never collected).
        let bench = bench("removed", "");
        make_one(bench.remote.files(), "mine", "c9", bench.remote.now()).unwrap();
        make_one(bench.remote.files(), "theirs", "c8", bench.remote.now()).unwrap();
        bench.remote.revoke_quietly("c9");
        assert!(bench.remote.files().peek("mine", bench.remote.now()).is_none());
        assert!(bench.remote.files().peek("theirs", bench.remote.now()).is_some());
    }

    #[tokio::test]
    async fn a_login_that_can_no_longer_be_renewed_takes_its_links_with_it() {
        let bench = bench("lapsed-links", "[login]\naccess_ttl_s = 60\nrefresh_ttl_s = 600\n");
        let _ = bench.logged_in();
        let id = bench.connections()[0].id.clone();
        // Made after half of the login's time: it has not run out by itself
        // when the login goes.
        bench.pass(300);
        make_one(bench.remote.files(), "mine", &id, bench.remote.now()).unwrap();
        bench.pass(300);
        make_one(bench.remote.files(), "theirs", "c8", bench.remote.now()).unwrap();
        bench.remote.sweep();
        assert!(bench.connections().is_empty(), "the login was removed");
        assert!(bench.remote.files().state_of_form("mine").is_none());
        assert!(bench.remote.files().state_of_form("theirs").is_some());
    }

    #[tokio::test]
    async fn the_sweep_forgets_what_ran_out_and_leaves_what_is_in_use() {
        let bench = bench("swept", "");
        let links = bench.remote.files();
        let now = bench.remote.now();
        for form in ["waits", "used", "done", "failed", "late"] {
            make_one(links, form, "c1", now).unwrap();
        }
        for form in ["used", "done", "failed"] {
            assert!(links.claim(form, now, Direction::Download).is_some());
        }
        links.finish("done", End::Whole, now);
        links.finish("failed", End::Failed, now);
        bench.pass(u64::try_from(life()).unwrap() - 1);
        let later = bench.remote.now();
        make_one(links, "newer", "c1", later).unwrap();
        bench.remote.sweep();
        assert_eq!(links.kept(), 6, "nothing has run out yet: `done` and `failed` stay until their time");
        bench.pass(1);
        bench.remote.sweep();
        let mut left: Vec<&str> = ["waits", "used", "done", "failed", "late", "newer"]
            .into_iter()
            .filter(|form| links.state_of_form(form).is_some())
            .collect();
        left.sort_unstable();
        assert_eq!(left, ["newer", "used"], "a link in use stays; the newer one has not run out");
    }

    // ================ uploads ================

    /// The sender of a body: what it sends, when the test sends it. Dropping
    /// the sender is the end of the body; an `Err` is a body that breaks.
    type Sender = tokio::sync::mpsc::UnboundedSender<std::io::Result<Bytes>>;

    /// The body of a request as `receive` reads it: the frames the test
    /// sends, and the length it declares (`None`: no length, as with a
    /// chunked body).
    struct Fed {
        frames: tokio::sync::mpsc::UnboundedReceiver<std::io::Result<Bytes>>,
        declared: Option<u64>,
    }

    impl Body for Fed {
        type Data = Bytes;
        type Error = std::io::Error;

        fn poll_frame(
            mut self: Pin<&mut Self>,
            cx: &mut Context<'_>,
        ) -> Poll<Option<Result<Frame<Bytes>, std::io::Error>>> {
            self.frames.poll_recv(cx).map(|item| item.map(|frame| frame.map(Frame::data)))
        }

        fn size_hint(&self) -> SizeHint {
            self.declared.map_or_else(SizeHint::default, SizeHint::with_exact)
        }
    }

    fn fed(declared: Option<u64>) -> (Sender, Fed) {
        let (sender, frames) = tokio::sync::mpsc::unbounded_channel();
        (sender, Fed { frames, declared })
    }

    /// A body that says whether anybody looked at it.
    struct Spy(Arc<std::sync::atomic::AtomicBool>);

    impl Body for Spy {
        type Data = Bytes;
        type Error = std::io::Error;

        fn poll_frame(
            self: Pin<&mut Self>,
            _: &mut Context<'_>,
        ) -> Poll<Option<Result<Frame<Bytes>, std::io::Error>>> {
            self.0.store(true, Ordering::SeqCst);
            Poll::Ready(None)
        }

        fn size_hint(&self) -> SizeHint {
            SizeHint::with_exact(10)
        }
    }

    fn bytes_of(length: usize) -> Bytes {
        Bytes::from((0..length).map(|index| u8::try_from(index * 7 % 251).unwrap()).collect::<Vec<u8>>())
    }

    fn maker_caller(scene: &Scene) -> Caller {
        Caller::connection("bot", Level::Full).with_connection_id(scene.maker.as_str())
    }

    /// An upload link made by the connection of the scene: `(ticket, request, the answer)`.
    async fn upload_link(scene: &Scene) -> (String, String, Value) {
        let input = json!({"action": "upload", "id": scene.session});
        let answer = scene.bench.remote.dispatcher().call(&maker_caller(scene), "file_link", input).await;
        let answer = answer.unwrap();
        let ticket = answer["url"].as_str().unwrap().rsplit('=').next().unwrap().to_string();
        let request = answer["request"].as_str().unwrap().to_string();
        (ticket, request, answer)
    }

    /// `status` of `request`, asked by the connection of the scene.
    async fn status_of(scene: &Scene, request: &str) -> ToolResult {
        let input = json!({"action": "status", "request": request});
        scene.bench.remote.dispatcher().call(&maker_caller(scene), "file_link", input).await
    }

    /// The press of an upload: `receive` as its own task.
    fn put(scene: &Scene, ticket: &str, name: Option<&str>, body: Fed) -> tokio::task::JoinHandle<Served> {
        let (remote, settings) = (scene.bench.remote.clone(), scene.bench.settings());
        let (ticket, name) = (ticket.to_string(), name.map(str::to_string));
        tokio::spawn(async move { receive(&remote, &settings, Some(&ticket), name.as_deref(), body).await })
    }

    /// What the request of a `put` answered, within a bound (a request that is
    /// never answered fails the test instead of hanging it).
    async fn answered(task: tokio::task::JoinHandle<Served>) -> Served {
        tokio::time::timeout(Duration::from_secs(20), task)
            .await
            .unwrap_or_else(|_| panic!("the request was never answered"))
            .unwrap()
    }

    /// The request of a `put` has ended: nothing is asked of its answer.
    async fn ended(task: tokio::task::JoinHandle<Served>) {
        answered(task).await;
    }

    /// Wait, within a bound, until `cond` holds. (A pause that does not use the
    /// blocking pool, which a test may hold, nor the clock, which it may have
    /// stopped.)
    async fn until(what: &str, mut cond: impl FnMut() -> bool) {
        for _ in 0..5000 {
            if cond() {
                return;
            }
            tokio::task::yield_now().await;
            std::thread::sleep(Duration::from_millis(1));
        }
        panic!("{what} never happened");
    }

    /// The names in a folder once no piece is left in it: a piece that is not put in
    /// place is removed in the blocking pool, a moment after the request that had it.
    async fn names_after(folder: &Path) -> Vec<String> {
        for _ in 0..5000 {
            if !names_in(folder).iter().any(|name| is_a_piece(name)) {
                break;
            }
            tokio::task::yield_now().await;
            std::thread::sleep(Duration::from_millis(1));
        }
        names_in(folder)
    }

    /// What a short plain answer said: `(status, text)`.
    fn plainly(served: Served) -> (u16, &'static str) {
        match served {
            Served::Said { status, text } => (status, text),
            other => panic!("not a short answer: {}", plainly_page(&other)),
        }
    }

    /// The names in a folder, sorted.
    fn names_in(folder: &Path) -> Vec<String> {
        let mut names: Vec<String> = std::fs::read_dir(folder)
            .map(|entries| {
                entries.map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned()).collect()
            })
            .unwrap_or_default();
        names.sort();
        names
    }

    fn received_of(scene: &Scene) -> PathBuf {
        scene.work.join("tenawa-received")
    }

    /// Whether a name in the folder is a piece and not a saved file: a saved
    /// file begins with the digits of a time. (Not by the piece's own prefix:
    /// what a piece is called is the business of one test.)
    fn is_a_piece(name: &str) -> bool {
        !name.starts_with(|character: char| character.is_ascii_digit())
    }

    /// The piece of an upload under way, if one is in the folder.
    fn piece_in(folder: &Path) -> Option<String> {
        names_in(folder).into_iter().find(|name| is_a_piece(name))
    }

    /// Empty the place of `tenawa-received` (what a test makes of it is made
    /// after the link, which leaves nothing there: a test does not lean on that).
    fn clear_received(scene: &Scene) {
        let _ = std::fs::remove_dir(received_of(scene));
    }

    /// An upload under way: its link is claimed, one piece of 1000 bytes was
    /// written, and the sender has more to say (the sender is returned).
    async fn upload_under_way(
        name: &str,
    ) -> (Scene, String, String, Sender, tokio::task::JoinHandle<Served>) {
        let scene = scene(name);
        let (ticket, request, _) = upload_link(&scene).await;
        let (sender, body) = fed(None);
        let task = put(&scene, &ticket, Some("under-way.bin"), body);
        sender.send(Ok(bytes_of(1000))).unwrap();
        let folder = received_of(&scene);
        until("a piece of 1000 bytes", || {
            piece_in(&folder)
                .is_some_and(|name| std::fs::metadata(folder.join(name)).is_ok_and(|m| m.len() == 1000))
        })
        .await;
        assert_eq!(scene.bench.remote.files().state_of(&ticket), Some(State::Claimed), "under way");
        (scene, ticket, request, sender, task)
    }

    // ---- making an upload link ----

    #[tokio::test]
    async fn an_upload_link_answers_with_its_address_a_request_its_folder_and_its_time() {
        let scene = scene("up-made");
        let (ticket, request, answer) = upload_link(&scene).await;
        let mut keys: Vec<&str> = answer.as_object().unwrap().keys().map(String::as_str).collect();
        keys.sort_unstable();
        assert_eq!(keys, ["expires_at", "folder", "request", "url"], "{answer}");
        for key in keys {
            assert!(!tenawa_tools::redact::names_a_secret(key), "{key} reads as the name of a secret");
        }
        assert_eq!(answer["url"].as_str().unwrap(), format!("https://tenawa.test/file?ticket={ticket}"));
        assert_ne!(request, ticket, "the request is not the ticket");
        assert_eq!(answer["expires_at"], rfc3339(scene.bench.remote.now() + TimeDelta::seconds(life())));
        // The folder is not made by making a link.
        assert!(!received_of(&scene).exists(), "a link nobody uses leaves nothing behind");
        assert_eq!(scene.bench.remote.files().state_of(&ticket), Some(State::Waiting));
    }

    #[tokio::test]
    async fn the_folder_of_a_start_folder_that_is_a_link_is_the_one_it_leads_to() {
        let scene = scene("up-linked-start");
        let linked = scene.bench.root.join("linked-start");
        std::os::unix::fs::symlink(&scene.work, &linked).unwrap();
        let session =
            scene.bench.fake.add_terminal(json!({"name": "linked", "cwd": linked.display().to_string()}));
        let input = json!({"action": "upload", "id": session});
        let answer =
            scene.bench.remote.dispatcher().call(&maker_caller(&scene), "file_link", input).await.unwrap();
        let start = std::fs::canonicalize(&scene.work).unwrap();
        assert_eq!(answer["folder"].as_str().unwrap(), start.join("tenawa-received").to_str().unwrap());
    }

    #[tokio::test]
    async fn a_session_whose_start_folder_is_gone_gets_no_upload_link() {
        let scene = scene("up-no-start");
        std::fs::remove_dir_all(&scene.work).unwrap();
        let input = json!({"action": "upload", "id": scene.session});
        let refused = scene.bench.remote.dispatcher().call(&maker_caller(&scene), "file_link", input).await;
        assert_eq!(refused.unwrap_err().code, ErrorCode::InvalidInput);
    }

    /// `upload` of `id` as `caller`, through the dispatcher of the scene.
    async fn upload_by(scene: &Scene, caller: &Caller, id: &str) -> ToolResult {
        let input = json!({"action": "upload", "id": id});
        scene.bench.remote.dispatcher().call(caller, "file_link", input).await
    }

    #[tokio::test]
    async fn an_upload_link_is_refused_where_a_download_link_is_and_in_the_same_order() {
        let scene = scene("up-refusals");
        let view = Caller::connection("reader", Level::View).with_connection_id(scene.maker.as_str());
        let refused = upload_by(&scene, &view, &scene.session).await.unwrap_err();
        assert_eq!(refused.code, ErrorCode::ForbiddenLevel);
        // Where a link can be made at all comes before the session is looked at.
        scene.bench.remote.set_bound(None);
        let refused = upload_by(&scene, &maker_caller(&scene), "no-such-session").await.unwrap_err();
        assert_eq!(refused.code, ErrorCode::Unsupported, "the entrance does not listen: {refused:?}");
        scene.bench.remote.set_bound(Some(loopback(4100)));
        for settings in [
            format!("role = \"member\"\n{OUTSIDE}"),
            format!("[remote]\nenabled = false\n{OUTSIDE}"),
            String::new(),
        ] {
            let other = scene_with("up-closed", &settings);
            let refused = upload_by(&other, &maker_caller(&other), "no-such-session").await.unwrap_err();
            assert_eq!(refused.code, ErrorCode::Unsupported, "{settings:?}: {refused:?}");
        }
        // The session: one that is not there, a hidden one and a finished one.
        let refused = upload_by(&scene, &maker_caller(&scene), "no-such-session").await.unwrap_err();
        assert_eq!(refused.code, ErrorCode::NotFound);
        scene.bench.remote.store().set_mark(Mark::Hidden, &scene.session).unwrap();
        let refused = upload_by(&scene, &maker_caller(&scene), &scene.session).await.unwrap_err();
        assert_eq!(refused.code, ErrorCode::NotFound, "hidden");
        scene.bench.remote.store().clear_mark(Mark::Hidden, &scene.session).unwrap();
        scene.bench.fake.finish(&scene.session, 0);
        let refused = upload_by(&scene, &maker_caller(&scene), &scene.session).await.unwrap_err();
        assert_eq!(refused.code, ErrorCode::NotFound, "finished");
        assert_eq!(scene.bench.remote.files().kept(), 0);

        // A session of another computer.
        let scene = scene_with("up-another", OUTSIDE);
        let this = scene.bench.remote.dispatcher().context().this_computer().clone();
        let others = Arc::new(WithAnotherComputer { this: tenawa_tools::ThisComputerOnly(this) });
        let context = scene.bench.remote.dispatcher().context().clone().with_computers(others);
        let links = scene.bench.remote.files().clone();
        let dispatcher = tenawa_tools::Dispatcher::new(
            context,
            tenawa_tools::builtin_tools(tools(links.clone())).unwrap(),
        );
        let input = json!({"action": "upload", "id": "mb/t1"});
        let refused = dispatcher.call(&maker_caller(&scene), "file_link", input).await.unwrap_err();
        assert_eq!(refused.code, ErrorCode::Unsupported, "{refused:?}");
        assert_eq!(links.kept(), 0);

        // An engine that does not say where the session was started.
        let bench = bench("up-no-folder", OUTSIDE);
        let session = bench.fake.add_terminal(json!({"name": "agent", "cwd": ""}));
        let scene = Scene { bench, session, work: PathBuf::new(), maker: "c1".to_string() };
        let refused = upload_by(&scene, &app(), &scene.session).await.unwrap_err();
        assert_eq!(refused.code, ErrorCode::EngineError, "{refused:?}");

        // A session that is hidden, or finished, while the engine is asked.
        for (what, hides) in [("hidden", true), ("finished", false)] {
            let meanwhile: Meanwhile = Arc::default();
            let wrapped = meanwhile.clone();
            let bench = bench_over(&format!("up-meanwhile-{what}"), OUTSIDE, |fake| {
                Arc::new(HappensWhileAsked { fake, meanwhile: wrapped })
            });
            let (session, work) = put_session(&bench);
            let (store, fake, address) = (bench.remote.store().clone(), bench.fake.clone(), session.clone());
            *meanwhile.lock().unwrap() = Some(Box::new(move || {
                if hides {
                    store.set_mark(Mark::Hidden, &address).unwrap();
                } else {
                    fake.finish(&address, 0);
                }
            }));
            let scene = Scene { bench, session, work, maker: "c1".to_string() };
            let refused = upload_by(&scene, &app(), &scene.session).await.unwrap_err();
            assert_eq!(refused.code, ErrorCode::NotFound, "{what}: {refused:?}");
            assert!(
                meanwhile.lock().unwrap().is_none(),
                "{what}: the engine was asked while the hook was set"
            );
            assert_eq!(scene.bench.remote.files().kept(), 0, "{what}");
        }
    }

    #[tokio::test]
    async fn the_inputs_of_an_action_are_its_own_and_another_actions_are_refused_not_ignored() {
        let scene = scene("up-inputs");
        let dispatcher = scene.bench.remote.dispatcher();
        let caller = maker_caller(&scene);
        let call = |input: Value| dispatcher.call(&caller, "file_link", input);
        let session = &scene.session;
        // Each of these gives the action an input of another action.
        for (input, key) in [
            (json!({"action": "upload", "id": session, "request": "abc"}), "request"),
            (
                json!({"action": "download", "id": session, "path": "out/chart.png", "request": "abc"}),
                "request",
            ),
            (json!({"action": "status", "request": "abc", "id": session}), "id"),
            (json!({"action": "status", "request": "abc", "path": "out/chart.png"}), "path"),
        ] {
            let refused = call(input.clone()).await.unwrap_err();
            assert_eq!(refused.code, ErrorCode::InvalidInput, "{input}");
            assert!(refused.message.contains(&format!("`{key}`")), "{input}: {refused:?}");
        }
        assert_eq!(scene.bench.remote.files().kept(), 0, "nothing was made");
        // What each action asks for comes before who asks: an inside caller that leaves it out is told so.
        for (input, key) in [
            (json!({"action": "download", "path": "out/chart.png"}), "id"),
            (json!({"action": "upload"}), "id"),
            (json!({"action": "status"}), "request"),
        ] {
            let refused = dispatcher.call(&Caller::cli(), "file_link", input.clone()).await.unwrap_err();
            assert_eq!(refused.code, ErrorCode::InvalidInput, "{input}");
            assert_eq!(refused.message, format!("`{key}` is required."), "{input}");
        }
        // What each action asks for.
        for (input, key) in [
            (json!({"action": "download", "path": "out/chart.png"}), "id"),
            (json!({"action": "upload"}), "id"),
            (json!({"action": "status"}), "request"),
        ] {
            let refused = call(input.clone()).await.unwrap_err();
            assert_eq!(refused.code, ErrorCode::InvalidInput, "{input}");
            assert_eq!(refused.message, format!("`{key}` is required."), "{input}");
        }
    }

    // ---- the memory of uploads ----

    fn received(name: &str) -> Received {
        Received {
            path: PathBuf::from("/nowhere/tenawa-received").join(name),
            name: name.to_string(),
            bytes: 10,
        }
    }

    fn make_up(
        links: &FileLinks,
        form: &str,
        request: &str,
        maker: &str,
        now: DateTime<Utc>,
    ) -> Result<DateTime<Utc>, Full> {
        links.make_upload(
            form.to_string(),
            request.to_string(),
            maker,
            "t1",
            PathBuf::from("/nowhere/tenawa-received"),
            now,
        )
    }

    #[test]
    fn an_upload_link_counts_toward_the_same_sixteen_and_lives_the_same_ten_minutes() {
        let links = FileLinks::new();
        for number in 0..MAX_FILE_LINKS / 2 {
            make_one(&links, &format!("d{number}"), "c1", at(0)).unwrap();
        }
        for number in 0..MAX_FILE_LINKS / 2 - 1 {
            assert_eq!(
                make_up(&links, &format!("u{number}"), &format!("r{number}"), "c1", at(0)),
                Ok(at(life()))
            );
        }
        // The sixteenth is the last, whichever way it goes; the next is turned away.
        assert!(make_up(&links, "last", "rl", "c1", at(0)).is_ok());
        let refused = make_up(&links, "one-too-many", "rm", "c1", at(1)).unwrap_err();
        assert_eq!(refused.retry_after_s, u64::try_from(life() - 1).unwrap());
        assert!(make_one(&links, "also-too-many", "c1", at(1)).is_err());
    }

    #[test]
    fn a_claim_takes_a_link_only_in_its_own_direction_and_leaves_the_other_as_it_is() {
        let links = FileLinks::new();
        make_one(&links, "down", "c1", at(0)).unwrap();
        make_up(&links, "up", "r1", "c1", at(0)).unwrap();
        // A press on an upload link and a put on a download link find nothing.
        assert!(links.claim("up", at(1), Direction::Download).is_none());
        assert!(links.claim("down", at(1), Direction::Upload).is_none());
        assert_eq!(links.state_of_form("up"), Some(State::Waiting));
        assert_eq!(links.state_of_form("down"), Some(State::Waiting));
        // Each in its own direction, once.
        assert!(links.claim("up", at(1), Direction::Upload).is_some());
        assert!(links.claim("up", at(1), Direction::Upload).is_none());
        assert!(links.claim("down", at(1), Direction::Download).is_some());
    }

    #[test]
    fn the_record_of_an_upload_is_kept_ten_minutes_after_its_end_and_then_forgotten() {
        let links = FileLinks::new();
        make_up(&links, "done", "r-done", "c1", at(0)).unwrap();
        assert!(links.claim("done", at(1), Direction::Upload).is_some());
        links.finish("done", End::Received(received("20260301-100000-a.txt")), at(100));
        // Unused: its time runs out at 600 s.
        make_up(&links, "unused", "r-unused", "c1", at(0)).unwrap();

        // For the result of the upload.
        let ask = |request: &str, now: i64| links.status(request, "c1", at(now)).map(|status| status.state);
        links.sweep(at(life() - 1));
        assert_eq!(
            (ask("r-done", life() - 1), ask("r-unused", life() - 1)),
            (Some("received"), Some("waiting"))
        );
        links.sweep(at(life() + 1));
        assert_eq!(ask("r-unused", life() + 1), Some("expired"));
        // 600 s after the end of the transfer (at 100), and 600 s after the end of the time (at 600).
        links.sweep(at(100 + RESULT_KEPT_S - 1));
        assert_eq!(
            ask("r-done", 100 + RESULT_KEPT_S - 1),
            Some("received"),
            "kept until its time after its end"
        );
        links.sweep(at(100 + RESULT_KEPT_S));
        assert_eq!(
            ask("r-done", 100 + RESULT_KEPT_S),
            None,
            "forgotten that long after the end of its transfer"
        );
        assert_eq!(
            ask("r-unused", life() + RESULT_KEPT_S - 1),
            Some("expired"),
            "kept until that long after its time"
        );
        links.sweep(at(life() + RESULT_KEPT_S));
        assert_eq!(
            ask("r-unused", life() + RESULT_KEPT_S),
            None,
            "forgotten that long after the end of its time"
        );
        assert_eq!(links.kept(), 0);
    }

    #[test]
    fn records_kept_only_for_their_result_do_not_count_toward_the_sixteen() {
        let links = FileLinks::new();
        for number in 0..MAX_FILE_LINKS {
            let form = format!("u{number}");
            make_up(&links, &form, &format!("r{number}"), "c1", at(0)).unwrap();
            assert!(links.claim(&form, at(1), Direction::Upload).is_some());
            links.finish(&form, End::Received(received("a")), at(2));
        }
        // Sixteen results are kept, and sixteen more links may be made.
        assert_eq!((links.kept(), links.alive(at(3))), (MAX_FILE_LINKS, 0));
        for number in 0..MAX_FILE_LINKS {
            assert!(make_up(&links, &format!("v{number}"), &format!("s{number}"), "c1", at(3)).is_ok());
        }
        assert_eq!(links.kept(), 2 * MAX_FILE_LINKS);
    }

    #[test]
    fn at_most_sixty_four_records_are_kept_only_for_their_result_and_the_oldest_go_first() {
        let links = FileLinks::new();
        // 65 uploads, each over one second after the last.
        for number in 0..=MAX_RESULTS {
            let (form, moment) = (format!("u{number}"), i64::try_from(number).unwrap());
            make_up(&links, &form, &format!("r{number}"), "c1", at(moment)).unwrap();
            assert!(links.claim(&form, at(moment), Direction::Upload).is_some());
            links.finish(&form, End::Received(received("a")), at(moment));
        }
        assert_eq!(links.kept(), MAX_RESULTS, "the sixty-fifth pushed the oldest out");
        let now = at(i64::try_from(MAX_RESULTS).unwrap());
        // The links that are alive are not results: they stay, and are not counted.
        for number in 0..MAX_FILE_LINKS {
            make_up(&links, &format!("w{number}"), &format!("q{number}"), "c1", now).unwrap();
        }
        assert_eq!(links.kept(), MAX_RESULTS + MAX_FILE_LINKS);
        assert!(links.status("r1", "c1", now).is_some(), "making links forgot no result that fits");
    }

    /// The links of a memory in which 64 uploads were received first (made at
    /// the seconds 1 to 64, each ended at the very end of its own time: the
    /// seconds 601 to 664) and 8 uploads were made after them, at the second 0,
    /// and run out unused at 600: the order in the memory is not the order of
    /// age (the 8 later in it are the oldest). At 600, 72 records are kept only
    /// for their result.
    fn more_results_than_may_be_kept() -> FileLinks {
        let links = FileLinks::new();
        for number in 0..MAX_RESULTS {
            let (form, moment) = (format!("f{number}"), i64::try_from(number).unwrap() + 1);
            make_up(&links, &form, &format!("r{number}"), "c1", at(moment)).unwrap();
            assert!(links.claim(&form, at(moment), Direction::Upload).is_some());
            links.finish(&form, End::Received(received("a")), at(moment + life()));
        }
        for number in 0..8 {
            make_up(&links, &format!("unused{number}"), &format!("u{number}"), "c1", at(0)).unwrap();
        }
        assert_eq!(
            links.kept(),
            8 + MAX_RESULTS,
            "the 64 received ones are results, the 8 are alive until their time"
        );
        links
    }

    #[test]
    fn results_that_come_from_time_are_trimmed_at_the_sweep() {
        let links = more_results_than_may_be_kept();
        // At the very moment the time of the unused ones is over.
        let now = at(life());
        links.sweep(now);
        assert_eq!(links.kept(), MAX_RESULTS, "the sweep forgot the oldest 8");
        // The oldest are the 8 unused ones, which ran out at 600 and are the last in the memory.
        assert!(links.status("u0", "c1", now).is_none() && links.status("u7", "c1", now).is_none());
        assert!(links.status("r0", "c1", now).is_some() && links.status("r63", "c1", now).is_some());
    }

    #[test]
    fn results_that_come_from_time_are_trimmed_when_a_link_is_made() {
        let links = more_results_than_may_be_kept();
        // A second after the time of the unused ones is over.
        let now = at(life() + 1);
        make_up(&links, "new", "r-new", "c1", now).unwrap();
        assert_eq!(
            links.kept(),
            MAX_RESULTS + 1,
            "the results are at their bound, and the new link is alive"
        );
        assert!(links.status("r-new", "c1", now).is_some());
    }

    #[test]
    fn the_records_of_downloads_are_no_results_and_are_never_trimmed() {
        let links = FileLinks::new();
        for number in 0..=MAX_RESULTS {
            let form = format!("d{number}");
            make_one(&links, &form, "c1", at(0)).unwrap();
            assert!(links.claim(&form, at(1), Direction::Download).is_some());
            links.finish(&form, End::Whole, at(1));
        }
        assert_eq!(links.kept(), MAX_RESULTS + 1, "all of them stay until their time");
    }

    #[test]
    fn a_request_is_the_key_of_what_is_told_and_a_ticket_is_not_one() {
        let links = FileLinks::new();
        make_up(&links, "mine", "r-mine", "c1", at(0)).unwrap();
        assert_eq!(links.status("r-mine", "c1", at(1)).map(|status| status.state), Some("waiting"));
        assert!(links.status("nothing", "c1", at(1)).is_none(), "no such request");
        // A download link has no request: its ticket is not one.
        make_one(&links, "down", "c1", at(0)).unwrap();
        assert!(links.status("down", "c1", at(1)).is_none());
    }

    #[test]
    fn the_states_of_an_upload_are_told_as_they_are() {
        let links = FileLinks::new();
        for number in 0..3 {
            make_up(&links, &format!("u{number}"), &format!("r{number}"), "c1", at(0)).unwrap();
        }
        let state = |number: i32| links.status(&format!("r{number}"), "c1", at(5)).map(|status| status.state);
        assert_eq!((state(0), state(1), state(2)), (Some("waiting"), Some("waiting"), Some("waiting")));
        for form in ["u0", "u1", "u2"] {
            assert!(links.claim(form, at(1), Direction::Upload).is_some());
        }
        assert_eq!(state(0), Some("receiving"));
        links.finish("u1", End::Received(received("20260301-100000-x.bin")), at(2));
        links.finish("u2", End::Failed, at(2));
        assert_eq!((state(1), state(2)), (Some("received"), Some("failed")));
        // Only what was received tells where it is.
        assert!(links.status("r2", "c1", at(5)).unwrap().received.is_none());
        assert!(links.status("r0", "c1", at(5)).unwrap().received.is_none());
        // A link whose time ran out unused: at the very moment it ends, and after it.
        make_up(&links, "late", "r-late", "c1", at(0)).unwrap();
        let late = |now: i64| links.status("r-late", "c1", at(now)).map(|status| status.state);
        assert_eq!(
            (late(life() - 1), late(life()), late(life() + 1)),
            (Some("waiting"), Some("expired"), Some("expired"))
        );
    }

    #[test]
    fn the_upload_links_of_a_connection_that_is_gone_and_what_became_of_them_are_gone_with_it() {
        let links = FileLinks::new();
        make_up(&links, "mine", "r-mine", "c1", at(0)).unwrap();
        make_up(&links, "ended", "r-ended", "c1", at(0)).unwrap();
        assert!(links.claim("ended", at(1), Direction::Upload).is_some());
        links.finish("ended", End::Received(received("a")), at(2));
        make_up(&links, "theirs", "r-theirs", "c2", at(0)).unwrap();
        links.connection_gone("c1");
        assert!(
            links.status("r-mine", "c1", at(3)).is_none() && links.status("r-ended", "c1", at(3)).is_none()
        );
        assert!(links.status("r-theirs", "c2", at(3)).is_some());
    }

    // ---- status through the tool ----

    #[tokio::test]
    async fn status_answers_only_for_a_session_in_sight_and_with_nothing_but_the_state_until_a_file_came() {
        let scene = scene("up-status-who");
        let (_, request, _) = upload_link(&scene).await;
        let answer = status_of(&scene, &request).await.unwrap();
        assert_eq!(answer, json!({"state": "waiting"}), "nothing but the state until a file came");
        // An unknown request.
        let unknown = status_of(&scene, "0123456789abcdef0123456789abcdef").await.unwrap_err();
        assert_eq!(unknown.code, ErrorCode::NotFound);
        // A session out of sight is no session: the answer is that of an unknown request.
        scene.bench.remote.store().set_mark(Mark::Hidden, &scene.session).unwrap();
        let hidden = status_of(&scene, &request).await.unwrap_err();
        assert_eq!(hidden.to_json(), unknown.to_json());
        scene.bench.remote.store().clear_mark(Mark::Hidden, &scene.session).unwrap();
        assert!(status_of(&scene, &request).await.is_ok(), "in sight again");
    }

    /// What a refusal of `status` for a session out of sight holds: the answer of an unknown request, and
    /// none of what a received file would have told (`path`, `name`, `bytes`).
    fn tells_nothing_of_the_file(refusal: &ToolError, unknown: &ToolError, told: &Value) {
        assert_eq!(refusal.code, ErrorCode::NotFound);
        assert_eq!(refusal.to_json(), unknown.to_json(), "the answer of a request nobody made");
        let text = refusal.to_json().to_string();
        for key in ["path", "name", "bytes"] {
            assert!(refusal.to_json().get(key).is_none(), "{key} is told: {text}");
            let held = told[key].to_string();
            assert!(!text.contains(held.trim_matches('"')), "{key} ({held}) is in the refusal: {text}");
        }
    }

    #[tokio::test]
    async fn the_path_name_and_size_of_a_received_file_are_told_only_while_its_session_is_in_sight() {
        tokio::time::pause();
        let scene = scene("up-status-received-sight");
        let (ticket, request, _) = upload_link(&scene).await;
        let (sender, body) = fed(None);
        let task = put(&scene, &ticket, Some("photo.jpg"), body);
        sender.send(Ok(bytes_of(4321))).unwrap();
        drop(sender);
        ended(task).await;
        // In sight: the state, and what came in.
        let told = status_of(&scene, &request).await.unwrap();
        assert_eq!(told["state"], "received", "{told}");
        assert_eq!(told["bytes"], 4321, "{told}");
        assert!(told["name"].as_str().unwrap().ends_with("photo.jpg"), "{told}");
        assert_eq!(
            told["path"],
            json!(
                scene
                    .work
                    .canonicalize()
                    .unwrap()
                    .join("tenawa-received")
                    .join(told["name"].as_str().unwrap())
            ),
            "{told}"
        );
        let unknown = status_of(&scene, "0123456789abcdef0123456789abcdef").await.unwrap_err();

        // Hidden after the file came: the answer of a request nobody made, with none of the three.
        let store = scene.bench.remote.store();
        store.set_mark(Mark::Hidden, &scene.session).unwrap();
        let refusal = status_of(&scene, &request).await.unwrap_err();
        tells_nothing_of_the_file(&refusal, &unknown, &told);
        // Shown again: told again, as it was.
        store.clear_mark(Mark::Hidden, &scene.session).unwrap();
        assert_eq!(status_of(&scene, &request).await.unwrap(), told, "in sight again");

        // The session ended hidden after the link was made: it stays out of sight, the mark gone with it.
        scene.bench.pass(60);
        store.set_mark(Mark::Hidden, &scene.session).unwrap();
        assert!(store.forget_ended_mark(Mark::Hidden, &scene.session, scene.bench.remote.now()).unwrap());
        assert!(store.marked(Mark::Hidden).unwrap().is_empty(), "no mark is left");
        let refusal = status_of(&scene, &request).await.unwrap_err();
        tells_nothing_of_the_file(&refusal, &unknown, &told);

        // Its address is taken again by a session that is not hidden, and time passes: the link was made
        // before the session ended hidden, so it is still the ended session's. Judged from the moment
        // of the question instead of the moment the link was made, the entry would no longer cover it and
        // the file of the session that ended hidden would be told.
        scene.bench.pass(10);
        assert!(store.note_address_taken(&scene.session, scene.bench.remote.now()).unwrap());
        scene.bench.pass(100);
        let refusal = status_of(&scene, &request).await.unwrap_err();
        tells_nothing_of_the_file(&refusal, &unknown, &told);
    }

    #[tokio::test]
    async fn the_state_of_a_failed_and_of_an_expired_upload_is_told_only_while_its_session_is_in_sight() {
        tokio::time::pause();
        let scene = scene("up-status-ended-sight");
        let store = scene.bench.remote.store();
        let unknown = status_of(&scene, "0123456789abcdef0123456789abcdef").await.unwrap_err();
        // One that failed (its request was dropped).
        let (failed, failed_request, _) = upload_link(&scene).await;
        let (_sender, body) = fed(None);
        let task = put(&scene, &failed, None, body);
        until("the upload to be taken", || {
            scene.bench.remote.files().state_of(&failed) == Some(State::Claimed)
        })
        .await;
        task.abort();
        let _ = task.await;
        assert_eq!(status_of(&scene, &failed_request).await.unwrap(), json!({"state": "failed"}));
        store.set_mark(Mark::Hidden, &scene.session).unwrap();
        let refusal = status_of(&scene, &failed_request).await.unwrap_err();
        assert_eq!((refusal.code, refusal.to_json()), (ErrorCode::NotFound, unknown.to_json()));
        store.clear_mark(Mark::Hidden, &scene.session).unwrap();
        assert_eq!(status_of(&scene, &failed_request).await.unwrap(), json!({"state": "failed"}));

        // One that ran out unused.
        let (_, unused_request, _) = upload_link(&scene).await;
        scene.bench.pass(u64::try_from(life()).unwrap() + 1);
        assert_eq!(status_of(&scene, &unused_request).await.unwrap(), json!({"state": "expired"}));
        store.set_mark(Mark::Hidden, &scene.session).unwrap();
        let refusal = status_of(&scene, &unused_request).await.unwrap_err();
        assert_eq!((refusal.code, refusal.to_json()), (ErrorCode::NotFound, unknown.to_json()));
        store.clear_mark(Mark::Hidden, &scene.session).unwrap();
        assert_eq!(status_of(&scene, &unused_request).await.unwrap(), json!({"state": "expired"}));
    }

    /// The state `status` tells of `request`.
    async fn state_of_request(scene: &Scene, request: &str) -> String {
        status_of(scene, request).await.unwrap()["state"].as_str().unwrap().to_string()
    }

    #[tokio::test]
    async fn status_tells_waiting_receiving_received_failed_and_expired() {
        tokio::time::pause();
        let scene = scene("up-status-states");
        let (ticket, request, _) = upload_link(&scene).await;
        assert_eq!(state_of_request(&scene, &request).await, "waiting");
        let (sender, body) = fed(None);
        let task = put(&scene, &ticket, Some("a.txt"), body);
        sender.send(Ok(bytes_of(10))).unwrap();
        until("the upload to be taken", || {
            scene.bench.remote.files().state_of(&ticket) == Some(State::Claimed)
        })
        .await;
        assert_eq!(state_of_request(&scene, &request).await, "receiving");
        drop(sender);
        ended(task).await;
        assert_eq!(state_of_request(&scene, &request).await, "received");

        // Another link: one that failed (its request was dropped), and one that ran out unused.
        let (failed, failed_request, _) = upload_link(&scene).await;
        let (_sender, body) = fed(None);
        let task = put(&scene, &failed, None, body);
        until("the upload to be taken", || {
            scene.bench.remote.files().state_of(&failed) == Some(State::Claimed)
        })
        .await;
        task.abort();
        let _ = task.await;
        assert_eq!(state_of_request(&scene, &failed_request).await, "failed");
        let (_, unused_request, _) = upload_link(&scene).await;
        scene.bench.pass(u64::try_from(life()).unwrap() + 1);
        assert_eq!(state_of_request(&scene, &unused_request).await, "expired");
    }

    // ---- the page and the door of an upload link ----

    #[tokio::test]
    async fn looking_at_the_page_of_an_upload_link_uses_nothing_up() {
        let scene = scene("up-page");
        let bench = &scene.bench;
        let (ticket, request, _) = upload_link(&scene).await;
        let (settings, addresses) = (bench.settings(), addresses(bench));
        for _ in 0..2 {
            let _ = look(&bench.remote, &settings, &addresses, Some(&ticket));
        }
        assert_eq!(bench.remote.files().state_of(&ticket), Some(State::Waiting));
        assert_eq!(status_of(&scene, &request).await.unwrap()["state"], "waiting");
    }

    /// A description of what was served, for a failed assertion.
    fn plainly_page(served: &Served) -> String {
        match served {
            Served::Page { status, .. } => format!("page {status}"),
            Served::UploadPage(_) => "the upload page".to_string(),
            Served::Said { status, text } => format!("said {status}: {text}"),
            Served::Wait { .. } => "told to wait".to_string(),
            Served::Busy => "busy".to_string(),
            Served::File(_) | Served::FarFile(_) => "a file".to_string(),
        }
    }

    #[tokio::test]
    async fn a_press_on_an_upload_link_opens_nothing_is_counted_and_leaves_the_link_waiting() {
        let scene = scene("up-press");
        let bench = &scene.bench;
        let (ticket, _, _) = upload_link(&scene).await;
        let (settings, lang) = (bench.settings(), Lang::of(&bench.settings()));
        fill_the_count(bench, WRONG_TICKETS_PER_MINUTE - 1);
        // The last that is answered, and it is the page of an address that opens nothing.
        assert_eq!(
            page_of(&take(&bench.remote, &settings, Some(&ticket)).await),
            (404, page::link_gone(lang))
        );
        assert!(
            matches!(wrong(&bench.remote, lang, bench.remote.now()), Served::Wait { .. }),
            "it was counted"
        );
        assert_eq!(bench.remote.files().state_of(&ticket), Some(State::Waiting), "left as it is");
    }

    #[tokio::test]
    async fn a_put_on_a_download_link_opens_nothing_reads_no_body_is_counted_and_leaves_the_link_waiting() {
        let scene = scene("up-put-on-download");
        let bench = &scene.bench;
        let (ticket, _) = made(&scene).await;
        let (settings, lang) = (bench.settings(), Lang::of(&bench.settings()));
        let polled = Arc::new(std::sync::atomic::AtomicBool::new(false));
        fill_the_count(bench, WRONG_TICKETS_PER_MINUTE - 1);
        let served = receive(&bench.remote, &settings, Some(&ticket), None, Spy(polled.clone())).await;
        assert_eq!(page_of(&served), (404, page::link_gone(lang)));
        assert!(!polled.load(Ordering::SeqCst), "the body was not read");
        assert!(
            matches!(wrong(&bench.remote, lang, bench.remote.now()), Served::Wait { .. }),
            "it was counted"
        );
        assert_eq!(bench.remote.files().state_of(&ticket), Some(State::Waiting), "left as it is");
    }

    #[tokio::test]
    async fn a_request_without_a_ticket_is_counted_at_a_put_too() {
        let scene = scene("up-put-wrong");
        let bench = &scene.bench;
        let (settings, lang) = (bench.settings(), Lang::of(&bench.settings()));
        fill_the_count(bench, WRONG_TICKETS_PER_MINUTE - 1);
        let (sender, body) = fed(Some(10));
        drop(sender);
        assert_eq!(
            page_of(&receive(&bench.remote, &settings, None, None, body).await),
            (404, page::link_gone(lang))
        );
        assert!(
            matches!(wrong(&bench.remote, lang, bench.remote.now()), Served::Wait { .. }),
            "it was counted"
        );
    }

    #[tokio::test]
    async fn a_declared_length_of_nothing_is_looked_at_before_the_ticket_and_is_no_wrong_address() {
        let scene = scene("up-empty-declared");
        let bench = &scene.bench;
        fill_the_count(bench, WRONG_TICKETS_PER_MINUTE - 1);
        let (sender, body) = fed(Some(0));
        drop(sender);
        // An address nobody made: the answer is about the length, and it is not counted.
        let served = receive(&bench.remote, &bench.settings(), Some("0123"), None, body).await;
        assert_eq!(plainly(served), (400, NOTHING_TO_SAVE));
        assert!(
            bench.remote.limits().wrong_ticket(bench.remote.now()).is_ok(),
            "the last one that is answered"
        );
    }

    #[tokio::test]
    async fn a_declared_length_above_the_bound_is_a_413_before_the_claim_and_is_no_wrong_address() {
        let scene = scene("up-big-declared");
        let bench = &scene.bench;
        fill_the_count(bench, WRONG_TICKETS_PER_MINUTE - 1);
        let (sender, body) = fed(Some(MAX_FILE_BYTES + 1));
        drop(sender);
        let served = receive(&bench.remote, &bench.settings(), Some("0123"), None, body).await;
        assert_eq!(plainly(served), (413, TOO_BIG));
        assert!(bench.remote.limits().wrong_ticket(bench.remote.now()).is_ok(), "not counted");
    }

    #[tokio::test]
    async fn a_declared_length_of_exactly_the_bound_is_taken() {
        tokio::time::pause();
        let scene = scene("up-bound-declared");
        let (ticket, request, _) = upload_link(&scene).await;
        let (_sender, body) = fed(Some(MAX_FILE_BYTES));
        let task = put(&scene, &ticket, None, body);
        until("the upload to be under way", || {
            scene.bench.remote.files().state_of(&ticket) == Some(State::Claimed)
        })
        .await;
        assert_eq!(status_of(&scene, &request).await.unwrap()["state"], "receiving");
        task.abort();
    }

    #[tokio::test]
    async fn with_no_free_place_an_upload_is_told_to_wait_and_its_link_still_waits() {
        let scene = scene("up-busy");
        let bench = &scene.bench;
        let (ticket, request, _) = upload_link(&scene).await;
        let places: Vec<_> = std::iter::from_fn(|| bench.remote.files().slot()).collect();
        assert_eq!(places.len(), MAX_TRANSFERS);
        let (sender, body) = fed(None);
        drop(sender);
        let served = receive(&bench.remote, &bench.settings(), Some(&ticket), None, body).await;
        assert!(matches!(served, Served::Busy));
        assert_eq!(status_of(&scene, &request).await.unwrap()["state"], "waiting");
        drop(places);
    }

    // ---- receiving ----

    #[tokio::test]
    async fn a_whole_upload_is_received_into_the_folder_with_every_byte_and_one_line_is_written() {
        let scene = scene("up-whole");
        let (ticket, request, _) = upload_link(&scene).await;
        let (sender, body) = fed(None);
        let task = put(&scene, &ticket, Some("a.txt"), body);
        let mut sent = Vec::new();
        for part in 0..3 {
            sent.extend_from_slice(&bytes_of(1000 + part));
            sender.send(Ok(bytes_of(1000 + part))).unwrap();
        }
        drop(sender);
        ended(task).await;
        assert_eq!(status_of(&scene, &request).await.unwrap()["state"], "received");
        // The file is in the folder, with every byte, and nothing else is there.
        let folder = received_of(&scene);
        let names = names_after(&folder).await;
        assert_eq!(names.len(), 1, "{names:?}");
        assert_eq!(std::fs::read(folder.join(&names[0])).unwrap(), sent);
        assert_eq!(scene.bench.remote.files().state_of(&ticket), Some(State::Done));
        // One line, with the direction and the bytes, and nothing of the link, the file or the folder.
        let log = scene.bench.log();
        assert_eq!(log.matches("file transfer ended").count(), 1, "{log}");
        assert!(log.contains("file transfer ended: upload, 3003 bytes"), "{log}");
        for secret in [ticket.as_str(), request.as_str(), "a.txt", "tenawa-received", "tenawa.test"] {
            assert!(!log.contains(secret), "{log}");
        }
        // Used: the same address now opens nothing.
        let (_keep, body) = fed(Some(10));
        let again = receive(&scene.bench.remote, &scene.bench.settings(), Some(&ticket), None, body).await;
        assert_eq!(page_of(&again).0, 404);
    }

    #[tokio::test]
    async fn a_received_file_is_0600_and_a_folder_made_for_it_0700_and_a_folder_that_was_there_keeps_its_mode()
     {
        use std::os::unix::fs::PermissionsExt;
        let mode = |path: &Path| std::fs::metadata(path).unwrap().permissions().mode() & 0o7777;
        let scene = scene("up-modes");
        let (ticket, _, _) = upload_link(&scene).await;
        clear_received(&scene);
        let (sender, body) = fed(None);
        let task = put(&scene, &ticket, Some("a.txt"), body);
        sender.send(Ok(bytes_of(10))).unwrap();
        let folder = received_of(&scene);
        // While it comes: a piece that nobody may run, in a folder that is the owner's.
        until("a piece", || piece_in(&folder).is_some()).await;
        let piece = piece_in(&folder).unwrap();
        assert_eq!(mode(&folder.join(&piece)), 0o600);
        assert_eq!(mode(&folder), 0o700);
        drop(sender);
        ended(task).await;
        let saved = names_in(&folder).pop().unwrap();
        assert_eq!(mode(&folder.join(&saved)), 0o600, "no execute bit, nobody else may read");

        // A folder that is there already is left as it is.
        let other = scene_with("up-modes-there", OUTSIDE);
        std::fs::create_dir(received_of(&other)).unwrap();
        std::fs::set_permissions(received_of(&other), std::fs::Permissions::from_mode(0o750)).unwrap();
        let (ticket, _, _) = upload_link(&other).await;
        let (sender, body) = fed(None);
        let task = put(&other, &ticket, Some("a.txt"), body);
        sender.send(Ok(bytes_of(10))).unwrap();
        drop(sender);
        ended(task).await;
        assert_eq!(mode(&received_of(&other)), 0o750);
    }

    #[tokio::test]
    async fn a_file_is_named_by_the_time_of_its_end_not_of_its_beginning() {
        let scene = scene("up-time-name");
        let (ticket, _, _) = upload_link(&scene).await;
        let (sender, body) = fed(None);
        let task = put(&scene, &ticket, Some("x.txt"), body);
        sender.send(Ok(bytes_of(10))).unwrap();
        until("the upload to be under way", || {
            scene.bench.remote.files().state_of(&ticket) == Some(State::Claimed)
        })
        .await;
        scene.bench.pass(125);
        drop(sender);
        ended(task).await;
        // It began at 10:00:00 and ended 125 s later.
        let names = names_after(&received_of(&scene)).await;
        assert_eq!(names.len(), 1, "{names:?}");
        assert!(names[0].starts_with("20260301-100205-"), "{names:?}");
    }

    #[test]
    fn the_same_name_gets_a_number_and_nothing_is_replaced_up_to_twenty() {
        let root = std::env::temp_dir().join(format!("tenawa-same-name-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let folder = root.join("tenawa-received");
        std::fs::create_dir_all(&root).unwrap();
        let time = at(0).format("%Y%m%d-%H%M%S").to_string();
        let mut saved = Vec::new();
        for number in 0..MAX_SAME_NAME {
            let (mut piece, mut file) = Piece::start_as(&folder, &format!("p{number}")).unwrap();
            std::io::Write::write_all(&mut file, format!("body {number}").as_bytes()).unwrap();
            let name = piece.put(at(0), "a.txt").unwrap();
            assert!(!saved.contains(&name), "{name} was taken already");
            saved.push(name);
        }
        // The first name has no number, the next ones have theirs.
        assert_eq!(saved[0], format!("{time}-a.txt"));
        assert_eq!(saved[1], format!("{time}-2-a.txt"));
        assert_eq!(saved[MAX_SAME_NAME - 1], format!("{time}-{MAX_SAME_NAME}-a.txt"));
        // The twenty names of this second are taken: the next one cannot be had.
        let (mut piece, _file) = Piece::start_as(&folder, "last").unwrap();
        assert!(piece.put(at(0), "a.txt").is_none());
        drop(piece);
        // Never replaced, and nothing else is left: no piece, no reserved empty file.
        for (number, name) in saved.iter().enumerate() {
            assert_eq!(std::fs::read(folder.join(name)).unwrap(), format!("body {number}").as_bytes());
        }
        assert_eq!(names_in(&folder).len(), MAX_SAME_NAME);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[tokio::test]
    async fn a_piece_that_is_gone_when_the_file_is_put_in_place_fails_the_upload_and_leaves_no_reserved_name()
    {
        let (scene, ticket, request, sender, task) = upload_under_way("up-piece-gone").await;
        let folder = received_of(&scene);
        std::fs::remove_file(folder.join(piece_in(&folder).unwrap())).unwrap();
        drop(sender);
        assert_eq!(plainly(answered(task).await).0, 503);
        assert_eq!(status_of(&scene, &request).await.unwrap()["state"], "failed");
        assert_eq!(scene.bench.remote.files().state_of(&ticket), Some(State::Failed));
        assert!(
            names_in(&folder).is_empty(),
            "the name that was reserved is not left behind: {:?}",
            names_in(&folder)
        );
    }

    // ---- the ends of an upload ----

    #[tokio::test]
    async fn an_upload_whose_body_ends_with_nothing_has_failed_and_gets_the_answer_for_nothing() {
        let scene = scene("up-nothing");
        let (ticket, request, _) = upload_link(&scene).await;
        let (sender, body) = fed(None);
        let task = put(&scene, &ticket, Some("a.txt"), body);
        drop(sender);
        assert_eq!(plainly(answered(task).await), (400, NOTHING_TO_SAVE));
        assert_eq!(status_of(&scene, &request).await.unwrap()["state"], "failed");
    }

    #[tokio::test]
    async fn a_body_that_cannot_be_read_has_failed_and_is_answered_400() {
        let scene = scene("up-broken");
        let (ticket, request, _) = upload_link(&scene).await;
        let (sender, body) = fed(None);
        let task = put(&scene, &ticket, Some("a.txt"), body);
        sender.send(Err(std::io::Error::other("the sender went away"))).unwrap();
        assert_eq!(plainly(answered(task).await).0, 400);
        assert_eq!(status_of(&scene, &request).await.unwrap()["state"], "failed");
    }

    #[tokio::test]
    async fn a_body_that_passes_the_bound_while_it_comes_is_a_413_and_has_failed() {
        // The one test that writes 64 MiB to a disk: a body of 1 MiB pieces that is one piece too long.
        let scene = scene("up-too-big");
        let (ticket, request, _) = upload_link(&scene).await;
        let (sender, body) = fed(None);
        let task = put(&scene, &ticket, Some("big.bin"), body);
        let piece = Bytes::from(vec![5u8; 1024 * 1024]);
        let pieces = usize::try_from(MAX_FILE_BYTES / (1024 * 1024)).unwrap() + 1;
        for _ in 0..pieces {
            if sender.send(Ok(piece.clone())).is_err() {
                break;
            }
            tokio::task::yield_now().await;
        }
        assert_eq!(plainly(answered(task).await), (413, TOO_BIG));
        assert_eq!(status_of(&scene, &request).await.unwrap()["state"], "failed");
    }

    #[tokio::test]
    async fn a_request_that_is_dropped_under_way_fails_its_link_and_removes_its_piece() {
        let (scene, ticket, request, _sender, task) = upload_under_way("up-dropped").await;
        task.abort();
        let _ = task.await;
        assert_eq!(scene.bench.remote.files().state_of(&ticket), Some(State::Failed));
        assert_eq!(status_of(&scene, &request).await.unwrap()["state"], "failed");
        assert!(names_after(&received_of(&scene)).await.is_empty(), "no piece is left");
    }

    #[tokio::test]
    async fn a_sender_that_says_nothing_has_failed_at_the_transfers_time() {
        use super::super::limits::TRANSFER_TIME;
        tokio::time::pause();
        let (scene, ticket, request, _sender, task) = upload_under_way("up-silent").await;
        let bench = &scene.bench;
        // Not before its time (the watch asks and finds it well), and then at it.
        tokio::time::advance(TRANSFER_TIME - Duration::from_secs(2)).await;
        settle().await;
        assert_eq!(bench.remote.files().state_of(&ticket), Some(State::Claimed), "not cut early");
        assert!(!task.is_finished());
        tokio::time::advance(Duration::from_secs(3)).await;
        settle().await;
        assert_eq!(
            bench.remote.files().state_of(&ticket),
            Some(State::Failed),
            "failed at its time, though the sender never ended"
        );
        assert_eq!(status_of(&scene, &request).await.unwrap()["state"], "failed");
        task.abort();
        let _ = task.await;
    }

    #[tokio::test]
    async fn an_upload_under_way_is_cut_within_the_check_interval_after_its_session_is_hidden() {
        tokio::time::pause();
        let (scene, ticket, _request, _sender, task) = upload_under_way("up-cut-by-hiding").await;
        tokio::time::advance(WATCH_EVERY * 3).await;
        settle().await;
        assert_eq!(scene.bench.remote.files().state_of(&ticket), Some(State::Claimed));
        scene.bench.remote.store().set_mark(Mark::Hidden, &scene.session).unwrap();
        tokio::time::advance(WATCH_EVERY + Duration::from_secs(1)).await;
        settle().await;
        assert_eq!(scene.bench.remote.files().state_of(&ticket), Some(State::Failed));
        assert_eq!(plainly(answered(task).await), (503, NOT_SAVED), "the request is answered");
        assert!(names_after(&received_of(&scene)).await.is_empty(), "the piece it was writing is gone");
    }

    #[tokio::test]
    async fn a_file_is_not_put_in_place_once_the_transfer_has_ended() {
        let scene = scene("up-take-late");
        let bench = &scene.bench;
        let (ticket, request, _) = upload_link(&scene).await;
        let form = secret::form_of(&ticket);
        assert!(bench.remote.files().claim(&form, bench.remote.now(), Direction::Upload).is_some());
        let slot = bench.remote.files().slot().unwrap();
        let ending = Ending::of(&bench.remote, form, Direction::Upload);
        let transfer = Transfer::begin(slot, ending, || true).body();
        transfer.end(false);
        assert!(transfer.take_end().is_none(), "something ended it: nothing is left to take");
        assert_eq!(status_of(&scene, &request).await.unwrap()["state"], "failed");
        assert_eq!(bench.log().matches("file transfer ended").count(), 1, "it ended once");
    }

    // ---- what is written, and where ----

    #[tokio::test]
    async fn a_folder_that_became_a_link_before_the_file_came_is_not_followed() {
        let scene = scene("up-link-before");
        let (ticket, request, _) = upload_link(&scene).await;
        let elsewhere = scene.bench.root.join("elsewhere-folder");
        std::fs::create_dir_all(&elsewhere).unwrap();
        clear_received(&scene);
        std::os::unix::fs::symlink(&elsewhere, received_of(&scene)).unwrap();
        let (sender, body) = fed(None);
        let task = put(&scene, &ticket, Some("a.txt"), body);
        sender.send(Ok(bytes_of(10))).unwrap();
        drop(sender);
        ended(task).await;
        assert_eq!(status_of(&scene, &request).await.unwrap()["state"], "failed");
        assert!(names_in(&elsewhere).is_empty(), "nothing went through the link");
    }

    #[tokio::test]
    async fn a_folder_that_became_a_file_before_the_file_came_fails_the_upload() {
        let scene = scene("up-file-before");
        let (ticket, request, _) = upload_link(&scene).await;
        clear_received(&scene);
        std::fs::write(received_of(&scene), b"not a folder").unwrap();
        let (sender, body) = fed(None);
        let task = put(&scene, &ticket, Some("a.txt"), body);
        sender.send(Ok(bytes_of(10))).unwrap();
        drop(sender);
        assert_eq!(plainly(answered(task).await), (503, NOT_SAVED));
        assert_eq!(status_of(&scene, &request).await.unwrap()["state"], "failed");
        assert_eq!(std::fs::read(received_of(&scene)).unwrap(), b"not a folder");
    }

    #[tokio::test]
    async fn a_folder_swapped_for_a_link_under_way_changes_nothing() {
        let (scene, ticket, request, sender, task) = upload_under_way("up-swapped").await;
        let folder = received_of(&scene);
        let elsewhere = scene.bench.root.join("elsewhere-folder");
        std::fs::create_dir_all(&elsewhere).unwrap();
        let moved = scene.work.join("moved-away");
        std::fs::rename(&folder, &moved).unwrap();
        std::os::unix::fs::symlink(&elsewhere, &folder).unwrap();
        sender.send(Ok(bytes_of(500))).unwrap();
        drop(sender);
        ended(task).await;
        assert_eq!(status_of(&scene, &request).await.unwrap()["state"], "received");
        assert_eq!(scene.bench.remote.files().state_of(&ticket), Some(State::Done));
        // Everything happened in the folder that was opened, and nothing went through the link.
        let saved = names_in(&moved);
        assert_eq!(saved.len(), 1, "{saved:?}");
        assert_eq!(std::fs::metadata(moved.join(&saved[0])).unwrap().len(), 1500);
        assert!(names_in(&elsewhere).is_empty(), "{:?}", names_in(&elsewhere));
    }

    #[test]
    fn a_piece_is_made_exclusively_and_a_link_of_its_name_is_not_followed() {
        let root = std::env::temp_dir().join(format!("tenawa-piece-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let folder = root.join("tenawa-received");
        std::fs::create_dir_all(&root).unwrap();
        let (first, _file) = Piece::start_as(&folder, "same").unwrap();
        assert!(folder.join(".part-same").is_file(), "a piece is a file called `.part-` and its random part");
        assert!(Piece::start_as(&folder, "same").is_none(), "a name that is there is not taken again");
        drop(first);
        // A link of the name of a piece: nothing is made, and what it leads to is not touched.
        let victim = root.join("victim.txt");
        std::fs::write(&victim, b"mine").unwrap();
        std::os::unix::fs::symlink(&victim, folder.join(".part-linked")).unwrap();
        assert!(Piece::start_as(&folder, "linked").is_none());
        assert_eq!(std::fs::read(&victim).unwrap(), b"mine");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn a_piece_put_in_place_is_not_removed_when_it_is_dropped_whatever_is_later_called_by_its_name() {
        let root = std::env::temp_dir().join(format!("tenawa-piece-kept-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let folder = root.join("tenawa-received");
        std::fs::create_dir_all(&root).unwrap();
        let (mut piece, _file) = Piece::start_as(&folder, "mine").unwrap();
        let saved = piece.put(at(0), "a.txt").unwrap();
        // Something else is made under the piece's old name; dropping the piece leaves it alone.
        std::fs::write(folder.join(".part-mine"), b"not the piece").unwrap();
        drop(piece);
        assert_eq!(std::fs::read(folder.join(".part-mine")).unwrap(), b"not the piece");
        assert!(folder.join(saved).is_file());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn a_pipe_called_tenawa_received_is_not_opened_and_nothing_waits_for_it() {
        let root = std::env::temp_dir().join(format!("tenawa-piece-fifo-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        let folder = root.join("tenawa-received");
        assert!(std::process::Command::new("mkfifo").arg(&folder).status().unwrap().success());
        let (sender, receiver) = std::sync::mpsc::channel();
        let looked = folder.clone();
        std::thread::spawn(move || {
            let _ = sender.send(Piece::start_as(&looked, "any").is_none());
        });
        assert_eq!(
            receiver.recv_timeout(Duration::from_secs(5)),
            Ok(true),
            "opening a pipe would wait for ever for a writer: it is refused as what it is not, a folder"
        );
        let _ = std::fs::remove_file(&folder);
        let _ = std::fs::remove_dir_all(&root);
    }

    /// A writer that cannot be written to.
    struct NoSpace;

    impl AsyncWrite for NoSpace {
        fn poll_write(self: Pin<&mut Self>, _: &mut Context<'_>, _: &[u8]) -> Poll<std::io::Result<usize>> {
            Poll::Ready(Err(std::io::Error::other("no space left")))
        }

        fn poll_flush(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<std::io::Result<()>> {
            Poll::Ready(Ok(()))
        }

        fn poll_shutdown(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<std::io::Result<()>> {
            Poll::Ready(Ok(()))
        }
    }

    /// A writer that takes what it is given and cannot be flushed.
    struct Unflushed;

    impl AsyncWrite for Unflushed {
        fn poll_write(
            self: Pin<&mut Self>,
            _: &mut Context<'_>,
            bytes: &[u8],
        ) -> Poll<std::io::Result<usize>> {
            Poll::Ready(Ok(bytes.len()))
        }

        fn poll_flush(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<std::io::Result<()>> {
            Poll::Ready(Err(std::io::Error::other("cannot be flushed")))
        }

        fn poll_shutdown(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<std::io::Result<()>> {
            Poll::Ready(Ok(()))
        }
    }

    /// A body that gives its frames one after the other and ends.
    struct Scripted(std::collections::VecDeque<Frame<Bytes>>);

    impl Body for Scripted {
        type Data = Bytes;
        type Error = std::io::Error;

        fn poll_frame(
            mut self: Pin<&mut Self>,
            _: &mut Context<'_>,
        ) -> Poll<Option<Result<Frame<Bytes>, std::io::Error>>> {
            Poll::Ready(self.0.pop_front().map(Ok))
        }
    }

    /// A writer that takes what it is given and keeps nothing.
    struct Discarding;

    impl AsyncWrite for Discarding {
        fn poll_write(
            self: Pin<&mut Self>,
            _: &mut Context<'_>,
            bytes: &[u8],
        ) -> Poll<std::io::Result<usize>> {
            Poll::Ready(Ok(bytes.len()))
        }

        fn poll_flush(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<std::io::Result<()>> {
            Poll::Ready(Ok(()))
        }

        fn poll_shutdown(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<std::io::Result<()>> {
            Poll::Ready(Ok(()))
        }
    }

    /// The reading of `frames`, then the end of the body, into `writer`, for a transfer that is under way.
    async fn pumped_frames<W: AsyncWrite + Unpin>(
        scene: &Scene,
        frames: Vec<Frame<Bytes>>,
        writer: &mut W,
    ) -> Result<u64, Refused> {
        let bench = &scene.bench;
        let (_, request, _) = upload_link(scene).await;
        let form = {
            let links = bench.remote.files().links();
            links.iter().find(|link| link.request.as_deref() == Some(request.as_str())).unwrap().form.clone()
        };
        assert!(bench.remote.files().claim(&form, bench.remote.now(), Direction::Upload).is_some());
        let ending = Ending::of(&bench.remote, form, Direction::Upload);
        let pressing = Transfer::begin(bench.remote.files().slot().unwrap(), ending, || true);
        let mut body = Scripted(frames.into());
        tokio::time::timeout(Duration::from_secs(20), pump(&mut body, writer, pressing.transfer()))
            .await
            .expect("the body ended, so the reading ends")
    }

    /// The reading of a body of 100 bytes that then ends, into `writer`, for a transfer that is under way.
    async fn pumped_into<W: AsyncWrite + Unpin>(scene: &Scene, writer: &mut W) -> Result<u64, Refused> {
        pumped_frames(scene, vec![Frame::data(bytes_of(100))], writer).await
    }

    #[tokio::test]
    async fn a_body_of_exactly_the_bound_is_read_and_one_byte_more_is_refused() {
        // Into a writer that keeps nothing: no byte of it goes to a disk.
        let scene = scene("up-bound-exact");
        let piece = Bytes::from(vec![5u8; 1024 * 1024]);
        let pieces = usize::try_from(MAX_FILE_BYTES / (1024 * 1024)).unwrap();
        let frames = || (0..pieces).map(|_| Frame::data(piece.clone())).collect::<Vec<_>>();
        let whole = pumped_frames(&scene, frames(), &mut Discarding).await;
        assert!(matches!(whole, Ok(total) if total == MAX_FILE_BYTES));
        let mut more = frames();
        more.push(Frame::data(Bytes::from_static(b"!")));
        assert!(matches!(pumped_frames(&scene, more, &mut Discarding).await, Err(Refused::TooBig)));
    }

    #[tokio::test]
    async fn a_frame_that_is_no_data_is_passed_over_and_what_comes_after_it_is_read() {
        let scene = scene("up-trailers");
        let frames = vec![
            Frame::data(bytes_of(10)),
            Frame::trailers(hyper::HeaderMap::new()),
            Frame::data(bytes_of(20)),
        ];
        let read = pumped_frames(&scene, frames, &mut Discarding).await;
        assert!(matches!(read, Ok(30)));
    }

    #[test]
    fn a_piece_dropped_on_a_runtime_thread_is_removed_in_the_blocking_pool() {
        runtime_with_the_pool_held().block_on(async {
            let root = std::env::temp_dir().join(format!("tenawa-piece-pool-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&root);
            let folder = root.join("tenawa-received");
            std::fs::create_dir_all(&root).unwrap();
            let (piece, _file) = Piece::start_as(&folder, "pool").unwrap();
            let release = hold_the_pool().await;
            drop(piece);
            assert!(piece_in(&folder).is_some(), "while the pool is held nothing is removed on this thread");
            release.send(()).unwrap();
            until("the piece to be removed", || piece_in(&folder).is_none()).await;
            let _ = std::fs::remove_dir_all(&root);
        });
    }

    #[tokio::test]
    async fn a_piece_is_gone_before_a_transfer_whose_file_could_not_be_put_is_told_to_have_failed() {
        // The twenty names of this second are taken by files that were there.
        let scene = scene("up-gone-before-failed");
        let (ticket, _request, _) = upload_link(&scene).await;
        let folder = received_of(&scene);
        std::fs::create_dir_all(&folder).unwrap();
        let time = scene.bench.remote.now().format("%Y%m%d-%H%M%S").to_string();
        for taken in 0..MAX_SAME_NAME {
            let number = taken + 1;
            let name = if number == 1 { format!("{time}-a.txt") } else { format!("{time}-{number}-a.txt") };
            std::fs::write(folder.join(name), b"there").unwrap();
        }
        // What the disk looks like at the moment the registry is told that the transfer failed.
        let seen = Arc::new(Mutex::new(None));
        let (looking, at_the_end) = (folder.clone(), seen.clone());
        AT_THE_END_OF.lock().unwrap().insert(
            secret::form_of(&ticket),
            Box::new(move || *at_the_end.lock().unwrap() = Some(piece_in(&looking))),
        );
        let (sender, body) = fed(None);
        let task = put(&scene, &ticket, Some("a.txt"), body);
        sender.send(Ok(bytes_of(10))).unwrap();
        drop(sender);
        ended(task).await;
        assert_eq!(*seen.lock().unwrap(), Some(None), "no piece was left when the failure was told");
    }

    #[tokio::test]
    async fn the_record_of_an_upload_is_kept_from_the_moment_its_transfer_ended() {
        let scene = scene("up-record-from-end");
        let (ticket, request, _) = upload_link(&scene).await;
        let (sender, body) = fed(None);
        let task = put(&scene, &ticket, Some("a.txt"), body);
        sender.send(Ok(bytes_of(10))).unwrap();
        drop(sender);
        ended(task).await;
        // Still there just before ten minutes after the end.
        scene.bench.pass(u64::try_from(RESULT_KEPT_S).unwrap() - 1);
        scene.bench.remote.files().sweep(scene.bench.remote.now());
        assert_eq!(state_of_request(&scene, &request).await, "received");
    }

    #[tokio::test]
    async fn a_piece_that_cannot_be_written_is_a_refusal_for_the_disk() {
        let scene = scene("up-disk-full");
        let refused = pumped_into(&scene, &mut NoSpace).await.unwrap_err();
        assert!(matches!(refused, Refused::Disk));
        assert_eq!(plainly(told_for(refused)), (503, NOT_SAVED));
    }

    #[tokio::test]
    async fn a_piece_that_cannot_be_flushed_is_a_refusal_for_the_disk_too() {
        let scene = scene("up-disk-unflushed");
        assert!(matches!(pumped_into(&scene, &mut Unflushed).await, Err(Refused::Disk)));
    }

    // ---- the file work of an upload is not done on a runtime thread ----

    /// A runtime of one thread, with one blocking thread that the test holds:
    /// `(runtime, release)`. While it is held nothing in the blocking pool runs
    /// (a write of a piece, the making of a folder, the putting of a file under
    /// its name), and what is asked of the pool waits; the runtime's own
    /// thread goes on. Letting `release` go (or sending to it) frees the pool.
    fn runtime_with_the_pool_held() -> tokio::runtime::Runtime {
        tokio::runtime::Builder::new_current_thread().enable_all().max_blocking_threads(1).build().unwrap()
    }

    /// Hold the one blocking thread until the returned sender is used.
    async fn hold_the_pool() -> std::sync::mpsc::Sender<()> {
        let (release, held) = std::sync::mpsc::channel::<()>();
        let (started, hold_started) = tokio::sync::oneshot::channel::<()>();
        tokio::task::spawn_blocking(move || {
            let _ = started.send(());
            let _ = held.recv();
        });
        hold_started.await.unwrap();
        release
    }

    /// A task that counts, to show that the runtime's thread is free.
    fn probe() -> (Arc<std::sync::atomic::AtomicUsize>, tokio::task::JoinHandle<()>) {
        let count = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let counting = count.clone();
        let task = tokio::spawn(async move {
            for _ in 0..5 {
                counting.fetch_add(1, Ordering::SeqCst);
                tokio::task::yield_now().await;
            }
        });
        (count, task)
    }

    #[test]
    fn the_folder_and_the_piece_are_made_in_the_blocking_pool_and_not_on_the_runtime_thread() {
        runtime_with_the_pool_held().block_on(async {
            let scene = scene("up-start-off-thread");
            let (ticket, _, _) = upload_link(&scene).await;
            clear_received(&scene);
            let release = hold_the_pool().await;
            let (sender, body) = fed(None);
            let task = put(&scene, &ticket, Some("a.txt"), body);
            sender.send(Ok(bytes_of(10))).unwrap();
            let (count, ran) = probe();
            ran.await.unwrap();
            assert_eq!(count.load(Ordering::SeqCst), 5, "the runtime's thread is free");
            assert_eq!(
                scene.bench.remote.files().state_of(&ticket),
                Some(State::Claimed),
                "the upload is under way"
            );
            assert!(!received_of(&scene).exists(), "while the pool is held the folder is not made");
            release.send(()).unwrap();
            until("the folder to be made", || received_of(&scene).is_dir()).await;
            drop(sender);
            ended(task).await;
        });
    }

    #[test]
    fn a_piece_is_written_in_the_blocking_pool_and_not_on_the_runtime_thread() {
        runtime_with_the_pool_held().block_on(async {
            let scene = scene("up-write-off-thread");
            let (ticket, _, _) = upload_link(&scene).await;
            let (sender, body) = fed(None);
            let task = put(&scene, &ticket, Some("a.txt"), body);
            let folder = received_of(&scene);
            until("a piece", || piece_in(&folder).is_some()).await;
            let release = hold_the_pool().await;
            sender.send(Ok(bytes_of(1000))).unwrap();
            let (count, ran) = probe();
            ran.await.unwrap();
            assert_eq!(count.load(Ordering::SeqCst), 5, "the runtime's thread is free");
            let piece = folder.join(piece_in(&folder).unwrap());
            assert_eq!(
                std::fs::metadata(&piece).unwrap().len(),
                0,
                "while the pool is held nothing is written"
            );
            release.send(()).unwrap();
            until("the bytes to be written", || {
                std::fs::metadata(&piece).is_ok_and(|meta| meta.len() == 1000)
            })
            .await;
            drop(sender);
            ended(task).await;
        });
    }

    #[test]
    fn the_file_is_put_under_its_name_in_the_blocking_pool_and_not_on_the_runtime_thread() {
        runtime_with_the_pool_held().block_on(async {
            let scene = scene("up-put-off-thread");
            let (ticket, request, _) = upload_link(&scene).await;
            let (sender, body) = fed(None);
            let task = put(&scene, &ticket, Some("a.txt"), body);
            sender.send(Ok(bytes_of(1000))).unwrap();
            let folder = received_of(&scene);
            let piece = || piece_in(&folder);
            until("the bytes to be written", || {
                piece().is_some_and(|name| {
                    std::fs::metadata(folder.join(name)).is_ok_and(|meta| meta.len() == 1000)
                })
            })
            .await;
            let release = hold_the_pool().await;
            drop(sender);
            let (count, ran) = probe();
            ran.await.unwrap();
            assert_eq!(count.load(Ordering::SeqCst), 5, "the runtime's thread is free");
            // The last step waits for the pool: the piece is still the piece, the link is still taken.
            assert!(piece().is_some(), "{:?}", names_in(&folder));
            assert_eq!(status_of(&scene, &request).await.unwrap()["state"], "receiving");
            release.send(()).unwrap();
            ended(task).await;
            assert_eq!(status_of(&scene, &request).await.unwrap()["state"], "received");
        });
    }

    #[test]
    fn a_request_dropped_while_the_last_step_waits_in_the_pool_still_ends_as_received() {
        runtime_with_the_pool_held().block_on(async {
            let scene = scene("up-dropped-in-the-last-step");
            let (ticket, request, _) = upload_link(&scene).await;
            let (sender, body) = fed(None);
            let task = put(&scene, &ticket, Some("a.txt"), body);
            sender.send(Ok(bytes_of(1000))).unwrap();
            let folder = received_of(&scene);
            until("the bytes to be written", || {
                piece_in(&folder).is_some_and(|name| {
                    std::fs::metadata(folder.join(name)).is_ok_and(|meta| meta.len() == 1000)
                })
            })
            .await;
            let release = hold_the_pool().await;
            drop(sender);
            // The request has reached its last step (it waits for the pool) when it is dropped.
            settle().await;
            task.abort();
            let _ = task.await;
            release.send(()).unwrap();
            until("the file to be put under its name", || {
                scene.bench.remote.files().state_of(&ticket) == Some(State::Done)
            })
            .await;
            assert_eq!(status_of(&scene, &request).await.unwrap()["state"], "received");
            assert_eq!(names_in(&folder).len(), 1, "the file, and no piece: {:?}", names_in(&folder));
        });
    }

    /// An upload whose bytes are all written and whose last step waits for the
    /// pool, which `runtime_with_the_pool_held` holds: `(scene, ticket, the
    /// request of the link, the request's task, the release of the pool)`.
    async fn upload_at_its_last_step(
        name: &str,
    ) -> (Scene, String, String, tokio::task::JoinHandle<Served>, std::sync::mpsc::Sender<()>) {
        let scene = scene(name);
        let (ticket, request, _) = upload_link(&scene).await;
        let (sender, body) = fed(None);
        let task = put(&scene, &ticket, Some("a.txt"), body);
        sender.send(Ok(bytes_of(1000))).unwrap();
        let folder = received_of(&scene);
        until("the bytes to be written", || {
            piece_in(&folder)
                .is_some_and(|name| std::fs::metadata(folder.join(name)).is_ok_and(|meta| meta.len() == 1000))
        })
        .await;
        let release = hold_the_pool().await;
        drop(sender);
        settle().await;
        (scene, ticket, request, task, release)
    }

    #[test]
    fn a_session_hidden_while_the_last_step_waits_in_the_pool_gets_no_file_under_its_name() {
        runtime_with_the_pool_held().block_on(async {
            let (scene, _ticket, request, task, release) =
                upload_at_its_last_step("up-hidden-last-step").await;
            let store = scene.bench.remote.store().clone();
            store.set_mark(Mark::Hidden, &scene.session).unwrap();
            release.send(()).unwrap();
            ended(task).await;
            store.clear_mark(Mark::Hidden, &scene.session).unwrap();
            assert_eq!(state_of_request(&scene, &request).await, "failed");
            assert!(names_after(&received_of(&scene)).await.is_empty(), "no file, and no piece");
        });
    }

    #[test]
    fn a_link_forgotten_while_the_last_step_waits_in_the_pool_gets_no_file_under_its_name() {
        runtime_with_the_pool_held().block_on(async {
            let (scene, _ticket, _request, task, release) =
                upload_at_its_last_step("up-kept-last-step").await;
            // Its connection is gone from the memory (and still stands in the store).
            scene.bench.remote.files().connection_gone(&scene.maker);
            release.send(()).unwrap();
            ended(task).await;
            assert!(names_after(&received_of(&scene)).await.is_empty(), "no file, and no piece");
        });
    }

    #[tokio::test]
    async fn an_end_that_was_taken_and_is_dropped_without_an_ending_ends_the_transfer_as_failed() {
        let scene = scene("up-taken-dropped");
        let bench = &scene.bench;
        let (ticket, request, _) = upload_link(&scene).await;
        let form = secret::form_of(&ticket);
        assert!(bench.remote.files().claim(&form, bench.remote.now(), Direction::Upload).is_some());
        let slot = bench.remote.files().slot().unwrap();
        let ending = Ending::of(&bench.remote, form, Direction::Upload);
        let transfer = Transfer::begin(slot, ending, || true).body();
        assert_eq!(state_of_request(&scene, &request).await, "receiving");
        drop(transfer.take_end().expect("nothing ended it"));
        assert_eq!(state_of_request(&scene, &request).await, "failed");
    }

    #[tokio::test]
    async fn a_request_of_more_than_two_hundred_characters_is_refused() {
        let scene = scene("up-long-request");
        let refused = status_of(&scene, &"r".repeat(201)).await.unwrap_err();
        assert_eq!(refused.code, ErrorCode::InvalidInput, "{refused:?}");
    }

    /// What the tool says to `input`, made while the pool is held; the session
    /// is hidden (or, with `ends`, finished) while the call waits for the
    /// pool, which is then released.
    async fn asked_while_the_pool_waits(scene: &Scene, input: Value, ends: bool) -> ToolError {
        let release = hold_the_pool().await;
        let (remote, caller) = (scene.bench.remote.clone(), maker_caller(scene));
        let task = tokio::spawn(async move { remote.dispatcher().call(&caller, "file_link", input).await });
        // Drive the call until it is parked at the hop (the pool is held, the runtime has nothing else to do).
        for _ in 0..200 {
            tokio::task::yield_now().await;
        }
        assert!(!task.is_finished(), "the call waits for the pool");
        let store = scene.bench.remote.store();
        if ends {
            scene.bench.fake.finish(&scene.session, 0);
        } else {
            store.set_mark(Mark::Hidden, &scene.session).unwrap();
        }
        release.send(()).unwrap();
        let told = task.await.unwrap();
        if !ends {
            store.clear_mark(Mark::Hidden, &scene.session).unwrap();
        }
        told.unwrap_err()
    }

    #[test]
    fn a_session_hidden_or_finished_while_the_file_of_a_download_is_looked_at_is_told_nothing_of_it() {
        for (what, ends) in [("hidden", false), ("finished", true)] {
            runtime_with_the_pool_held().block_on(async {
                let scene = scene(&format!("down-{what}-in-the-pool"));
                let file = json!({"action": "download", "id": scene.session, "path": "out/chart.png"});
                let refused = asked_while_the_pool_waits(&scene, file, ends).await;
                assert_eq!(refused.code, ErrorCode::NotFound, "{what}: {refused:?}");
                assert_eq!(scene.bench.remote.files().kept(), 0, "{what}: no link was made");
            });
        }
        // Not even what is wrong with the file.
        runtime_with_the_pool_held().block_on(async {
            let scene = scene("down-hidden-nothing-in-the-pool");
            let nothing = json!({"action": "download", "id": scene.session, "path": "out/nothing.png"});
            let refused = asked_while_the_pool_waits(&scene, nothing, false).await;
            assert_eq!(refused.code, ErrorCode::NotFound, "{refused:?}");
        });
    }

    #[test]
    fn a_session_hidden_or_finished_while_the_folder_of_an_upload_is_looked_at_is_told_nothing_of_it() {
        for (what, ends) in [("hidden", false), ("finished", true)] {
            runtime_with_the_pool_held().block_on(async {
                let scene = scene(&format!("up-{what}-in-the-pool"));
                let input = json!({"action": "upload", "id": scene.session});
                let refused = asked_while_the_pool_waits(&scene, input, ends).await;
                assert_eq!(refused.code, ErrorCode::NotFound, "{what}: {refused:?}");
                assert_eq!(scene.bench.remote.files().kept(), 0, "{what}: no link was made");
            });
        }
        // Not even what is wrong with the folder.
        runtime_with_the_pool_held().block_on(async {
            let scene = scene("up-hidden-nothing-in-the-pool");
            clear_received(&scene);
            std::fs::write(received_of(&scene), b"a file").unwrap();
            let input = json!({"action": "upload", "id": scene.session});
            let refused = asked_while_the_pool_waits(&scene, input, false).await;
            assert_eq!(refused.code, ErrorCode::NotFound, "{refused:?}");
        });
    }

    #[test]
    fn the_transfers_time_passing_while_the_last_step_waits_in_the_pool_does_not_fail_it() {
        use super::super::limits::TRANSFER_TIME;
        runtime_with_the_pool_held().block_on(async {
            tokio::time::pause();
            let scene = scene("up-time-in-the-last-step");
            let (ticket, request, _) = upload_link(&scene).await;
            let (sender, body) = fed(None);
            let task = put(&scene, &ticket, Some("a.txt"), body);
            sender.send(Ok(bytes_of(1000))).unwrap();
            let folder = received_of(&scene);
            until("the bytes to be written", || {
                piece_in(&folder).is_some_and(|name| {
                    std::fs::metadata(folder.join(name)).is_ok_and(|meta| meta.len() == 1000)
                })
            })
            .await;
            let release = hold_the_pool().await;
            drop(sender);
            settle().await;
            // Its time and the check interval pass while the last step waits.
            tokio::time::advance(TRANSFER_TIME + WATCH_EVERY * 2).await;
            settle().await;
            release.send(()).unwrap();
            ended(task).await;
            assert_eq!(status_of(&scene, &request).await.unwrap()["state"], "received");
            assert_eq!(names_in(&folder).len(), 1);
        });
    }

    // ---- the name an upload is saved under ----

    #[test]
    fn a_name_is_percent_decoded_as_utf_8_and_a_plus_is_a_plus() {
        assert_eq!(saved_name(Some("%EC%82%AC%EC%A7%84%201.jpg")), "사진 1.jpg");
        assert_eq!(saved_name(Some("a+b%2Bc.txt")), "a+b+c.txt");
        assert_eq!(saved_name(Some("plain.txt")), "plain.txt");
    }

    #[test]
    fn a_name_that_is_missing_or_cannot_be_decoded_is_upload() {
        assert_eq!(saved_name(None), NAMELESS_UPLOAD);
        for broken in ["%", "%4", "%zz", "a%2", "%FF%FE", "%C3"] {
            assert_eq!(saved_name(Some(broken)), NAMELESS_UPLOAD, "{broken}");
        }
    }

    #[test]
    fn a_name_has_no_slash_and_no_backslash_and_cannot_leave_the_folder() {
        // (Literal characters: what the header was decoded to is the business of the decoding's own test.)
        assert_eq!(saved_name(Some("../../CLAUDE.md")), "....CLAUDE.md");
        assert_eq!(saved_name(Some("a\\b\\..\\c.txt")), "ab..c.txt");
    }

    #[test]
    fn a_name_has_no_control_character_and_none_of_the_marks_the_page_leaves_out() {
        assert_eq!(saved_name(Some("a\u{0}b\u{a}c\td\u{1b}e.txt")), "abcde.txt");
        // A direction mark and a zero-width mark (the page's own list).
        assert_eq!(saved_name(Some("a\u{202e}b\u{200b}c.txt")), "abc.txt");
        for mark in ['\u{202e}', '\u{200b}', '\u{feff}', '\u{2066}', '\u{07}'] {
            assert!(!page::is_shown(mark), "{mark:?}");
        }
    }

    #[test]
    fn a_name_of_blanks_is_upload_and_blanks_at_its_ends_are_dropped() {
        assert_eq!(saved_name(Some("   ")), NAMELESS_UPLOAD);
        assert_eq!(saved_name(Some("  a b  ")), "a b");
    }

    #[test]
    fn a_name_is_at_most_a_hundred_and_twenty_characters() {
        let long = "x".repeat(500);
        assert_eq!(saved_name(Some(&long)), "x".repeat(MAX_UPLOAD_NAME_CHARS));
        assert_eq!(
            saved_name(Some(&"x".repeat(MAX_UPLOAD_NAME_CHARS))).chars().count(),
            MAX_UPLOAD_NAME_CHARS
        );
        assert_eq!(
            saved_name(Some(&"x".repeat(MAX_UPLOAD_NAME_CHARS - 1))).chars().count(),
            MAX_UPLOAD_NAME_CHARS - 1
        );
    }

    #[test]
    fn a_name_is_at_most_two_hundred_bytes_and_is_cut_between_characters() {
        // Three bytes each: as many as fit under the bound, and no half of one.
        let hangul = "가".repeat(100);
        let fit = MAX_UPLOAD_NAME_BYTES / 3;
        let saved = saved_name(Some(&hangul));
        assert_eq!(saved, "가".repeat(fit));
        assert!(saved.len() <= MAX_UPLOAD_NAME_BYTES);
        // Two bytes each: a hundred of them are within both bounds.
        let two = "é".repeat(100);
        let saved = saved_name(Some(&two));
        assert_eq!(saved.chars().count(), 100, "100 characters of two bytes fit");
        assert!(saved.len() <= MAX_UPLOAD_NAME_BYTES);
    }

    mod joined;
}
