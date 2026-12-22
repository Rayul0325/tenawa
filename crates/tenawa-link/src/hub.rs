//! The main computer's side: who is joined, who is there right now, and
//! what goes to and comes from each joined computer.
//!
//! The [`Hub`] is what stands behind the [`Entrance`]. For every message it
//! first finds out who sent it: the join key must be the key of a `member`
//! connection in this computer's store, looked up anew each time, so a
//! revoked computer is refused from its next message on. Only the two
//! messages that ask to join come without a key; they go to the
//! [`JoinDesk`], where a person decides.
//!
//! # Who is there
//!
//! A joined computer keeps asking [`Up::Wait`]. While such a question is
//! held, or one ended less than [`Timing::grace`] ago, the computer is
//! connected. Otherwise it is not: calls aimed at it are
//! `host_unavailable` at once, and so is what still waited in its queue.
//! What had already been handed to it may have been carried out: whoever
//! waits for that is answered as for an order that took too long (a tool
//! call: `timeout`), never with `host_unavailable`, which promises that
//! nothing happened. The alerts are told that nobody can tell what its
//! sessions do (which is not the same as their having ended).
//!
//! While the main computer's own entrance is closed because its service
//! puts itself together anew, no joined computer can ask anything. That
//! time is not counted against them ([`Hub::entrance_closed`]): each stays
//! what it was, and the grace starts when the entrance listens again
//! ([`Hub::entrance_decided`]).
//!
//! # A computer that is removed
//!
//! Revoking a joined computer's connection (or its own `leave`) takes
//! effect at once ([`Hub::removed`]): it is in no list, nothing new is
//! handed to it, and its key opens nothing. A call that had already been
//! handed to it runs to its end there, and its answer is still taken and
//! returned to whoever waits for it; for that the non-reversible form of
//! the key is kept in memory for exactly as long as somebody still waits
//! for such an answer, which is never longer than a call may take.
//!
//! # Orders
//!
//! What the main computer wants of a joined one ([`Order`]) is put into
//! that computer's queue and handed out as the answer to its next
//! [`Up::Wait`]; the outcome comes back as [`Up::Answer`]. Queues are
//! bounded, and every order has a time limit.
//!
//! # Files
//!
//! Four orders are about files ([`Order::is_file`]). One is handed out only
//! in the answer to a [`Up::Wait`] that says [`FILES_WORD`]: a computer that
//! does not know them cannot read an answer that holds one, and loses the
//! orders beside it. What a computer last said it can do is kept per
//! `Member` and forgotten at its next `Hello` ([`Hub::can_carry_files`]).
//! The transfers whose streams the entrance takes, and the end of an
//! upload, are in `files.rs`.

use crate::wire::{
    Down, FILES_WORD, MAX_PICTURE_SESSIONS, Order, OrderEnvelope, Outcome, Up, WireAudience, WireCaller,
    WireComputer, WireSessions, accepted, refused,
};
use crate::{JoinDesk, Packet, Timing, marks};
use futures_util::future::join_all;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet, HashMap, VecDeque};
use std::future::Future;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, RwLock};
use std::time::Duration;
use tenawa_alerts::{Inlet, Report, Reported};
use tenawa_core::{CallerKind, ErrorCode, ToolError, ToolResult};
use tenawa_store::chrono::{DateTime, TimeDelta, Utc};
use tenawa_store::{Connection, ConnectionKind, EndedHidden, HiddenNow};
use tenawa_tools::{BoxFuture, Caller, Dispatcher, ThisComputer};
use tokio::sync::{Notify, oneshot};
use tokio::time::Instant;

mod files;

pub use files::{Download, EndAsker, FileCarry, MAX_STREAM_BYTES, Upload};

/// How many orders may wait for one joined computer.
pub const MAX_QUEUED: usize = 256;
/// How many orders one answer to [`Up::Wait`] hands out.
const MAX_ORDERS_AT_ONCE: usize = 32;
/// How often `last_used_at` of a joined computer's connection is written.
const TOUCH_EVERY_S: i64 = 60;

/// One joined computer as `tenawa status` shows it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MemberStatus {
    pub host: String,
    pub connected: bool,
}

struct Member {
    /// How many of its `wait` questions are held right now.
    waiting: usize,
    /// When it was last heard from.
    seen: Option<Instant>,
    /// Whether it counted as connected when last looked at.
    connected: bool,
    queue: VecDeque<OrderEnvelope>,
    pending: HashMap<u64, oneshot::Sender<Reply>>,
    wake: Arc<Notify>,
    /// The non-reversible form of the key it was last heard with.
    key_form: Option<KeyForm>,
    /// What its last standing question said it can do.
    can: Heard,
}

/// What a joined computer's last standing question said it can do, as far as
/// the orders about files go (see [`FILES_WORD`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Heard {
    /// It has not asked yet, since it said hello: nothing is known.
    Nothing,
    /// It asked, and did not say the word (an earlier version, or one that
    /// has no hand for files).
    NoWord,
    /// It asked, and said the word.
    Word,
}

/// The non-reversible form of a join key, kept in memory only.
type KeyForm = [u8; 32];

fn form_of(key: &str) -> KeyForm {
    Sha256::digest(key.as_bytes()).into()
}

/// Whether two forms are the same, without stopping at the first difference.
fn same_form(left: &KeyForm, right: &KeyForm) -> bool {
    left.iter().zip(right).fold(0u8, |differs, (a, b)| differs | (a ^ b)) == 0
}

/// A computer that was removed while calls handed to it were under way.
/// It is no computer any more: it is in no list, gets no new call and its
/// key opens nothing. Only the answers to those calls are still taken
/// from that key, for as long as somebody waits for one: an entry is gone
/// with its last waiting caller, and every caller gives up when the time
/// of its call is over.
struct Leaving {
    key_form: KeyForm,
    pending: HashMap<u64, oneshot::Sender<Reply>>,
}

/// What whoever waits for an order is told.
enum Reply {
    /// The joined computer answered.
    Answered(Outcome),
    /// The order had been handed to the joined computer, which went out of
    /// reach before it answered: it may have been carried out.
    Lost,
}

impl Member {
    fn new() -> Member {
        Member {
            waiting: 0,
            seen: None,
            connected: false,
            queue: VecDeque::new(),
            pending: HashMap::new(),
            wake: Arc::new(Notify::new()),
            key_form: None,
            can: Heard::Nothing,
        }
    }
}

struct Inner {
    /// What the service is made of right now. The hub itself outlives a
    /// service that puts itself together anew (the calls under way and
    /// the joined computers stay); these parts are the new service's.
    this: RwLock<Arc<ThisComputer>>,
    timing: Timing,
    dispatcher: RwLock<Option<Dispatcher>>,
    inlet: RwLock<Option<Inlet>>,
    desk: RwLock<Option<Arc<dyn JoinDesk>>>,
    members: Mutex<BTreeMap<String, Member>>,
    /// Removed computers whose handed-out calls are still awaited.
    leaving: Mutex<Vec<Leaving>>,
    next_order: AtomicU64,
    /// The main computer's own entrance is closed for a moment: nobody is
    /// counted out of reach for not asking.
    entrance_closed: AtomicBool,
    touched: Mutex<HashMap<String, DateTime<Utc>>>,
    /// The computers the alerts were told something about.
    told: Mutex<BTreeSet<String>>,
    /// Removed computers that could not be written down yet, and when
    /// each was removed.
    to_note: Mutex<Vec<(String, DateTime<Utc>)>>,
    /// The transfers of files that were ordered on joined computers and are
    /// open now: each is owned by the handle its opener holds.
    transfers: files::Transfers,
}

/// See the module documentation. Cheap to clone.
#[derive(Clone)]
pub struct Hub {
    inner: Arc<Inner>,
}

impl std::fmt::Debug for Hub {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.debug_struct("Hub").field("host", &self.this().host()).finish_non_exhaustive()
    }
}

fn unavailable(host: &str) -> ToolError {
    ToolError::new(
        ErrorCode::HostUnavailable,
        format!(
            "The computer \"{host}\" cannot be reached right now: it is not connected to the main computer."
        ),
    )
}

fn unknown(host: &str) -> ToolError {
    ToolError::new(ErrorCode::HostUnknown, format!("No computer is named \"{host}\"."))
}

fn unauthorized() -> ToolError {
    ToolError::new(
        ErrorCode::Unauthorized,
        "The main computer does not know this computer's join key (it was never joined, or it was removed).",
    )
}

fn invalid(message: impl Into<String>) -> ToolError {
    ToolError::new(ErrorCode::InvalidInput, message)
}

/// What a file is answered with when the computer it was meant for did not say
/// that it can carry one: nothing was sent.
fn no_word() -> ToolError {
    ToolError::new(
        ErrorCode::Unsupported,
        "That computer did not say that it can carry files (it runs an earlier version, or is not ready yet).",
    )
}

