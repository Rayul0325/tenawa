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
//!
//! # Where things are
//!
//! `memory.rs`: what a link is for, and [`FileLinks`]. `tool.rs`: `file_link`.
//! `requests.rs`: what the entrance does for `GET`, `POST` and `PUT`.
//! `transfer.rs`: one transfer and its one end. `disk.rs`: what an upload
//! writes. Beside them the far path and the hand, named above.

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

mod disk;
mod far;
mod far_upload;
mod hand;
mod memory;
mod requests;
mod tool;
mod transfer;

pub use far::{FarDownload, FarFile, page, press};
pub use far_upload::{FarLanding, get, put};
pub use hand::FileHand;
pub use memory::{Direction, End, FileLinks, Found, Full, LinkKind, Received, Source, State, Status};
pub use requests::{Download, Served, content_disposition, look, receive, take, ticket_of};
pub use tool::tools;
pub use transfer::FileBody;

// What the modules above share among themselves (each begins with `use super::*`).
use disk::*;
use requests::*;
use tool::*;
use transfer::*;

#[cfg(test)]
#[cfg(unix)]
mod tests;
