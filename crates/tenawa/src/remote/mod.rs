//! The remote MCP entrance: the one door for callers from outside.
//!
//! # What it is
//!
//! An HTTP listener on `127.0.0.1` and nowhere else, run by the service as
//! the job `remote`. Outside traffic reaches it only through the tunnel
//! another layer sets up; the addresses it tells apps about are built from
//! the outside address of the settings ([`address::Addresses`]), or from
//! its own loopback address when none is configured.
//!
//! It listens as soon as there is something to serve: an outside address
//! in the settings, or a connection (a key, an approved login). A computer
//! on which tenawa was merely installed has no listener at all. The
//! setting `remote.enabled` overrides this either way ([`http::wanted`]).
//!
//! This is decided again and again while the service runs, never once and
//! for all. A computer whose role becomes `member`, or whose
//! `remote.enabled` becomes `false`, refuses every request from the next
//! one on and stops listening within a few seconds
//! ([`http::CHECK_EVERY`]); a call that is still open then answers
//! `unauthorized` instead of its answer ([`server::answer_while_admitted`]).
//! A first key opens the entrance at once, and any other change that makes
//! it wanted within [`http::LOOK_AGAIN`].
//!
//! It serves three things:
//!
//! - **MCP over streamable HTTP** at the outside address itself. Every
//!   request is admitted by its bearer token against the store, becomes
//!   `Caller::connection(name, level)` and goes through the service's one
//!   dispatcher, which checks the level, hides hidden sessions, redacts
//!   every result and writes the history under the connection's name. The
//!   tool list is the dispatcher's list for that caller. The protocol
//!   itself is the official Rust MCP SDK (`rmcp`), served without sessions:
//!   nothing is kept between two requests, so a revoke or a level change
//!   holds from the next request on. A call already running is not cut and
//!   is recorded as it ended, but its answer is given only while its
//!   connection is still admitted: after a revoke, once this computer is
//!   joined, or when the entrance is switched off, it is `unauthorized`,
//!   at the next check, every [`http::CHECK_EVERY`] (a change of the level
//!   alone does not stop the answer, and the token is not looked at;
//!   [`server::answer_while_admitted`]).
//! - **The MCP standard login** for a server that is its own authorization
//!   server ([`login`]): metadata, app registration, the authorization-code
//!   grant with PKCE, renewal. It asks for no password and uses no account
//!   of an outside identity provider. What decides is a person at the main
//!   computer: the page shows a confirmation number, and
//!   `tenawa approve <number>` there, with a level chosen, makes the
//!   connection ([`approvals`], [`manage`]).
//! - **File links** at `/file` ([`files`]): the address a `full` connection
//!   got from the tool `file_link` is its own key. `GET` shows a page and
//!   uses nothing up; `POST` sends the one file of a download link once, as a
//!   stream; `PUT` receives the one file of an upload link once, into the
//!   folder `tenawa-received` of the folder the session was started in (its
//!   body is read piece by piece).
//!
//! # What always holds
//!
//! - Without a token that was issued through an approved request or as a
//!   key, nothing works: HTTP 401 with the header that tells an app where
//!   to learn how to log in.
//! - No connection without a chosen level. There is no default anywhere.
//! - Tokens, keys, authorization codes, page tickets, the tickets of file
//!   links and code verifiers are never written to the log or the history,
//!   and nothing but a non-reversible form of them is kept, in memory or on
//!   disk. (The one place a file link's ticket is, is the `url` that the
//!   tool answers with.) The `request` of an upload link is no ticket and
//!   opens nothing here: it is kept as it is, to be asked about with `status`.
//! - Everything reachable without a token is bounded ([`limits`]).
//!
//! # Joined computers
//!
//! The line of joined computers arrives at the same listener ([`link`]),
//! at an address of its own that is no MCP address: a joined computer is
//! never an outside caller ([`server::caller_for`]). A computer asking to
//! join goes into the same list as a login ([`approvals::Ask::Join`]) and
//! is decided by the same commands ([`manage`]), without a level.

pub mod address;
pub mod approvals;
pub mod files;
pub mod http;
pub mod limits;
pub mod link;
pub mod login;
pub mod manage;
pub mod page;
pub mod secret;
pub mod server;
#[cfg(test)]
mod tests;

use crate::assemble::Assembly;
use crate::health::Health;
use crate::job::{Job, Shutdown};
use crate::upkeep::Log;
use approvals::Approvals;
use files::FileLinks;
use limits::Limits;
use std::collections::HashMap;
use std::net::SocketAddr;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;
use tenawa_core::{ErrorCode, ToolError};
use tenawa_store::chrono::{DateTime, TimeDelta, Utc};
use tenawa_store::{Connection, Settings, Store, StoreError};
use tenawa_tools::Dispatcher;
use tokio::sync::{Notify, watch};