/// Takes an order back out when nobody waits for its answer any more.
struct Asked<'a> {
    hub: &'a Hub,
    host: &'a str,
    id: u64,
    /// Where the answer arrives.
    answer: oneshot::Receiver<Reply>,
}

impl Asked<'_> {
    /// Nobody waits for the answer any more: the call is taken out,
    /// wherever it is.
    fn let_go(&mut self) {
        // First of all the other side is told that nobody listens: a
        // computer that is being removed in this very moment then does not
        // keep this call as one it still owes (`Hub::keep_owed`), although
        // this finds neither the computer nor such an entry.
        self.answer.close();
        if let Some(member) = self.hub.members().get_mut(self.host) {
            member.pending.remove(&self.id);
            member.queue.retain(|order| order.id != self.id);
        }
        // A removed computer whose last owed answer this was is forgotten
        // for good, its key with it.
        self.hub.leaving().retain_mut(|leaving| {
            leaving.pending.remove(&self.id);
            !leaving.pending.is_empty()
        });
    }
}

impl Drop for Asked<'_> {
    fn drop(&mut self) {
        self.let_go();
    }
}

/// Counts a held `wait` question for as long as it is held.
struct Held<'a> {
    hub: &'a Hub,
    host: &'a str,
}

impl Drop for Held<'_> {
    fn drop(&mut self) {
        if let Some(member) = self.hub.members().get_mut(self.host) {
            member.waiting = member.waiting.saturating_sub(1);
            member.seen = Some(Instant::now());
        }
    }
}

impl Hub {
    /// The hub of the main computer `this`.
    pub fn new(this: Arc<ThisComputer>, timing: Timing) -> Hub {
        Hub {
            inner: Arc::new(Inner {
                this: RwLock::new(this),
                timing,
                dispatcher: RwLock::new(None),
                inlet: RwLock::new(None),
                desk: RwLock::new(None),
                members: Mutex::new(BTreeMap::new()),
                leaving: Mutex::new(Vec::new()),
                next_order: AtomicU64::new(0),
                entrance_closed: AtomicBool::new(false),
                touched: Mutex::new(HashMap::new()),
                told: Mutex::new(BTreeSet::new()),
                to_note: Mutex::new(Vec::new()),
                transfers: files::Transfers::default(),
            }),
        }
    }

    /// The dispatcher calls of joined computers run through: the service's
    /// one dispatcher. (It is built after the hub, because its tools reach
    /// the joined computers through the hub.)
    pub fn attach(&self, dispatcher: Dispatcher) {
        *self.inner.dispatcher.write().unwrap_or_else(PoisonError::into_inner) = Some(dispatcher);
    }

    /// Where what joined computers say about their sessions goes: the
    /// inlet of this computer's alert watcher.
    pub fn set_inlet(&self, inlet: Inlet) {
        *self.inner.inlet.write().unwrap_or_else(PoisonError::into_inner) = Some(inlet);
    }

    /// Where requests to join are opened and collected.
    pub fn set_desk(&self, desk: Arc<dyn JoinDesk>) {
        *self.inner.desk.write().unwrap_or_else(PoisonError::into_inner) = Some(desk);
    }

    /// The service was put together anew (this computer was given another
    /// name): the hub stays, with every joined computer and every call
    /// under way, and is the new service's from now on. `attach`,
    /// `set_inlet` and `set_desk` follow with the new service's parts.
    pub fn moved_to(&self, this: Arc<ThisComputer>) {
        *self.inner.this.write().unwrap_or_else(PoisonError::into_inner) = this;
    }

    /// Whether `other` is this very hub.
    pub fn is(&self, other: &Hub) -> bool {
        Arc::ptr_eq(&self.inner, &other.inner)
    }

    /// This (the main) computer.
    pub fn this(&self) -> Arc<ThisComputer> {
        self.inner.this.read().unwrap_or_else(PoisonError::into_inner).clone()
    }