/// The name of the service's job that runs the entrance.
pub const JOB: &str = "remote";

/// How often `last_used_at` of one connection is written at most.
const TOUCH_EVERY_S: i64 = 60;

/// Everything the entrance, the login and the commands of the main computer
/// share. One per service.
pub struct Remote {
    dispatcher: Dispatcher,
    health: Arc<Health>,
    log: Log,
    approvals: Approvals,
    limits: Limits,
    /// The file links, which the tool `file_link` makes and the entrance
    /// serves: the same memory the tool was given.
    files: FileLinks,
    /// Where the entrance listens, once it does.
    bound: watch::Sender<Option<SocketAddr>>,
    /// Raised when there may be something new to serve.
    look_again: Notify,
    /// When each connection's `last_used_at` was last written.
    touched: Mutex<HashMap<String, DateTime<Utc>>>,
    /// Held while a connection is named and made, so that two at once
    /// cannot take one name.
    naming: Mutex<()>,
    /// The main computer's side of the line of joined computers. Not set
    /// on a computer that is itself joined to a main one.
    link: std::sync::OnceLock<tenawa_link::Hub>,
}

impl std::fmt::Debug for Remote {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.debug_struct("Remote").field("bound", &self.bound()).finish_non_exhaustive()
    }
}

impl Remote {
    /// The shared state over the service's dispatcher. `files` is the memory
    /// of the file links that the dispatcher's tool `file_link` keeps its
    /// links in.
    pub fn new(dispatcher: Dispatcher, health: Arc<Health>, log: Log, files: FileLinks) -> Remote {
        Remote {
            dispatcher,
            health,
            log,
            approvals: Approvals::new(),
            limits: Limits::new(),
            files,
            bound: watch::Sender::new(None),
            look_again: Notify::new(),
            touched: Mutex::new(HashMap::new()),
            naming: Mutex::new(()),
            link: std::sync::OnceLock::new(),
        }
    }

    /// Let joined computers arrive here: their messages go to `hub`.
    pub fn set_link(&self, hub: tenawa_link::Hub) {
        let _ = self.link.set(hub);
    }

    /// Where the messages of joined computers go, if this computer takes any.
    pub fn link(&self) -> Option<&tenawa_link::Hub> {
        self.link.get()
    }

    /// The entrance closed. A main computer does not count that against
    /// its joined computers, until [`Remote::entrance_decided`].
    pub(crate) fn entrance_closed(&self) {
        if let Some(hub) = self.link() {
            hub.entrance_closed();
        }
    }

    /// The entrance listens again (`true`), or does not for now.
    pub(crate) fn entrance_decided(&self, listening: bool) {
        if let Some(hub) = self.link() {
            hub.entrance_decided(listening);
        }
    }

    /// The service's one dispatcher.
    pub fn dispatcher(&self) -> &Dispatcher {
        &self.dispatcher
    }

    /// The store of this computer.
    pub fn store(&self) -> &Store {
        self.dispatcher.context().store()
    }

    /// Now, by the service's clock.
    pub fn now(&self) -> DateTime<Utc> {
        self.dispatcher.context().now()
    }

    /// The requests waiting for a person.
    pub fn approvals(&self) -> &Approvals {
        &self.approvals
    }

    /// The bounds on what can be done without a token.
    pub fn limits(&self) -> &Limits {
        &self.limits
    }

    /// The file links.
    pub fn files(&self) -> &FileLinks {
        &self.files
    }

    /// Where the entrance listens; `None` while it does not.
    pub fn bound(&self) -> Option<SocketAddr> {
        *self.bound.borrow()
    }

    pub(crate) fn set_bound(&self, address: Option<SocketAddr>) {
        self.bound.send_replace(address);
        // The tool `file_link` gives an address only while the entrance
        // listens: it is told what this knows.
        self.files.set_bound(address);
    }

    /// Tell the entrance that there may be something to serve now (a first
    /// connection was made), so that it does not wait to find out.
    pub fn look_again(&self) {
        self.look_again.notify_one();
    }

    /// Wait until somebody says there may be something to serve.
    pub(crate) async fn told_to_look_again(&self) {
        self.look_again.notified().await;
    }

    /// Where the entrance listens, waiting up to `time` for it to start.
    pub async fn listening_within(&self, time: Duration) -> Option<SocketAddr> {
        let mut bound = self.bound.subscribe();
        let listening = tokio::time::timeout(time, bound.wait_for(Option::is_some)).await;
        listening.ok().and_then(Result::ok).and_then(|address| *address)
    }

    /// Hold this while choosing a connection's name and making the
    /// connection: only this service makes connections, so the name is
    /// still free when the connection is written.
    pub(crate) fn naming(&self) -> std::sync::MutexGuard<'_, ()> {
        self.naming.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The service's log.
    pub(crate) fn log(&self) -> Log {
        self.log.clone()
    }

    /// One line in the service's log. Never a secret.
    pub fn say(&self, text: &str) {
        self.log.line(text);
    }

    /// Remember a problem for `tenawa status`, and say it once.
    pub fn problem(&self, message: String) {
        if self.health.problem(message.clone()) {
            self.log.line(&message);
        }
    }

    /// Remember, in memory only, that a request came in by the outside
    /// address's host name just now. Only the time: it writes nothing to
    /// the log or to a file.
    pub fn outside_request(&self) {
        self.health.outside_request();
    }

    /// The settings, or `internal` in words that quote nothing of the file.
    pub fn settings(&self) -> Result<Settings, ToolError> {
        self.store().settings().map_err(|error| {
            self.problem(format!("The settings cannot be used: {error}."));
            ToolError::new(ErrorCode::Internal, "The settings of this computer cannot be used.")
        })
    }

    /// `internal` for a store that refused, with the detail kept on this
    /// computer.
    pub fn store_failure(&self, error: &StoreError) -> ToolError {
        self.problem(format!("tenawa could not use its own files: {error}."));
        ToolError::new(ErrorCode::Internal, "tenawa could not use its own files on this computer.")
    }

    /// Note that a connection was used: at most one write a minute for each.
    pub fn touch(&self, connection: &Connection) {
        let now = self.now();
        {
            let mut touched = self.touched.lock().unwrap_or_else(PoisonError::into_inner);
            let recent = touched
                .get(&connection.id)
                .is_some_and(|last| now.signed_duration_since(*last) < TimeDelta::seconds(TOUCH_EVERY_S));
            if recent {
                return;
            }
            touched.insert(connection.id.clone(), now);
        }
        if let Err(error) = self.store().touch_connection(&connection.id, now) {
            self.problem(format!("The use of a connection could not be noted: {error}."));
        }
    }

    /// Forget what has run out: requests nobody approved, approved logins
    /// nobody collected, logins that can no longer be renewed, file links.
    pub fn sweep(&self) {
        let now = self.now();
        self.files.sweep(now);
        for abandoned in self.approvals.sweep(now) {
            self.revoke_quietly(&abandoned.id);
            let why = match abandoned.kind {
                tenawa_store::ConnectionKind::Member => {
                    "the computer that asked to join never collected its key"
                }
                _ => "its app never collected the approved login",
            };
            self.say(&format!("connection {} was removed: {why}", abandoned.id));
        }
        let Ok(settings) = self.settings() else { return };
        let unredeemed_after = limits::seconds(settings.login.request_ttl_s)
            .checked_add(&TimeDelta::seconds(limits::COLLECT_S + limits::CODE_S))
            .unwrap_or(TimeDelta::MAX);
        match self.store().prune_logins(now, unredeemed_after) {
            Ok(removed) => {
                for connection in removed {
                    self.connection_gone(&connection.id);
                    self.say(&format!(
                        "connection {} was removed: its login can no longer be renewed",
                        connection.id
                    ));
                }
            }
            Err(error) => self.problem(format!("Old logins could not be removed: {error}.")),
        }
    }

    /// Remove a connection whose login went wrong.
    pub(crate) fn revoke_quietly(&self, id: &str) {
        if let Err(error) = self.store().revoke_connection(id) {
            self.problem(format!("A connection could not be removed: {error}."));
        }
        self.connection_gone(id);
    }

    /// The connection `id` is revoked or removed: the file links it made are
    /// no longer served.
    pub(crate) fn connection_gone(&self, id: &str) {
        self.files.connection_gone(id);
    }
}

/// Add the remote entrance to what the service runs: its job, and the
/// operations of the inside channel that approve, deny, list, issue keys
/// and manage connections.
pub fn attach(mut assembly: Assembly, shutdown: &Shutdown, log: &Log) -> Assembly {
    let remote = Arc::new(Remote::new(
        assembly.dispatcher.clone(),
        assembly.health.clone(),
        log.clone(),
        assembly.files.clone(),
    ));
    // The main computer takes joined computers at this entrance; requests
    // to join wait in the same list as logins. A computer that serves only
    // itself ([`crate::assemble::Link::Alone`]) takes none: with no link set,
    // every request of the line is answered 404.
    if let crate::assemble::Link::Main(hub) = &assembly.link {
        remote.set_link(hub.clone());
        hub.set_desk(Arc::new(link::Desk(remote.clone())));
    }
    assembly.ops.extend(manage::ops(&remote));
    assembly.jobs.push(Job::new(JOB, http::run(remote, shutdown.clone())));
    assembly
}