    fn members(&self) -> MutexGuard<'_, BTreeMap<String, Member>> {
        self.inner.members.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn leaving(&self) -> MutexGuard<'_, Vec<Leaving>> {
        self.inner.leaving.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The computer `host` is no longer joined (its connection was revoked,
    /// or it left). From this moment it is in no list and nothing new is
    /// handed to it: what waited in its queue fails, and whoever holds a
    /// question of it is told to let go. A call that was already handed to
    /// it is still answered ([`Leaving`]).
    ///
    /// Whoever removes a `member` connection calls this right away; the
    /// hub's own rounds find out too, a moment later.
    pub fn removed(&self, host: &str) {
        let this = self.this();
        // Nobody can ask this computer any more whether a session of it
        // was hidden. Where its entries end is written down, so that they
        // are never shown outside, whoever has its name later; and what
        // was remembered of it for outside connections is dropped.
        self.inner
            .to_note
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push((host.to_string(), this.clock().now()));
        self.note_removed();
        this.withheld().forget_computer(host);
        // Whatever streams from or to it are under way are cut, and nothing
        // more is taken from it.
        self.inner.transfers.cut_those_of(host);
        if let Some(member) = self.take_out(host) {
            self.keep_owed(member);
        }
    }

    /// Write down the computers that were removed and are not written down
    /// yet. What cannot be written now is tried again at every look.
    fn note_removed(&self) {
        let this = self.this();
        let mut to_note = self.inner.to_note.lock().unwrap_or_else(PoisonError::into_inner);
        to_note.retain(|(host, at)| this.store().note_computer_removed(host, *at).is_err());
    }

    /// The first half of [`Hub::removed`]: `host` is in no list any more,
    /// and whoever holds a question of it is told to let go.
    fn take_out(&self, host: &str) -> Option<Member> {
        let member = self.members().remove(host)?;
        member.wake.notify_waiters();
        Some(member)
    }

    /// The second half: the calls that had been handed to the removed
    /// computer and that somebody still waits for are kept as owed.
    fn keep_owed(&self, mut member: Member) {
        // Handed out: asked for and no longer in the queue.
        let queued: BTreeSet<u64> = member.queue.iter().map(|order| order.id).collect();
        member.pending.retain(|id, _| !queued.contains(id));
        let mut leaving = self.leaving();
        // A caller may have stopped waiting between the two halves; it
        // found neither the computer nor this entry to take its call out
        // of. Such a call is owed to nobody.
        member.pending.retain(|_, waiting| !waiting.is_closed());
        if let (Some(key_form), false) = (member.key_form, member.pending.is_empty()) {
            leaving.push(Leaving { key_form, pending: member.pending });
        }
    }

    /// Whether `key` is the key of a computer that was removed while calls
    /// handed to it were under way: its answers to those are still taken.
    pub fn awaits_answers_of(&self, key: &str) -> bool {
        let form = form_of(key);
        self.leaving().iter().any(|leaving| same_form(&leaving.key_form, &form))
    }

    /// Take the answer to a call that was handed to a computer before it
    /// was removed. `false` when `key` is no such computer's.
    fn late_answer(&self, key: &str, order: u64, answer: Outcome) -> bool {
        let form = form_of(key);
        let mut leaving = self.leaving();
        let Some(of) = leaving.iter_mut().find(|of| same_form(&of.key_form, &form)) else {
            return false;
        };
        // (Whoever waited takes its call back out, and with the last one
        // the entry goes: see `Asked`.)
        if let Some(waiting) = of.pending.remove(&order) {
            let _ = waiting.send(Reply::Answered(answer));
        }
        true
    }

    /// Whether `host` is a joined computer by the store as it is now.
    /// `None` when the store cannot be read.
    fn is_joined(&self, host: &str) -> Option<bool> {
        Some(self.joined()?.iter().any(|connection| connection.name == host))
    }

    /// The `member` connections of the store, or `None` when the file
    /// cannot be read right now.
    fn joined(&self) -> Option<Vec<Connection>> {
        let connections = self.this().store().connections().ok()?;
        Some(connections.into_iter().filter(|connection| connection.kind == ConnectionKind::Member).collect())
    }

    /// The id of the `member` connection that has the name `host` now: which
    /// joined computer that name stands for at this moment. A computer that was
    /// removed and another that joined under its name are two connections. Names
    /// are compared exactly, as everywhere in the hub. `None` when no joined
    /// computer has the name, or the file cannot be read.
    pub fn member_connection(&self, host: &str) -> Option<String> {
        let joined = self.joined()?;
        joined.into_iter().find(|connection| connection.name == host).map(|connection| connection.id)
    }

    /// The names of the joined computers, as the store has them now.
    pub fn member_hosts(&self) -> Vec<String> {
        match self.joined() {
            Some(joined) => joined.into_iter().map(|connection| connection.name).collect(),
            None => self.members().keys().cloned().collect(),
        }
    }

    fn connected(&self, member: &Member) -> bool {
        // While this computer's own entrance is closed nobody can ask: each
        // joined computer stays what it was.
        if self.inner.entrance_closed.load(Ordering::SeqCst) {
            return member.connected;
        }
        member.waiting > 0 || member.seen.is_some_and(|seen| seen.elapsed() <= self.inner.timing.grace)
    }

    /// This computer's own entrance closed (its service puts itself
    /// together anew, or stops). Until [`Hub::entrance_decided`], a joined
    /// computer is not counted out of reach for not asking, and the calls
    /// that are under way with it go on.
    pub fn entrance_closed(&self) {
        self.inner.entrance_closed.store(true, Ordering::SeqCst);
    }

    /// The entrance has decided: it listens again (`true`), or it does not
    /// for now (not wanted by the settings, or it could not). Either way
    /// joined computers are counted again from this moment. When it
    /// listens, the grace of each computer that was there starts now.
    pub fn entrance_decided(&self, listening: bool) {
        if !self.inner.entrance_closed.swap(false, Ordering::SeqCst) || !listening {
            return;
        }
        let now = Instant::now();
        for member in self.members().values_mut().filter(|member| member.connected) {
            member.seen = Some(now);
        }
    }

    /// Whether the joined computer `host` is there right now.
    pub fn is_connected(&self, host: &str) -> bool {
        self.members().get(host).is_some_and(|member| self.connected(member))
    }

    /// The joined computers and whether each is connected.
    pub fn status(&self) -> Vec<MemberStatus> {
        let hosts = self.member_hosts();
        hosts.into_iter().map(|host| MemberStatus { connected: self.is_connected(&host), host }).collect()
    }

    /// Follow who is joined and who is there, until `shutdown` completes.
    pub async fn run(self, shutdown: impl Future<Output = ()>) {
        tokio::pin!(shutdown);
        loop {
            tokio::select! {
                biased;
                () = &mut shutdown => return,
                () = tokio::time::sleep(self.inner.timing.check) => self.round().await,
            }
        }
    }

    /// One look at who is joined and who is there: a computer that is no
    /// longer joined is dropped, one that went out of reach has what was
    /// under way for it failed, and the alerts are told about both.
    pub async fn round(&self) {
        self.note_removed();
        let joined = self.joined().map(|joined| -> BTreeSet<String> {
            joined.into_iter().map(|connection| connection.name).collect()
        });
        let mut reports = Vec::new();
        {
            let mut members = self.members();
            if let Some(joined) = &joined {
                let gone: Vec<String> =
                    members.keys().filter(|host| !joined.contains(*host)).cloned().collect();
                drop(members);
                for host in gone {
                    self.removed(&host);
                }
                members = self.members();
                for host in joined {
                    members.entry(host.clone()).or_insert_with(Member::new);
                }
                // The alerts forget a computer that is no longer joined,
                // whenever they were told of it: also when something it
                // said was still on its way while it was removed.
                let mut told = self.inner.told.lock().unwrap_or_else(PoisonError::into_inner);
                let left: Vec<String> = told.iter().filter(|host| !joined.contains(*host)).cloned().collect();
                for host in left {
                    told.remove(&host);
                    reports.push(Report::Forget { host });
                }
            }
            for (host, member) in members.iter_mut() {
                let there = self.connected(member);
                if member.connected && !there {
                    // Every call under way fails. An order that is still in
                    // the queue never left this computer: dropping its
                    // sender says so. One that was handed out may have
                    // been carried out, and whoever waits for it is told.
                    let queued: BTreeSet<u64> = member.queue.iter().map(|order| order.id).collect();
                    for (id, waiting) in member.pending.drain() {
                        if !queued.contains(&id) {
                            let _ = waiting.send(Reply::Lost);
                        }
                    }
                    member.queue.clear();
                    reports.push(Report::Unreachable { host: host.clone() });
                }
                member.connected = there;
            }
        }
        for report in reports {
            self.report(report).await;
        }
    }

    async fn report(&self, report: Report) {
        if let Report::Picture { host, .. } | Report::Unreachable { host } = &report {
            self.inner.told.lock().unwrap_or_else(PoisonError::into_inner).insert(host.clone());
        }
        let inlet = self.inner.inlet.read().unwrap_or_else(PoisonError::into_inner).clone();
        if let Some(inlet) = inlet {
            inlet.report(report).await;
        }
    }

    /// Who sent a message: the joined computer whose key it carries.
    fn sender(&self, packet: &Packet) -> Result<String, ToolError> {
        let key = packet.key.as_ref().ok_or_else(unauthorized)?;
        let this = self.this();
        let now = this.clock().now();
        let connection = this
            .store()
            .authenticate(key.expose(), now)
            .map_err(|_| {
                ToolError::new(ErrorCode::Internal, "The main computer could not read its own files.")
            })?
            .filter(|connection| connection.kind == ConnectionKind::Member)
            .ok_or_else(unauthorized)?;
        let host = connection.name.clone();
        {
            let mut members = self.members();
            let member = members.entry(host.clone()).or_insert_with(Member::new);
            member.seen = Some(Instant::now());
            member.connected = true;
            member.key_form = Some(form_of(key.expose()));
        }
        self.touch(&connection, now);
        Ok(host)
    }

    /// Note that a joined computer's connection was used, at most once a minute.
    fn touch(&self, connection: &Connection, now: DateTime<Utc>) {
        {
            let mut touched = self.inner.touched.lock().unwrap_or_else(PoisonError::into_inner);
            let recent = touched
                .get(&connection.id)
                .is_some_and(|last| now.signed_duration_since(*last) < TimeDelta::seconds(TOUCH_EVERY_S));
            if recent {
                return;
            }
            touched.insert(connection.id.clone(), now);
        }
        let _ = self.this().store().touch_connection(&connection.id, now);
    }

    /// Answer one message. See the module documentation.
    async fn answer(&self, packet: Packet) -> Result<Down, ToolError> {
        let up: Up = serde_json::from_value(packet.body.clone())
            .map_err(|_| invalid("This is no message a joined computer sends."))?;
        // Asking to join needs no key: a person decides.
        match &up {
            Up::JoinAsk { host } => {
                let desk = self.desk()?;
                let ticket = desk.ask(host)?;
                return Ok(Down::JoinWaits {
                    number: ticket.number,
                    ticket: ticket.ticket,
                    expires_at: ticket.expires_at,
                });
            }
            Up::JoinCollect { ticket } => return Ok(Down::Join(self.desk()?.collect(ticket)?)),
            _ => {}
        }
        // Everything else is tied to the join key.
        let host = match self.sender(&packet) {
            Ok(host) => host,
            Err(refusal) => {
                // The one thing a removed computer may still say: the answer
                // to a call that was handed to it before it was removed.
                if let (Up::Answer { order, answer }, Some(key)) = (up, &packet.key)
                    && refusal.code == ErrorCode::Unauthorized
                    && self.late_answer(key.expose(), order, answer)
                {
                    return Ok(Down::Done);
                }
                return Err(refusal);
            }
        };
        match up {
            Up::JoinAsk { .. } | Up::JoinCollect { .. } => Err(invalid("Asked to join twice.")),
            Up::Hello => {
                // A line that begins: what it said it could do before is not
                // known to be true of whatever begins it now.
                if let Some(member) = self.members().get_mut(&host) {
                    member.can = Heard::Nothing;
                }
                Ok(Down::Welcome { main_host: self.this().host().to_string(), hosts: self.others(&host) })
            }
            Up::Wait { can } => self.wait(&host, can.iter().any(|word| word == FILES_WORD)).await,
            Up::Answer { order, answer } => {
                let waiting = self.members().get_mut(&host).and_then(|member| member.pending.remove(&order));
                if let Some(waiting) = waiting {
                    let _ = waiting.send(Reply::Answered(answer));
                }
                Ok(Down::Done)
            }
            Up::Run { host: target, caller, tool, input } => {
                let outcome = self.run_for(&host, target.as_deref(), &caller, &tool, input).await;
                Ok(Down::Outcome { outcome: outcome.into() })
            }
            Up::Sessions { host: only, audience } => {
                Ok(Down::Sessions { computers: self.sessions_for(&host, only.as_deref(), audience).await })
            }
            Up::Picture { sessions, ended, ended_shown } => {
                let too_many = sessions.len() + ended.len() > MAX_PICTURE_SESSIONS;
                if too_many || ended_shown.len() > MAX_PICTURE_SESSIONS {
                    return Err(invalid("The picture lists more sessions than one computer can have."));
                }
                let sessions = sessions
                    .into_iter()
                    .map(|session| Reported {
                        id: session.id,
                        facts: session.facts.into(),
                        was: session.was.map(Into::into),
                    })
                    .collect();
                let ended = ended.into_iter().map(|ended| (ended.id, ended.was.into())).collect();
                self.report(Report::Picture { host, sessions, ended, ended_shown }).await;
                Ok(Down::Done)
            }
            Up::Blind => {
                self.report(Report::Unreachable { host }).await;
                Ok(Down::Done)
            }
            Up::Mark { host: target, id, hidden } => {
                let outcome = self.mark_for(&target, &id, hidden).await;
                Ok(Down::Outcome { outcome: outcome.into() })
            }
            Up::Leave => {
                self.left(&host).await;
                Ok(Down::Done)
            }
            Up::Ended { transfer, bytes } => {
                Ok(Down::Verdict { put: self.ended(&host, &transfer, bytes).await })
            }
        }
    }

    fn desk(&self) -> Result<Arc<dyn JoinDesk>, ToolError> {
        self.inner.desk.read().unwrap_or_else(PoisonError::into_inner).clone().ok_or_else(|| {
            ToolError::new(ErrorCode::Unsupported, "This computer takes no requests to join right now.")
        })
    }

    /// The names of the joined computers other than `host`.
    fn others(&self, host: &str) -> Vec<String> {
        self.member_hosts().into_iter().filter(|other| other != host).collect()
    }

    /// Hold the question of `host` until there is something for it, or for
    /// [`Timing::hold`]. `word`: the question says [`FILES_WORD`].
    ///
    /// An order about files is handed out only in the answer to a question
    /// that says it: a computer that does not know the order cannot read the
    /// answer that holds it, and its line goes down with every order handed
    /// out beside it. One that is asked for beside such a question is taken
    /// out of the queue and its caller is told `unsupported` at once.
    async fn wait(&self, host: &str, word: bool) -> Result<Down, ToolError> {
        let wake = {
            let mut members = self.members();
            let member = members.get_mut(host).ok_or_else(unauthorized)?;
            member.waiting += 1;
            member.can = if word { Heard::Word } else { Heard::NoWord };
            member.wake.clone()
        };
        let _held = Held { hub: self, host };
        let until = Instant::now() + self.inner.timing.hold;
        loop {
            // Removed while it waited: it is told so.
            let has_orders = !self.members().get(host).ok_or_else(unauthorized)?.queue.is_empty();
            // Nothing is handed to a computer that is no longer joined, also
            // not in the moment before this hub heard of its removal: the
            // store is asked at the moment of handing out.
            let still_joined = !has_orders || self.is_joined(host) != Some(false);
            if !still_joined {
                self.removed(host);
                return Err(unauthorized());
            }
            let orders: Vec<OrderEnvelope> = {
                let mut members = self.members();
                let member = members.get_mut(host).ok_or_else(unauthorized)?;
                let mut handed = Vec::new();
                while handed.len() < MAX_ORDERS_AT_ONCE
                    && let Some(envelope) = member.queue.pop_front()
                {
                    if envelope.order.is_file() && !word {
                        // Not handed out, and nothing was sent.
                        if let Some(waiting) = member.pending.remove(&envelope.id) {
                            let _ = waiting.send(Reply::Answered(Outcome::Error(no_word().to_json())));
                        }
                        continue;
                    }
                    handed.push(envelope);
                }
                handed
            };
            let timed_out = Instant::now() >= until;
            if !orders.is_empty() || timed_out {
                return Ok(Down::Orders {
                    orders,
                    main_host: self.this().host().to_string(),
                    hosts: self.others(host),
                });
            }
            tokio::select! {
                () = wake.notified() => {}
                () = tokio::time::sleep_until(until) => {}
            }
        }
    }

    /// Put `order` into the queue of the joined computer `host`. A computer
    /// that is not there is `host_unavailable` at once. The order is taken
    /// back out when what this returns is dropped.
    fn ask<'a>(&'a self, host: &'a str, order: Order) -> Result<Asked<'a>, ToolError> {
        let (id, answer) = {
            let mut members = self.members();
            let Some(member) = members.get_mut(host) else {
                drop(members);
                // Joined a moment ago and not heard from yet, or nobody at all.
                let known = self.member_hosts().iter().any(|known| known == host);
                return Err(if known { unavailable(host) } else { unknown(host) });
            };
            if !self.connected(member) {
                return Err(unavailable(host));
            }
            if order.is_file() {
                match member.can {
                    // Nothing is known: it may be one that cannot read it.
                    Heard::Nothing => return Err(unavailable(host)),
                    Heard::NoWord => return Err(no_word()),
                    Heard::Word => {}
                }
            }
            if member.queue.len() >= MAX_QUEUED {
                return Err(ToolError::new(
                    ErrorCode::HostUnavailable,
                    format!("Too many calls are waiting for the computer \"{host}\"; try again in a moment."),
                ));
            }
            let id = self.inner.next_order.fetch_add(1, Ordering::Relaxed) + 1;
            let (sender, answer) = oneshot::channel();
            member.pending.insert(id, sender);
            member.queue.push_back(OrderEnvelope { id, order });
            member.wake.notify_one();
            (id, answer)
        };
        Ok(Asked { hub: self, host, id, answer })
    }

    /// Have the joined computer `host` do `order` and wait for the outcome,
    /// at most `limit`. A computer that is not there is `host_unavailable`
    /// at once, and so is one that goes out of reach while the order still
    /// waits in its queue. One that does not answer in time is `late`, and
    /// so is one that goes out of reach after the order was handed to it:
    /// in both cases what was asked may have been done.
    pub(crate) async fn order(
        &self,
        host: &str,
        order: Order,
        limit: Duration,
        late: ErrorCode,
    ) -> ToolResult {
        let mut asked = self.ask(host, order)?;
        match tokio::time::timeout(limit, &mut asked.answer).await {
            Ok(Ok(Reply::Answered(outcome))) => outcome.into_result(),
            // It had the order, and went out of reach before it answered.
            Ok(Ok(Reply::Lost)) => Err(ToolError::new(
                late,
                format!(
                    "The computer \"{host}\" went out of reach before it answered; what was asked of it may still happen."
                ),
            )),
            // It went out of reach, or was removed, before the order left
            // this computer.
            Ok(Err(_)) => Err(unavailable(host)),
            Err(_) => Err(ToolError::new(
                late,
                format!(
                    "The computer \"{host}\" did not answer within {} s; what was asked of it may still happen.",
                    limit.as_secs_f64()
                ),
            )),
        }
    }

    /// The sessions of the joined computer `host`, as it says them: rows
    /// with bare ids.
    pub(crate) async fn sessions_of(&self, host: &str, audience: WireAudience) -> ToolResult<WireSessions> {
        let limit = self.inner.timing.ask;
        let answer =
            self.order(host, Order::Sessions { audience }, limit, ErrorCode::HostUnavailable).await?;
        serde_json::from_value(answer).map_err(|_| {
            ToolError::new(
                ErrorCode::HostUnavailable,
                format!("The computer \"{host}\" answered with a list of sessions nobody can read."),
            )
        })
    }

    /// The hidden sessions of the joined computer `host`, and its sessions
    /// that ended hidden, as it says them right now. `None` when it cannot
    /// be asked right now, or what it says cannot be read: what it said
    /// earlier is never used, because a session may have been hidden since.
    ///
    /// The question says how long this computer keeps its ledger and its
    /// history (the longer of the two): what the joined computer's entries
    /// keep out of sight is in these files, and the entries have to be
    /// there for as long. (Settings that cannot be read say nothing; the
    /// joined computer remembers the longest time it was ever told.)
    pub async fn hidden_of(&self, host: &str) -> Option<HiddenNow> {
        let limit = self.inner.timing.ask;
        let this = self.this();
        let settings = this.store().settings().ok();
        let keeps_days =
            settings.map(|settings| settings.alerts.retention_days.max(settings.history.retention_days));
        let asked = Order::Hidden { keeps_days };
        let said = self.order(host, asked, limit, ErrorCode::HostUnavailable).await.ok()?;
        hidden_said(&said, this.clock().now())
    }

    /// Run a tool call on the joined computer `host`, as `caller`.
    pub(crate) async fn run_on(
        &self,
        host: &str,
        caller: WireCaller,
        tool: &str,
        input: Value,
    ) -> ToolResult {
        let order = Order::Run { caller, tool: tool.to_string(), input };
        self.order(host, order, self.inner.timing.call, ErrorCode::Timeout).await
    }

    /// A tool call of an inside caller of the joined computer `from`.
    async fn run_for(
        &self,
        from: &str,
        target: Option<&str>,
        caller: &WireCaller,
        tool: &str,
        input: Value,
    ) -> ToolResult {
        // Whatever the message claims: it came over the line of `from`, so
        // it is an inside caller of that computer and nobody else.
        let caller = match caller.kind {
            CallerKind::Cli => Caller::joined_cli(from),
            CallerKind::Stdio => Caller::joined_stdio(from),
            CallerKind::Connection => {
                return Err(ToolError::new(
                    ErrorCode::Unauthorized,
                    "A joined computer's line carries the calls of its own inside callers only.",
                ));
            }
        };
        match target {
            None => self.dispatch(&caller, tool, input).await,
            Some(target) if target == self.this().host() => self.dispatch(&caller, tool, input).await,
            Some(target) => self.run_on(target, WireCaller::leaving(from, &caller), tool, input).await,
        }
    }

    async fn dispatch(&self, caller: &Caller, tool: &str, input: Value) -> ToolResult {
        let dispatcher = self.inner.dispatcher.read().unwrap_or_else(PoisonError::into_inner).clone();
        let dispatcher = dispatcher.ok_or_else(|| {
            ToolError::new(ErrorCode::Internal, "The main computer is not ready to run tools yet.")
        })?;
        dispatcher.call(caller, tool, input).await
    }

    /// The sessions of every computer but `from` (or of `only`), for the
    /// joined computer `from`.
    async fn sessions_for(
        &self,
        from: &str,
        only: Option<&str>,
        audience: WireAudience,
    ) -> Vec<WireComputer> {
        let this = self.this().host().to_string();
        let wanted = |host: &str| host != from && only.is_none_or(|only| only == host);
        let mut computers = Vec::new();
        if wanted(&this) {
            let sessions = self.this().sessions(audience.into()).await;
            computers.push(WireComputer {
                host: this,
                sessions: sessions.map(WireSessions::from).map_err(|error| error.to_json()),
            });
        }
        let others: Vec<String> = self.member_hosts().into_iter().filter(|host| wanted(host)).collect();
        let asked = join_all(others.iter().map(|host| self.sessions_of(host, audience))).await;
        for (host, sessions) in others.into_iter().zip(asked) {
            computers.push(WireComputer { host, sessions: sessions.map_err(|error| error.to_json()) });
        }
        computers
    }

    /// Hide or show a session on the computer `target`, for an inside
    /// caller of the joined computer `from`.
    async fn mark_for(&self, target: &str, id: &str, hidden: bool) -> ToolResult {
        if target == self.this().host() {
            return marks::set_hidden(&self.this(), id, hidden).await;
        }
        self.mark_on(target, id, hidden).await
    }

    /// Hide or show the session `id` of the joined computer `host`: the
    /// mark is written there, into that computer's own store.
    pub async fn mark_on(&self, host: &str, id: &str, hidden: bool) -> ToolResult {
        let order = Order::Mark { id: id.to_string(), hidden };
        self.order(host, order, self.inner.timing.ask, ErrorCode::HostUnavailable).await
    }

    /// Type `text` into the session `session` of the joined computer `host`.
    pub(crate) async fn type_on(&self, host: &str, session: &str, text: &str) -> ToolResult {
        let order = Order::Type { session: session.to_string(), text: text.to_string() };
        self.order(host, order, self.inner.timing.call, ErrorCode::Timeout).await
    }

    /// The joined computer `host` said that it leaves: its connection is
    /// removed, and with it the trust.
    async fn left(&self, host: &str) {
        let this = self.this();
        let store = this.store();
        for connection in self.joined().unwrap_or_default() {
            if connection.name == host {
                let _ = store.revoke_connection(&connection.id);
            }
        }
        self.removed(host);
        self.round().await;
    }
}

impl crate::Entrance for Hub {
    fn receive(&self, packet: Packet) -> BoxFuture<'_, Value> {
        Box::pin(async move {
            match self.answer(packet).await {
                Ok(reply) => accepted(&reply),
                Err(error) => refused(&error),
            }
        })
    }

    fn open_stream<'a>(
        &'a self,
        key: Option<tenawa_store::Secret>,
        transfer: &'a str,
    ) -> BoxFuture<'a, Result<crate::Seat, ToolError>> {
        Box::pin(async move {
            // Who it is is settled first, the way it is for every message: the
            // key of a joined computer in the store as it is now. (A computer
            // that was removed and still owes an answer is not let in here.)
            let host = self.sender(&Packet { key, body: Value::Null })?;
            self.stream_for(&host, transfer)
        })
    }
}

/// What a computer says of its own sessions as the answer to
/// [`Order::Hidden`]: the ids of the hidden ones (`ids`), the ones that
/// ended hidden with the moment each ended and, once known, the moment
/// another session was made under its address (`ended`), and what its own
/// clock says while it answers (`now`). (What an entry says about its own
/// keeping, [`EndedHidden::held_at`], is of no use to another computer and
/// stays here.)
pub(crate) fn hidden_answer(hidden: &HiddenNow, now: DateTime<Utc>) -> Value {
    let ended: Vec<EndedHidden> =
        hidden.ended.iter().map(|ended| EndedHidden { held_at: None, ..ended.clone() }).collect();
    json!({"ids": hidden.marked, "ended": ended, "now": now})
}

/// [`hidden_answer`] of a joined computer as the main computer reads it
/// at `here` (its own clock). `None` when it cannot be read.
///
/// The moments a joined computer names are of its own clock, and what the
/// main computer judges by them (the lines of its history, the alerts of
/// its ledger) carries the main computer's time. So each moment is moved
/// by what the two clocks differ: the main computer's time now, less the
/// time the joined computer said while it answered. The time the answer
/// travelled makes a moment a little later, never earlier.
///
/// A joined computer that runs an older tenawa says only `ids`: nothing is
/// known here of its sessions that ended hidden, and what was recorded
/// about them is judged by its marks alone, as it was before.
pub(crate) fn hidden_said(said: &Value, here: DateTime<Utc>) -> Option<HiddenNow> {
    let marked = serde_json::from_value(said.get("ids")?.clone()).ok()?;
    let Some(ended) = said.get("ended") else {
        return Some(HiddenNow { marked, ended: Vec::new() });
    };
    let ended: Vec<EndedHidden> = serde_json::from_value(ended.clone()).ok()?;
    let there: DateTime<Utc> = serde_json::from_value(said.get("now")?.clone()).ok()?;
    let ahead = here.signed_duration_since(there);
    let here_at = |there: DateTime<Utc>| there.checked_add_signed(ahead).unwrap_or(DateTime::<Utc>::MAX_UTC);
    let by_this_clock = |ended: EndedHidden| EndedHidden {
        ended_at: here_at(ended.ended_at),
        taken_at: ended.taken_at.map(here_at),
        ..ended
    };
    Some(HiddenNow { marked, ended: ended.into_iter().map(by_this_clock).collect() })
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
    use super::*;
    use std::time::Duration;
    use tenawa_agents::AgentSet;
    use tenawa_alerts::{
        NoBridge, NoJournal, Senders, SessionFacts, Standing, TerminalSender, Watcher, WatcherOptions,
        WebhookRequest, WebhookSender,
    };
    use tenawa_core::CallerKind;
    use tenawa_core::names::Dirs;
    use tenawa_engine::fake::FakeEngine;
    use tenawa_session::SessionState;
    use tenawa_store::{AlertKind, DeliveryError, NewTarget, Store, TargetKind};
    use tenawa_tools::{ManualClock, ToolContext};

    /// A scratch folder that is gone when the test ends, however it ends.
    struct Scratch(std::path::PathBuf);

    impl Scratch {
        fn new(name: &str) -> Scratch {
            let root = std::env::temp_dir().join(format!("tenawa-link-hub-{name}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&root);
            Scratch(root)
        }
    }

    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    struct Taken;

    impl WebhookSender for Taken {
        fn post(&self, _request: WebhookRequest) -> BoxFuture<'_, Result<(), DeliveryError>> {
            Box::pin(async { Ok(()) })
        }
    }

    impl TerminalSender for Taken {
        fn type_into<'a>(
            &'a self,
            _host: &'a str,
            _session: &'a str,
            _text: &'a str,
        ) -> BoxFuture<'a, Result<(), DeliveryError>> {
            Box::pin(async { Ok(()) })
        }
    }

    fn moment(time: &str) -> DateTime<Utc> {
        DateTime::parse_from_rfc3339(time).unwrap().with_timezone(&Utc)
    }

    fn ended(session: &str, at: &str) -> EndedHidden {
        EndedHidden::new(session, moment(at))
    }

    #[test]
    fn what_a_joined_computer_says_ended_hidden_is_read_by_the_main_computers_clock() {
        // Another session was made under the address of the second one.
        let taken =
            |at: &str| EndedHidden { taken_at: Some(moment(at)), ..ended("mb/t7", "2026-03-01T10:04:00Z") };
        let hidden = HiddenNow {
            marked: BTreeSet::from(["t1".to_string()]),
            ended: vec![ended("t5", "2026-03-01T10:00:00Z"), taken("2026-03-01T10:04:59Z")],
        };
        // (Its own engine still held something of the first at 10:01: that stays there.)
        let held = EndedHidden { held_at: Some(moment("2026-03-01T10:01:00Z")), ..hidden.ended[0].clone() };
        let as_kept = HiddenNow { ended: vec![held, hidden.ended[1].clone()], ..hidden.clone() };
        // The joined computer's clock says 10:05 while it answers.
        let said = hidden_answer(&as_kept, moment("2026-03-01T10:05:00Z"));
        assert_eq!(
            said,
            json!({
                "ids": ["t1"],
                "ended": [
                    {"session": "t5", "ended_at": "2026-03-01T10:00:00Z"},
                    {"session": "mb/t7", "ended_at": "2026-03-01T10:04:00Z",
                        "taken_at": "2026-03-01T10:04:59Z"}
                ],
                "now": "2026-03-01T10:05:00Z"
            })
        );
        // The two clocks agree: the ends are the ones it said.
        assert_eq!(hidden_said(&said, moment("2026-03-01T10:05:00Z")), Some(hidden.clone()));
        // The main computer's clock is ten minutes ahead: what it recorded
        // five minutes before the end carries 10:05, and the end 10:10.
        let read = hidden_said(&said, moment("2026-03-01T10:15:00Z")).unwrap();
        assert_eq!(read.marked, hidden.marked);
        let moved = EndedHidden { ended_at: moment("2026-03-01T10:14:00Z"), ..taken("2026-03-01T10:14:59Z") };
        assert_eq!(read.ended, [ended("t5", "2026-03-01T10:10:00Z"), moved]);
        // And a minute behind.
        let read = hidden_said(&said, moment("2026-03-01T10:04:00Z")).unwrap();
        let moved = EndedHidden { ended_at: moment("2026-03-01T10:03:00Z"), ..taken("2026-03-01T10:03:59Z") };
        assert_eq!(read.ended, [ended("t5", "2026-03-01T09:59:00Z"), moved]);
    }

    #[test]
    fn a_moment_that_cannot_be_moved_by_what_the_clocks_differ_is_the_far_end_of_time() {
        // The joined computer's clock stands at 1970 and this one's at the
        // far end of time: no moment it names can be moved that far.
        let said = json!({
            "ids": [],
            "ended": [{"session": "t5", "ended_at": "2026-03-01T10:00:00Z", "taken_at": "2026-03-01T10:05:00Z"}],
            "now": "1970-01-01T00:00:00Z"
        });
        let read = hidden_said(&said, DateTime::<Utc>::MAX_UTC).unwrap();
        let entry = &read.ended[0];
        assert_eq!(
            (entry.ended_at, entry.taken_at),
            (DateTime::<Utc>::MAX_UTC, Some(DateTime::<Utc>::MAX_UTC))
        );
        // Closed: whatever was recorded about the address stays out.
        assert!(entry.covers(moment("2999-01-01T00:00:00Z")));
    }

    #[test]
    fn a_joined_computer_with_an_older_tenawa_says_its_hidden_ids_alone() {
        let read = hidden_said(&json!({"ids": ["t1", "mb/t2"]}), moment("2026-03-01T10:00:00Z")).unwrap();
        assert_eq!(read.marked, BTreeSet::from(["t1".to_string(), "mb/t2".to_string()]));
        assert_eq!(read.ended, [], "nothing is known of what ended hidden there: as before");
    }

    #[test]
    fn an_answer_about_hidden_sessions_that_cannot_be_read_is_no_answer() {
        let now = "2026-03-01T10:00:00Z";
        for said in [
            json!({}),
            json!({"ids": "t1"}),
            json!({"ended": [], "now": now}),
            json!({"ids": [], "ended": "t5", "now": now}),
            json!({"ids": [], "ended": [{"session": 5, "ended_at": now}], "now": now}),
            json!({"ids": [], "ended": [{"session": "t5", "ended_at": "then"}], "now": now}),
            // Ends without the clock they were read from cannot be placed.
            json!({"ids": [], "ended": [{"session": "t5", "ended_at": now}]}),
            json!({"ids": [], "ended": [], "now": "soon"}),
        ] {
            assert_eq!(hidden_said(&said, moment(now)), None, "{said}");
        }
    }

    #[tokio::test(start_paused = true)]
    async fn the_calls_waiting_for_one_joined_computer_are_bounded() {
        let scratch = Scratch::new("queue");
        let root = &scratch.0;
        let store = Store::open(&Dirs { config: root.join("config"), data: root.join("data") }).unwrap();
        let start = DateTime::parse_from_rfc3339("2026-03-01T10:00:00Z").unwrap().with_timezone(&Utc);
        let clock = Arc::new(ManualClock::new(start));
        let context = ToolContext::new(
            Arc::new(FakeEngine::new()),
            store.clone(),
            AgentSet::builtin(),
            "studio",
            clock,
        );
        let new = tenawa_store::NewConnection::Member { host: "mb".to_string() };
        let (_, key) = store.create_connection(new, start).unwrap();
        let hub = Hub::new(context.this_computer().clone(), Timing::default());
        // It said hello a moment ago and never asks what is wanted of it.
        let hello = Packet { key: Some(key), body: json!({"kind": "hello"}) };
        assert_eq!(crate::Entrance::receive(&hub, hello).await["ok"], true);
        let mut waiting = tokio::task::JoinSet::new();
        for _ in 0..MAX_QUEUED {
            let hub = hub.clone();
            waiting.spawn(async move { hub.mark_on("mb", "t1", true).await });
        }
        tokio::task::yield_now().await;
        tokio::time::sleep(Duration::from_millis(10)).await;
        let over = hub.mark_on("mb", "t1", true).await.unwrap_err();
        assert_eq!(over.code, ErrorCode::HostUnavailable);
        assert!(over.message.contains("Too many"), "{}", over.message);
        waiting.shutdown().await;
        // Whoever stops waiting takes its call back out: there is room again.
        let hello = store.connections().unwrap();
        assert_eq!(hello.len(), 1);
        assert_eq!(hub.members().get("mb").unwrap().queue.len(), 0);
    }

    #[tokio::test(start_paused = true)]
    async fn one_answer_hands_out_a_bounded_number_of_orders() {
        let scratch = Scratch::new("handout");
        let root = &scratch.0;
        let store = Store::open(&Dirs { config: root.join("config"), data: root.join("data") }).unwrap();
        let start = DateTime::parse_from_rfc3339("2026-03-01T10:00:00Z").unwrap().with_timezone(&Utc);
        let clock = Arc::new(ManualClock::new(start));
        let context = ToolContext::new(
            Arc::new(FakeEngine::new()),
            store.clone(),
            AgentSet::builtin(),
            "studio",
            clock,
        );
        let new = tenawa_store::NewConnection::Member { host: "mb".to_string() };
        let (_, key) = store.create_connection(new, start).unwrap();
        let hub = Hub::new(context.this_computer().clone(), Timing::default());
        let say = |kind: &str| Packet { key: Some(key.clone()), body: json!({"kind": kind}) };
        assert_eq!(crate::Entrance::receive(&hub, say("hello")).await["ok"], true);
        let mut waiting = tokio::task::JoinSet::new();
        for _ in 0..MAX_ORDERS_AT_ONCE + 8 {
            let hub = hub.clone();
            waiting.spawn(async move { hub.mark_on("mb", "t1", true).await });
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
        let handed = |answer: Value| answer["reply"]["orders"].as_array().map(Vec::len);
        let first = crate::Entrance::receive(&hub, say("wait")).await;
        assert_eq!(handed(first), Some(MAX_ORDERS_AT_ONCE), "no more than the bound in one answer");
        let second = crate::Entrance::receive(&hub, say("wait")).await;
        assert_eq!(handed(second), Some(8), "the rest with the next one");
        waiting.shutdown().await;
    }

    #[tokio::test(start_paused = true)]
    async fn a_caller_that_stops_waiting_while_its_computer_is_being_removed_leaves_nothing_owed() {
        let scratch = Scratch::new("race");
        let root = &scratch.0;
        let store = Store::open(&Dirs { config: root.join("config"), data: root.join("data") }).unwrap();
        let start = DateTime::parse_from_rfc3339("2026-03-01T10:00:00Z").unwrap().with_timezone(&Utc);
        let clock = Arc::new(ManualClock::new(start));
        let context = ToolContext::new(
            Arc::new(FakeEngine::new()),
            store.clone(),
            AgentSet::builtin(),
            "studio",
            clock,
        );
        let new = tenawa_store::NewConnection::Member { host: "mb".to_string() };
        let (_, key) = store.create_connection(new, start).unwrap();
        let hub = Hub::new(context.this_computer().clone(), Timing::default());
        let say = |kind: &str| Packet { key: Some(key.clone()), body: json!({"kind": kind}) };
        assert_eq!(crate::Entrance::receive(&hub, say("hello")).await["ok"], true);
        // One call is handed to it.
        let order = || Order::Mark { id: "t1".to_string(), hidden: true };
        let mut asked = hub.ask("mb", order()).unwrap();
        let handed = crate::Entrance::receive(&hub, say("wait")).await;
        assert_eq!(handed["reply"]["orders"].as_array().map(Vec::len), Some(1));

        // The removal, its two halves by hand, and in between the caller
        // stops waiting: it finds the computer gone and nothing owed yet.
        let member = hub.take_out("mb").unwrap();
        asked.let_go();
        hub.keep_owed(member);
        assert!(!hub.awaits_answers_of(key.expose()), "nothing is owed to a caller that left");
        assert!(hub.leaving().is_empty());
        drop(asked);

        // The same two halves with the caller still waiting: owed, until it leaves.
        let new = tenawa_store::NewConnection::Member { host: "air".to_string() };
        let (_, key) = store.create_connection(new, start).unwrap();
        let say = |kind: &str| Packet { key: Some(key.clone()), body: json!({"kind": kind}) };
        assert_eq!(crate::Entrance::receive(&hub, say("hello")).await["ok"], true);
        let asked = hub.ask("air", order()).unwrap();
        crate::Entrance::receive(&hub, say("wait")).await;
        let member = hub.take_out("air").unwrap();
        hub.keep_owed(member);
        assert!(hub.awaits_answers_of(key.expose()));
        drop(asked);
        assert!(!hub.awaits_answers_of(key.expose()), "and gone with the caller");
    }

    #[tokio::test(start_paused = true)]
    async fn a_removal_is_written_down_and_one_that_cannot_be_is_written_at_the_next_look() {
        let scratch = Scratch::new("noted");
        let root = &scratch.0;
        let store = Store::open(&Dirs { config: root.join("config"), data: root.join("data") }).unwrap();
        let start = DateTime::parse_from_rfc3339("2026-03-01T10:00:00Z").unwrap().with_timezone(&Utc);
        let clock = Arc::new(ManualClock::new(start));
        let context = ToolContext::new(
            Arc::new(FakeEngine::new()),
            store.clone(),
            AgentSet::builtin(),
            "studio",
            clock.clone(),
        );
        let hub = Hub::new(context.this_computer().clone(), Timing::default());
        let join = |host: &str| {
            let new = tenawa_store::NewConnection::Member { host: host.to_string() };
            store.create_connection(new, start).unwrap().0.id
        };
        let noted = || -> Vec<(String, DateTime<Utc>)> {
            let removed = store.removed_computers().unwrap();
            removed.into_iter().map(|removed| (removed.host, removed.at)).collect()
        };

        // Removed: written down at once, with the moment.
        let mb = join("mb");
        assert!(store.revoke_connection(&mb).unwrap());
        hub.removed("mb");
        assert_eq!(noted(), [("mb".to_string(), start)]);

        // Something that is no file stands where the notes are kept.
        let air = join("air");
        let file = store.data_dir().join("removed-computers.json");
        let whole = std::fs::read(&file).unwrap();
        std::fs::remove_file(&file).unwrap();
        std::fs::create_dir(&file).unwrap();
        assert!(store.revoke_connection(&air).unwrap());
        hub.removed("air");
        assert!(store.removed_computers().is_err());
        // It can be written again: the next look does it, with the moment
        // of the removal.
        std::fs::remove_dir(&file).unwrap();
        std::fs::write(&file, whole).unwrap();
        clock.advance(Duration::from_secs(90));
        hub.round().await;
        assert_eq!(noted(), [("mb".to_string(), start), ("air".to_string(), start)]);
        // Written once: a later look adds nothing.
        hub.round().await;
        assert_eq!(noted().len(), 2);
    }

    #[tokio::test(start_paused = true)]
    async fn what_a_removed_computer_said_on_its_way_out_is_forgotten_with_it() {
        let scratch = Scratch::new("late");
        let root = &scratch.0;
        let store = Store::open(&Dirs { config: root.join("config"), data: root.join("data") }).unwrap();
        let start = DateTime::parse_from_rfc3339("2026-03-01T10:00:00Z").unwrap().with_timezone(&Utc);
        let clock = Arc::new(ManualClock::new(start));
        let context = ToolContext::new(
            Arc::new(FakeEngine::new()),
            store.clone(),
            AgentSet::builtin(),
            "studio",
            clock.clone(),
        );
        let new = NewTarget {
            kind: TargetKind::Webhook,
            value: "https://hooks.example.com/in".to_string(),
            kinds: [AlertKind::NeedsYou].into_iter().collect(),
            key: None,
            added_by: "cli".to_string(),
        };
        store.add_alert_target(new, start).unwrap();
        let hub = Hub::new(context.this_computer().clone(), Timing::default());
        let senders =
            Senders { webhook: Arc::new(Taken), terminal: Arc::new(Taken), channel: Arc::new(NoBridge) };
        let mut watcher = Watcher::new(context, senders, Arc::new(NoJournal));
        hub.set_inlet(watcher.inlet());
        let (stop, stopped) = oneshot::channel::<()>();
        let running = tokio::spawn(watcher.run(WatcherOptions::default(), async move {
            let _ = stopped.await;
        }));
        tokio::time::sleep(Duration::from_millis(50)).await;

        // A picture of a computer that is no longer joined by the time it
        // reaches the alerts (it was removed while the message was under way).
        let waits = SessionFacts {
            name: Some("web".to_string()),
            title: String::new(),
            state: SessionState::Blocked,
            wait_kind: None,
            msg: String::new(),
            turn: 1,
            standing: Standing::Watched,
            muted: false,
            told_by_screen: false,
        };
        let sessions = vec![Reported { id: "t1".to_string(), facts: waits, was: None }];
        let ended_shown = Vec::new();
        hub.report(Report::Picture { host: "gone".to_string(), sessions, ended: Vec::new(), ended_shown })
            .await;
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert_eq!(store.alerts_after(0, 10).unwrap().len(), 1, "it was said, so it was alerted");

        // The next look at who is joined forgets it: no reminder of a wait
        // of a computer that is not there, however long it lasts.
        hub.round().await;
        for _ in 0..40 {
            clock.advance(Duration::from_secs(60));
            tokio::time::sleep(Duration::from_secs(60)).await;
        }
        let ledger = store.alerts_after(0, 10).unwrap();
        assert_eq!(ledger.len(), 1, "{ledger:?}");
        stop.send(()).unwrap();
        running.await.unwrap();
    }

    /// A hub with one joined computer `mb` that has not said anything yet.
    fn hub_with_mb(name: &str) -> (Scratch, Hub, tenawa_store::Secret) {
        let scratch = Scratch::new(name);
        let root = &scratch.0;
        let store = Store::open(&Dirs { config: root.join("config"), data: root.join("data") }).unwrap();
        let start = DateTime::parse_from_rfc3339("2026-03-01T10:00:00Z").unwrap().with_timezone(&Utc);
        let clock = Arc::new(ManualClock::new(start));
        let context = ToolContext::new(
            Arc::new(FakeEngine::new()),
            store.clone(),
            AgentSet::builtin(),
            "studio",
            clock,
        );
        let new = tenawa_store::NewConnection::Member { host: "mb".to_string() };
        let (_, key) = store.create_connection(new, start).unwrap();
        (scratch, Hub::new(context.this_computer().clone(), Timing::default()), key)
    }

    fn member_says(key: &tenawa_store::Secret, body: Value) -> Packet {
        Packet { key: Some(key.clone()), body }
    }

    /// The standing question of a computer that says these words.
    fn wait_with(key: &tenawa_store::Secret, words: &[&str]) -> Packet {
        member_says(key, json!({"kind": "wait", "can": words}))
    }

    fn a_caller() -> WireCaller {
        WireCaller {
            kind: CallerKind::Connection,
            name: "app".to_string(),
            level: Some(tenawa_core::Level::Full),
        }
    }

    /// An asked look at a file, as a task.
    fn looking(hub: &Hub) -> tokio::task::JoinHandle<ToolResult<crate::wire::Looked>> {
        let hub = hub.clone();
        tokio::spawn(async move { hub.file_look("mb", a_caller(), "t1", "out/a.png").await })
    }

    #[tokio::test(start_paused = true)]
    async fn a_computer_that_has_not_asked_since_it_said_hello_is_host_unavailable_for_a_file_and_nothing_is_queued()
     {
        let (_scratch, hub, key) = hub_with_mb("not-heard");
        assert_eq!(hub.can_carry_files("mb"), FileCarry::OutOfReach, "not there yet");
        assert_eq!(
            crate::Entrance::receive(&hub, member_says(&key, json!({"kind": "hello"}))).await["ok"],
            true
        );
        assert_eq!(hub.can_carry_files("mb"), FileCarry::NotHeard);
        let started = tokio::time::Instant::now();
        let error = hub.file_look("mb", a_caller(), "t1", "out/a.png").await.unwrap_err();
        assert_eq!(error.code, ErrorCode::HostUnavailable, "nothing is known of what it can do: {error:?}");
        assert_eq!(started.elapsed(), Duration::ZERO, "at once, not when a wait for it ran out");
        assert_eq!(hub.members().get("mb").unwrap().queue.len(), 0, "and nothing was queued for it");
        assert_eq!(
            hub.open_download("mb", 3, Duration::from_secs(300)).unwrap_err().code,
            ErrorCode::HostUnavailable
        );
        assert_eq!(hub.open_transfers(), 0);
    }

    #[tokio::test(start_paused = true)]
    async fn a_computer_that_asked_without_the_word_is_answered_unsupported_at_once_and_nothing_is_queued() {
        let (_scratch, hub, key) = hub_with_mb("no-word");
        assert_eq!(
            crate::Entrance::receive(&hub, member_says(&key, json!({"kind": "hello"}))).await["ok"],
            true
        );
        crate::Entrance::receive(&hub, wait_with(&key, &[])).await;
        assert_eq!(hub.can_carry_files("mb"), FileCarry::NoWord);
        let started = tokio::time::Instant::now();
        let error = hub.file_look("mb", a_caller(), "t1", "out/a.png").await.unwrap_err();
        assert_eq!(error.code, ErrorCode::Unsupported, "{error:?}");
        assert_eq!(started.elapsed(), Duration::ZERO, "at once, not when a wait for it ran out");
        assert_eq!(hub.members().get("mb").unwrap().queue.len(), 0);
    }

    #[tokio::test(start_paused = true)]
    async fn a_file_order_is_handed_out_only_in_the_answer_to_a_question_that_says_the_word() {
        let (_scratch, hub, key) = hub_with_mb("hand-out");
        assert_eq!(
            crate::Entrance::receive(&hub, member_says(&key, json!({"kind": "hello"}))).await["ok"],
            true
        );
        // It said the word a moment ago: an order about a file is queued for it.
        crate::Entrance::receive(&hub, wait_with(&key, &[FILES_WORD])).await;
        assert_eq!(hub.can_carry_files("mb"), FileCarry::Yes);
        let asked = looking(&hub);
        tokio::time::sleep(Duration::from_millis(10)).await;
        assert_eq!(hub.members().get("mb").unwrap().queue.len(), 1, "it was queued");

        // The question that is answered now does not say it (an earlier
        // version of the program that has the same key, or a restart): the
        // order is not handed out in this answer. It leaves the queue and its
        // caller is told `unsupported` at once: nothing was sent.
        let answer = crate::Entrance::receive(&hub, wait_with(&key, &[])).await;
        assert_eq!(answer["reply"]["orders"].as_array().map(Vec::len), Some(0), "{answer}");
        // (Told nothing was sent: which word it is, is the other test's.)
        assert!(asked.await.unwrap().is_err());
        assert_eq!(hub.members().get("mb").unwrap().queue.len(), 0);

        // Control: the same order is handed out in the answer to a question that says it.
        crate::Entrance::receive(&hub, wait_with(&key, &[FILES_WORD])).await;
        let asked = looking(&hub);
        tokio::time::sleep(Duration::from_millis(10)).await;
        let answer = crate::Entrance::receive(&hub, wait_with(&key, &[FILES_WORD])).await;
        let handed = answer["reply"]["orders"].as_array().unwrap();
        assert_eq!(handed.len(), 1, "{answer}");
        assert_eq!(handed[0]["order"]["kind"], "file_look");
        asked.abort();
    }

    #[tokio::test(start_paused = true)]
    async fn a_question_that_says_only_another_word_says_no_word_for_files() {
        let (_scratch, hub, key) = hub_with_mb("other-word");
        assert_eq!(
            crate::Entrance::receive(&hub, member_says(&key, json!({"kind": "hello"}))).await["ok"],
            true
        );
        // A later shape of the orders would be another word: it is not this one.
        crate::Entrance::receive(&hub, wait_with(&key, &["files2", "other"])).await;
        assert_eq!(hub.can_carry_files("mb"), FileCarry::NoWord);
    }

    /// Whoever opened an upload, saying yes.
    struct Yes;

    impl EndAsker for Yes {
        fn ended(&self, _bytes: u64) -> BoxFuture<'_, bool> {
            Box::pin(async { true })
        }
    }

    /// A computer that said hello and the word, whose standing question has since been answered and
    /// is not asked again: an order for it waits in its queue, and it goes out of reach after the grace.
    async fn mb_that_goes_out_of_reach(hub: &Hub, key: &tenawa_store::Secret) {
        assert_eq!(
            crate::Entrance::receive(hub, member_says(key, json!({"kind": "hello"}))).await["ok"],
            true
        );
        crate::Entrance::receive(hub, wait_with(key, &[FILES_WORD])).await;
        assert_eq!(hub.can_carry_files("mb"), FileCarry::Yes);
    }

    #[tokio::test(start_paused = true)]
    async fn a_file_send_that_waits_in_the_queue_when_its_computer_goes_out_of_reach_was_not_sent() {
        let (_scratch, hub, key) = hub_with_mb("send-not-sent");
        mb_that_goes_out_of_reach(&hub, &key).await;
        let download = hub.open_download("mb", 3, Duration::from_secs(300)).unwrap();
        let looked = crate::wire::Looked { name: "a.png".into(), size: 3, mark: json!(null) };
        let sending = tokio::spawn(async move { download.send("t1", &looked, 0).await });
        tokio::time::sleep(Duration::from_millis(10)).await;
        assert_eq!(hub.members().get("mb").unwrap().queue.len(), 1, "it waits for a question");
        // Nobody asks any more; the computer is out of reach before one takes the order.
        tokio::time::sleep(Duration::from_secs(4)).await;
        hub.round().await;
        let error = sending.await.unwrap().unwrap_err();
        assert_eq!(error.code, ErrorCode::HostUnavailable, "nothing was sent: {error:?}");
    }

    #[tokio::test(start_paused = true)]
    async fn a_file_take_that_waits_in_the_queue_when_its_computer_goes_out_of_reach_was_not_sent() {
        let (_scratch, hub, key) = hub_with_mb("take-not-sent");
        mb_that_goes_out_of_reach(&hub, &key).await;
        let upload = hub.open_upload("mb", Duration::from_secs(300), Arc::new(Yes)).unwrap();
        let landed = crate::wire::Landed { folder: "/w".into(), mark: json!(null) };
        let taking = tokio::spawn(async move { upload.take("t1", &landed, "a.bin", None, 0).await });
        tokio::time::sleep(Duration::from_millis(10)).await;
        assert_eq!(hub.members().get("mb").unwrap().queue.len(), 1, "it waits for a question");
        tokio::time::sleep(Duration::from_secs(4)).await;
        hub.round().await;
        let error = taking.await.unwrap().unwrap_err();
        assert_eq!(error.code, ErrorCode::HostUnavailable, "nothing was sent: {error:?}");
    }

    #[tokio::test(start_paused = true)]
    async fn the_order_is_handed_out_by_the_word_of_the_question_that_is_answered_and_not_by_the_last_one_heard()
     {
        let (_scratch, hub, key) = hub_with_mb("two-questions");
        assert_eq!(
            crate::Entrance::receive(&hub, member_says(&key, json!({"kind": "hello"}))).await["ok"],
            true
        );
        // Question A does not say the word and is held; question B, which does, comes after it.
        let first = tokio::spawn({
            let (hub, key) = (hub.clone(), key.clone());
            async move { crate::Entrance::receive(&hub, wait_with(&key, &[])).await }
        });
        tokio::time::sleep(Duration::from_millis(10)).await;
        let second = tokio::spawn({
            let (hub, key) = (hub.clone(), key.clone());
            async move { crate::Entrance::receive(&hub, wait_with(&key, &[FILES_WORD])).await }
        });
        tokio::time::sleep(Duration::from_millis(10)).await;
        assert_eq!(hub.can_carry_files("mb"), FileCarry::Yes, "the last one heard said it");
        // A file order is asked: the queue wakes A (the first), which cannot read it.
        let asked = looking(&hub);
        let answer = first.await.unwrap();
        assert_eq!(answer["reply"]["orders"].as_array().map(Vec::len), Some(0), "{answer}");
        let refused = asked.await.unwrap().unwrap_err();
        assert_eq!(refused.code, ErrorCode::Unsupported, "taken out of the queue at once: {refused:?}");
        second.abort();
    }

    #[tokio::test(start_paused = true)]
    async fn what_a_computer_said_it_can_do_is_forgotten_when_its_line_begins_anew() {
        let (_scratch, hub, key) = hub_with_mb("hello-forgets");
        crate::Entrance::receive(&hub, member_says(&key, json!({"kind": "hello"}))).await;
        crate::Entrance::receive(&hub, wait_with(&key, &[FILES_WORD])).await;
        assert_eq!(hub.can_carry_files("mb"), FileCarry::Yes);
        // A line that begins is said with hello: whatever it is now may not be
        // what said the word before (the program was replaced meanwhile).
        crate::Entrance::receive(&hub, member_says(&key, json!({"kind": "hello"}))).await;
        assert_eq!(hub.can_carry_files("mb"), FileCarry::NotHeard);
        let error = hub.file_look("mb", a_caller(), "t1", "a").await.unwrap_err();
        assert_eq!(error.code, ErrorCode::HostUnavailable);
    }
}
