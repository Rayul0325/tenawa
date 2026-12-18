//! The watcher: the part of the service that follows the engine all the
//! time and does what the [`Decider`] decides.
//!
//! - [`Watcher::look`] reads the settings and the targets as the files hold
//!   them now, lists this computer's sessions (which also keeps the "since"
//!   times current) and feeds every session through the decider's one
//!   entrance. With a list the engine really gave it also forgets what
//!   belonged to ended sessions: `terminal` targets and marks (only marks
//!   that were there before the engine was asked: a session that starts
//!   and is hidden meanwhile keeps its mark). The hidden mark of an ended
//!   session does not vanish: the store keeps that the session ended
//!   hidden.
//! - [`Watcher::act`] writes born alerts to the ledger and starts the
//!   deliveries that are due. A delivery runs on its own, so a slow receiver
//!   never holds up another alert. A delivery the decider calls back
//!   ([`Action::Recall`]: its session may not be seen any more) is dropped
//!   where it stands, and what comes of it is written down for nobody.
//! - [`Watcher::run`] is the one future the service runs: look and act on
//!   every engine change, when something is due, and every now and then.
//!
//! # Several computers
//!
//! The alerts are the main computer's: its watcher is the only one that
//! decides, numbers, writes the ledger and sends.
//!
//! - On the main computer the layer that joins computers hands in what the
//!   joined ones say ([`Inlet`], [`Report`]); the watcher feeds it through
//!   the same entrance of the decider. A computer that is out of reach is
//!   said so, and nothing of it has ended.
//! - On a joined computer the watcher decides nothing
//!   ([`Watcher::for_member`]): every look goes to an [`Outlet`], which
//!   passes it to the main computer. It still keeps the "since" times and
//!   forgets the marks of ended sessions, which are this computer's own.
//!
//! The clock is the one of the [`ToolContext`]; tests move it by hand and
//! call [`Watcher::look`] and [`Watcher::settle`] themselves.

use crate::decide::{Action, Decider, SendId, SessionChange, SessionFacts, SessionNow, terminal_session};
use crate::send::{NoBridge, Occasion, Senders};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::future::Future;
use std::sync::Arc;
use std::time::Duration;
use tenawa_core::{ErrorCode, ToolError};
use tenawa_engine::{Change, ChangeStream, SubscribeOptions};
use tenawa_session::{Audience, local_address};
use tenawa_store::chrono::{DateTime, TimeDelta, Utc};
use tenawa_store::{Alert, AlertTarget, DeliveryError, Mark, Settings, TargetKind};
use tenawa_tools::ToolContext;
use tenawa_tools::redact::Redactor;
use tokio::sync::mpsc;
use tokio::task::{AbortHandle, Id, JoinError, JoinSet};
use tokio::time::Instant;

/// The shortest pause between two timed rounds.
const SHORTEST_PAUSE: Duration = Duration::from_millis(500);
/// How often old alerts are deleted from the ledger.
const PRUNE_EVERY_S: i64 = 3600;

/// Where the watcher writes a line about something worth knowing: a batch
/// it gave up on, a file it could not use. A line never holds a key, an
/// address or text of a session. The entry point decides where lines go.
pub trait Journal: Send + Sync {
    fn note(&self, line: &str);

    /// Something is wrong that keeps alerts from being decided, written
    /// down or sent: `line` says what. Told once when it begins;
    /// [`Journal::over`] is told the same line when it is over. Unless a
    /// journal makes more of it, it is a line like any other.
    fn trouble(&self, line: &str) {
        self.note(line);
    }

    /// What [`Journal::trouble`] was told with `line` is over.
    fn over(&self, _line: &str) {}
}

/// A journal nobody reads.
#[derive(Debug, Clone, Copy, Default)]
pub struct NoJournal;

impl Journal for NoJournal {
    fn note(&self, _line: &str) {}
}

/// How [`Watcher::run`] behaves.
#[derive(Debug, Clone)]
pub struct WatcherOptions {
    /// Look again at the latest after this long, even when the engine
    /// reported no change (marks and targets change without one).
    pub refresh_every: Duration,
    /// The engine subscription.
    pub subscription: SubscribeOptions,
}

impl Default for WatcherOptions {
    fn default() -> Self {
        WatcherOptions { refresh_every: Duration::from_secs(30), subscription: SubscribeOptions::default() }
    }
}

/// The trouble of a targets file that holds an entry of a kind this version
/// does not know (a later version wrote it). The same words in every round.
const UNKNOWN_KIND: &str = "an alert target is of a kind this version of tenawa does not know: it gets no alert until a version that knows it runs, and it stays in the file";

/// How many reports of other computers may wait for the watcher. Whoever
/// hands one in waits for room, so a flood cannot grow memory.
const INBOX: usize = 64;

/// One session in the picture a joined computer gives of itself.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Reported {
    /// The session's address on its computer.
    pub id: String,
    pub facts: SessionFacts,
    /// What it was before, when it was busy and fell silent while the main
    /// computer could not be told.
    pub was: Option<SessionFacts>,
}

/// What the layer that joins computers tells the main computer's watcher.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Report {
    /// The complete list of the running sessions of the joined computer
    /// `host` as it is now, the sessions that were busy and ended since it
    /// last got through (with what each was), and the addresses of the
    /// sessions of which it says that they ended without the hidden mark
    /// since then. Of a session that is listed no more and is not among
    /// those, nothing is said: also not what already waited to be said.
    Picture {
        host: String,
        sessions: Vec<Reported>,
        ended: Vec<(String, SessionFacts)>,
        ended_shown: Vec<String>,
    },
    /// `host` cannot be reached, or cannot tell what its sessions do.
    /// Nothing of it has ended.
    Unreachable { host: String },
    /// `host` is no longer joined (it left, or was removed).
    Forget { host: String },
}

/// The way in for [`Report`]s. Cheap to clone.
#[derive(Debug, Clone)]
pub struct Inlet {
    reports: mpsc::Sender<Report>,
}

impl Inlet {
    /// Hand a report to the watcher. `false` when no watcher takes reports
    /// any more (the service is shutting down).
    pub async fn report(&self, report: Report) -> bool {
        self.reports.send(report).await.is_ok()
    }
}

/// Where the watcher of a joined computer hands every look.
pub trait Outlet: Send + Sync {
    /// The complete list of this computer's running sessions right now. A
    /// hidden session is in it without any of its text and as unwatched
    /// ([`SessionFacts::for_another_computer`]).
    ///
    /// `ended_hidden` are the sessions that are not in the list any more
    /// and carried the hidden mark to their end: nothing is ever said of
    /// the end of one of them. `ended_muted` are those that carried the
    /// muted mark to their end: their end is no `exited`.
    fn picture(
        &self,
        sessions: Vec<(String, SessionFacts)>,
        ended_hidden: BTreeSet<String>,
        ended_muted: BTreeSet<String>,
    );

    /// This computer's sessions cannot be listed right now (its engine is
    /// down): nobody can tell what they do.
    fn unknown(&self);
}

struct Landed {
    send: SendId,
    target_id: String,
    outcome: Result<(), DeliveryError>,
}

/// See the module documentation.
pub struct Watcher {
    context: ToolContext,
    senders: Senders,
    journal: Arc<dyn Journal>,
    decider: Decider,
    settings: Settings,
    /// Whether this computer's sessions were seen at least once.
    started: bool,
    flights: JoinSet<Landed>,
    flying: HashMap<Id, (SendId, String)>,
    /// What drops a delivery that is under way, by the number the decider
    /// gave it.
    handles: BTreeMap<SendId, AbortHandle>,
    redactor: Option<(Vec<String>, Option<Arc<Redactor>>)>,
    pruned_at: Option<DateTime<Utc>>,
    /// What [`Watcher::say`] said in the last round and in this one.
    said_before: BTreeSet<String>,
    said_now: BTreeSet<String>,
    /// What the journal was told as a trouble and not yet as over.
    troubles: BTreeSet<String>,
    /// On a joined computer: where every look goes instead of the decider.
    outlet: Option<Arc<dyn Outlet>>,
    /// The reports of other computers that wait to be taken in.
    inbox: Option<mpsc::Receiver<Report>>,
    /// The joined computers heard from since this watcher started.
    heard: BTreeSet<String>,
    /// `terminal` targets of joined computers whose session was missing
    /// from that computer's last picture. One that is missing a second
    /// time has ended; once could be a picture that was already under way
    /// when the session started.
    missed: BTreeSet<String>,
    /// The sessions each joined computer listed last; `None` while nobody
    /// can tell.
    listed: BTreeMap<String, Option<BTreeSet<String>>>,
}

impl std::fmt::Debug for Watcher {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.debug_struct("Watcher").field("host", &self.context.host()).finish_non_exhaustive()
    }
}

impl Watcher {
    /// A watcher for the computer of `context` (the main computer). Pass the
    /// context the service's dispatcher uses: the "since" times live in it.
    pub fn new(context: ToolContext, senders: Senders, journal: Arc<dyn Journal>) -> Watcher {
        let settings = Settings::default();
        let decider = Decider::new(context.host(), settings.alerts.clone());
        Watcher {
            context,
            senders,
            journal,
            decider,
            settings,
            started: false,
            flights: JoinSet::new(),
            flying: HashMap::new(),
            handles: BTreeMap::new(),
            redactor: None,
            pruned_at: None,
            said_before: BTreeSet::new(),
            said_now: BTreeSet::new(),
            troubles: BTreeSet::new(),
            outlet: None,
            inbox: None,
            heard: BTreeSet::new(),
            missed: BTreeSet::new(),
            listed: BTreeMap::new(),
        }
    }

    /// A watcher for a computer that is joined to a main one: it decides
    /// nothing, writes no ledger and sends nothing. Every look goes to
    /// `outlet`.
    pub fn for_member(context: ToolContext, journal: Arc<dyn Journal>, outlet: Arc<dyn Outlet>) -> Watcher {
        // It never sends: these senders are never asked.
        let senders = Senders {
            webhook: Arc::new(NoSender),
            terminal: Arc::new(NoSender),
            channel: Arc::new(NoBridge),
        };
        let mut watcher = Watcher::new(context, senders, journal);
        watcher.outlet = Some(outlet);
        watcher
    }

    /// The way in for what joined computers say. Call it before
    /// [`Watcher::run`]; a second call replaces the first way in.
    pub fn inlet(&mut self) -> Inlet {
        let (reports, inbox) = mpsc::channel(INBOX);
        self.inbox = Some(inbox);
        Inlet { reports }
    }

    /// Take in what a joined computer says (or what is said about it):
    /// feed the decider through its one entrance. [`Watcher::act`] does
    /// what follows.
    pub fn take_in(&mut self, report: Report) {
        let now = self.context.now();
        match report {
            Report::Picture { host, sessions, ended, ended_shown } => {
                if host == self.context.host() {
                    return; // this computer's sessions are looked at, never reported
                }
                let at_start = self.heard.insert(host.clone());
                for (id, was) in ended {
                    self.decider.was(&host, &id, was);
                    let change = SessionChange { host: host.clone(), id, now: SessionNow::Ended, at_start };
                    self.decider.session_changed(change, now);
                }
                for session in &sessions {
                    if let Some(was) = &session.was {
                        self.decider.was(&host, &session.id, was.clone());
                    }
                }
                let ids: BTreeSet<String> = sessions.iter().map(|session| session.id.clone()).collect();
                let facts = sessions.into_iter().map(|session| (session.id, session.facts));
                // What ended was said above, by the computer itself; a
                // session that is merely not listed is no end.
                let ended_shown: BTreeSet<String> = ended_shown.into_iter().collect();
                self.decider.picture_said(&host, facts, &ended_shown, at_start, now);
                self.listed.insert(host.clone(), Some(ids));
                self.forget_ended_targets_of(&host);
            }
            Report::Unreachable { host } => {
                self.decider.unreachable(&host);
                self.listed.insert(host, None);
            }
            Report::Forget { host } => {
                self.decider.forget(&host);
                self.heard.remove(&host);
                // Whatever was typed into its sessions has nowhere to go.
                self.listed.insert(host.clone(), Some(BTreeSet::new()));
                self.missed.extend(self.targets_of(&host).into_iter().map(|target| target.target_id));
                self.forget_ended_targets_of(&host);
                self.listed.remove(&host);
            }
        }
    }

    /// The `terminal` targets that are sessions of the joined computer `host`.
    fn targets_of(&self, host: &str) -> Vec<AlertTarget> {
        let this = self.context.host();
        let targets = self.context.store().alert_targets().unwrap_or_default();
        targets
            .into_iter()
            .filter(|target| {
                target.kind == TargetKind::Terminal && terminal_session(this, &target.value).0 == host
            })
            .collect()
    }

    /// Remove the `terminal` targets of the joined computer `host` whose
    /// session its last two pictures did not list. Only ever with a
    /// picture that computer really gave.
    fn forget_ended_targets_of(&mut self, host: &str) {
        let Some(Some(listed)) = self.listed.get(host).cloned() else { return };
        let this = self.context.host().to_string();
        let store = self.context.store().clone();
        let mut removed = false;
        for target in self.targets_of(host) {
            if listed.contains(terminal_session(&this, &target.value).1) {
                self.missed.remove(&target.target_id);
            } else if self.missed.insert(target.target_id.clone()) {
                // Missing for the first time: look again with the next picture.
            } else {
                self.missed.remove(&target.target_id);
                match store.remove_alert_target(&target.target_id) {
                    Ok(_) => {
                        removed = true;
                        self.say(format!("terminal target {} removed: its session ended", target.target_id));
                    }
                    Err(error) => self.say(format!("ended terminal targets could not be removed: {error}")),
                }
            }
        }
        if removed && let Ok(targets) = store.alert_targets() {
            self.decider.set_targets(targets);
        }
    }

    /// The deciding side, for whoever feeds it the changes of other
    /// computers (through [`Decider::session_changed`], the same entrance).
    pub fn decider(&mut self) -> &mut Decider {
        &mut self.decider
    }

    /// One line for the journal about something that is wrong. As long as
    /// it stays wrong it is said once, not in every round; once it was fine
    /// for a round it is said again when it comes back.
    fn say(&mut self, line: String) {
        if !self.said_before.contains(&line) && !self.said_now.contains(&line) {
            self.journal.note(&line);
        }
        self.said_now.insert(line);
    }

    /// Like [`Watcher::say`], for what keeps alerts from being decided,
    /// written down or sent: the journal is told that it is a trouble, and
    /// told again when it is over (it was not said for a whole round).
    fn trouble(&mut self, line: String) {
        if !self.said_before.contains(&line) && !self.said_now.contains(&line) {
            self.journal.trouble(&line);
            self.troubles.insert(line.clone());
        }
        self.said_now.insert(line);
    }

    /// A new round begins: what was not said in the last one may be said
    /// again, and a trouble that was not said in it is over.
    fn next_round(&mut self) {
        self.said_before = std::mem::take(&mut self.said_now);
        let (journal, said) = (&self.journal, &self.said_before);
        self.troubles.retain(|line| {
            let lasts = said.contains(line);
            if !lasts {
                journal.over(line);
            }
            lasts
        });
    }

    /// The settings and the targets as the files hold them now. A file that
    /// cannot be read keeps what was read last.
    fn read_files(&mut self) {
        let store = self.context.store().clone();
        match store.settings() {
            Ok(settings) => self.settings = settings,
            Err(error) => {
                self.say(format!("the settings cannot be read, the last ones stay in force: {error}"))
            }
        }
        self.decider.set_settings(self.settings.alerts.clone());
        match store.alert_targets_and_unread() {
            Ok((targets, unread)) => {
                self.decider.set_targets(targets);
                // The other targets work on. This one is silent, which
                // nobody would see: said for as long as it is in the file.
                if unread > 0 {
                    self.trouble(UNKNOWN_KIND.to_string());
                }
            }
            Err(error) => self.trouble(format!("the alert targets cannot be read: {error}")),
        }
    }

    /// Read the files, look at this computer's sessions and feed the decider.
    /// When the sessions cannot be listed (the engine is down) nothing is fed:
    /// what is known stays as it is, and nothing has ended.
    pub async fn look(&mut self) {
        self.next_round();
        let store = self.context.store().clone();
        self.read_files();
        // Looked at in every round, not only when something is sent: what
        // keeps every webhook from leaving is known before the first one.
        if self.outlet.is_none() {
            let _ = self.redactor();
        }

        let host = self.context.host().to_string();
        let now = self.context.now();
        // What was hidden through this service since the last look: known
        // as hidden in this look whatever became of the session or its mark.
        let this = self.context.this_computer().clone();
        let hidden_since = this.take_hidden_since();
        // The marks as they are before the engine is asked: only these may
        // be forgotten below. A session that starts and is hidden or muted
        // after the engine answered is in no list of this round.
        let marked_before = [Mark::Hidden, Mark::Muted].map(|mark| (mark, store.marked(mark)));
        // The same for the targets: only these may be removed below. A
        // session that starts and becomes a target meanwhile is in no list.
        let targets_before = store.alert_targets();
        let hidden_before = marked_before.iter().find(|(mark, _)| *mark == Mark::Hidden);
        let hidden_before = hidden_before.and_then(|(_, hidden)| hidden.as_ref().ok()).cloned();
        // Rows for an inside caller: the watch rule is only right on those.
        let listed = match hidden_before {
            Some(hidden) => this.sessions(Audience::Inside).await.map(|sessions| (sessions, hidden)),
            None => Err(ToolError::new(ErrorCode::Internal, "The marks of this computer cannot be read.")),
        };
        let (sessions, hidden_before) = match listed {
            Ok(listed) => listed,
            Err(error) => {
                // Nobody can tell what the sessions do, or which of them
                // are hidden: nothing has ended, and nothing is said.
                this.hidden_since_again(hidden_since);
                match &self.outlet {
                    Some(outlet) => outlet.unknown(),
                    None => self.decider.unreachable(&host),
                }
                if error.code == ErrorCode::Internal {
                    // Not the engine: this computer's own marks.
                    self.trouble(
                        "the marks of this computer cannot be read: no session is looked at, and nothing is alerted, until they can"
                            .to_string(),
                    );
                } else {
                    self.say(format!("the sessions of this computer cannot be listed: {}", error.code));
                }
                return;
            }
        };
        let live: Vec<String> =
            sessions.rows.iter().flat_map(|row| [row.id.clone(), row.qualified_id()]).collect();
        // Hidden and not in the engine's list: it ended hidden. Nothing is
        // ever said of the end of such a session, on any computer.
        let ended_hidden: BTreeSet<String> = hidden_before
            .iter()
            .chain(&hidden_since)
            .filter(|session| !live.contains(session))
            .map(|session| local_address(&host, session).to_string())
            .collect();
        // Muted and not in the engine's list: it ended muted, also when it
        // was muted only after the last look (no list ever showed it so).
        let muted_before = marked_before.iter().find(|(mark, _)| *mark == Mark::Muted);
        let ended_muted: BTreeSet<String> = muted_before
            .and_then(|(_, muted)| muted.as_ref().ok())
            .into_iter()
            .flatten()
            .filter(|session| !live.contains(session))
            .map(|session| local_address(&host, session).to_string())
            .collect();
        if let Some(outlet) = &self.outlet {
            // Joined to a main computer: it decides. Nothing is fed here.
            let facts = sessions
                .rows
                .iter()
                .map(|row| (row.id.clone(), SessionFacts::for_another_computer(row)))
                .collect();
            outlet.picture(facts, ended_hidden, ended_muted);
            self.forget_ended_marks(&store, marked_before, &live);
            return;
        }
        for session in &ended_hidden {
            self.decider.forget_session(&host, session);
        }
        for session in &ended_muted {
            self.decider.muted(&host, session);
        }
        let at_start = !self.started;
        self.started = true;
        let facts: Vec<(String, SessionFacts)> =
            sessions.rows.iter().map(|row| (row.id.clone(), SessionFacts::from_row(row))).collect();
        self.decider.picture(&host, facts, at_start, now);

        // What belonged to sessions that ended goes with them. Only ever
        // with a list the engine really gave, only for this computer's own
        // sessions (a target that is a session of a joined computer ends
        // when that computer says so: [`Watcher::take_in`]), and only for
        // targets that were there before the engine was asked.
        let elsewhere = self.decider_targets_elsewhere(&host);
        let own_and_elsewhere: Vec<String> = live.iter().cloned().chain(elsewhere).collect();
        let removed = targets_before.and_then(|targets| {
            let ended = targets.into_iter().filter(|target| {
                target.kind == TargetKind::Terminal && !own_and_elsewhere.contains(&target.value)
            });
            let mut removed = Vec::new();
            for target in ended {
                if store.remove_alert_target(&target.target_id)? {
                    removed.push(target);
                }
            }
            Ok(removed)
        });
        match removed {
            Ok(removed) if !removed.is_empty() => {
                for target in &removed {
                    self.say(format!("terminal target {} removed: its session ended", target.target_id));
                }
                if let Ok(targets) = store.alert_targets() {
                    self.decider.set_targets(targets);
                }
            }
            Ok(_) => {}
            Err(error) => self.say(format!("ended terminal targets could not be removed: {error}")),
        }
        self.forget_ended_marks(&store, marked_before, &live);
        let prune_due = self
            .pruned_at
            .is_none_or(|at| now.signed_duration_since(at) >= TimeDelta::seconds(PRUNE_EVERY_S));
        if prune_due {
            self.pruned_at = Some(now);
            if let Err(error) = store.prune_alerts(now, self.settings.alerts.retention_days) {
                self.say(format!("old alerts could not be deleted from the ledger: {error}"));
            }
        }
    }

    /// The values of the `terminal` targets that are sessions of another
    /// computer than `host` (this one).
    fn decider_targets_elsewhere(&self, host: &str) -> Vec<String> {
        let targets = self.context.store().alert_targets().unwrap_or_default();
        targets
            .into_iter()
            .filter(|target| {
                target.kind == TargetKind::Terminal && terminal_session(host, &target.value).0 != host
            })
            .map(|target| target.value)
            .collect()
    }

    /// Forget the marks of sessions that ended: of those marked before the
    /// engine was asked, the ones that are not in its list.
    ///
    /// The store's one operation for it is used
    /// ([`tenawa_store::Store::forget_ended_mark`]): a hidden mark becomes
    /// an entry of the sessions that ended hidden, so that what was
    /// recorded about the session stays out of outside view. The moment
    /// written down is read now, after the engine answered: nothing
    /// recorded about the session while it lived is later than it.
    fn forget_ended_marks(
        &mut self,
        store: &tenawa_store::Store,
        marked_before: [(Mark, tenawa_store::Result<BTreeSet<String>>); 2],
        live: &[String],
    ) {
        let now = self.context.now();
        for (mark, before) in marked_before {
            let forgotten = before.and_then(|marked| {
                let ended = marked.iter().filter(|session| !live.contains(session));
                ended
                    .map(|session| store.forget_ended_mark(mark, session, now))
                    .collect::<Result<Vec<bool>, _>>()
            });
            if let Err(error) = forgotten {
                self.say(format!("marks of ended sessions could not be forgotten: {error}"));
            }
        }
    }

    /// The redaction for the extra patterns of the settings, prepared once
    /// per change of the setting. `None` when a pattern is not valid: then
    /// no webhook body leaves, and that is a trouble for as long as it is so.
    fn redactor(&mut self) -> Option<Arc<Redactor>> {
        let extra = &self.settings.redaction.extra_patterns;
        let prepared = self.redactor.as_ref().filter(|(patterns, _)| patterns == extra);
        let redactor = match prepared {
            Some((_, redactor)) => redactor.clone(),
            None => {
                let redactor = Redactor::new(extra).ok().map(Arc::new);
                self.redactor = Some((extra.clone(), redactor.clone()));
                redactor
            }
        };
        if redactor.is_none() {
            self.trouble(
                "a redaction pattern of the settings is not valid: no webhook is sent until it is fixed"
                    .to_string(),
            );
        }
        redactor
    }

    /// Write born alerts to the ledger and start the deliveries that are due.
    ///
    /// Before it works, the decider is told which sessions of this computer
    /// were hidden through this service since the last look (without taking
    /// them: only [`Watcher::look`] does): what waits to be said about them
    /// is not said, though no look has seen the mark yet. A delivery that has
    /// landed and a report of a joined computer end here without a look,
    /// and the engine may be down. It asks the engine nothing.
    ///
    /// A round writes alerts to the ledger (the disk) and starts deliveries
    /// that [`Decider::work`] gave in the same vector, so a session can be
    /// hidden after the decider was told. Therefore right before every
    /// delivery starts the clock is read, the sessions hidden since the last
    /// look are looked at again, the decider is told about them, and the
    /// alerts about them are taken out of that delivery; when none is left it
    /// is not started. (Telling the decider is what ends the delivery as the
    /// decider knows it: left alone it would stay in flight for ever, and
    /// would never be made again were the session shown again.) Still open:
    /// the moment between that look and the start (no await; the only things
    /// done are reading the targets file and, on a problem, writing one line
    /// to the journal), the moment between the mark being stored and
    /// `note_hidden`, and what was already handed over. Two small leftovers,
    /// read in the code and not tried: when the decider's `withdraw` empties
    /// a collected message that was just handed out and it is not started,
    /// the entry of that message in the decider's table of deliveries under
    /// way is never removed (one per such event, nothing reads it again); and
    /// a collected message that holds only alerts of a session the decider no
    /// longer knows (`Decider::hidden` leaves an unknown session alone) stays
    /// "under way" until the next look that reaches the engine forgets the
    /// session. Neither holds back an alert of a session that can be seen.
    pub async fn act(&mut self) {
        let store = self.context.store().clone();
        let host = self.context.host().to_string();
        let hidden_since = self.context.this_computer().hidden_since_peek();
        let told_at = self.context.now();
        for session in &hidden_since {
            self.decider.hidden(&host, local_address(&host, session), told_at);
        }
        loop {
            let now = self.context.now();
            let mut wrote = false;
            for action in self.decider.work(now) {
                match action {
                    Action::Record { token, alert } => match store.append_alert(alert) {
                        Ok(alert) => {
                            self.decider.recorded(token, alert);
                            wrote = true;
                        }
                        Err(error) => {
                            self.trouble(format!("an alert could not be written to the ledger: {error}"));
                        }
                    },
                    Action::Recall { send } => self.recall(send),
                    Action::Send { send, target, alerts } => {
                        // The time this delivery starts is the time it is
                        // looked at: the alerts above were written meanwhile.
                        let starts = self.context.now();
                        let alerts = self.without_hidden(&host, alerts, starts);
                        if !alerts.is_empty() {
                            self.start(send, &target, &alerts, starts);
                        }
                    }
                    Action::Refused { target_id, error } => {
                        let _ = store.record_delivery(&target_id, Err(error), now);
                    }
                    Action::Note(line) => self.journal.note(&line),
                }
            }
            // An alert is only sent once the ledger gave it its number.
            if !wrote {
                return;
            }
        }
    }

    /// `alerts` without those about a session of this computer that was
    /// hidden through this service since the last look; the decider is told
    /// about every such session (it is the same as when the look finds the
    /// mark). Nothing is taken from the set.
    fn without_hidden(&mut self, host: &str, alerts: Vec<Alert>, now: DateTime<Utc>) -> Vec<Alert> {
        let hidden = self.context.this_computer().hidden_since_peek();
        for session in &hidden {
            self.decider.hidden(host, local_address(host, session), now);
        }
        let hidden: BTreeSet<&str> = hidden.iter().map(|session| local_address(host, session)).collect();
        alerts.into_iter().filter(|alert| alert.host != host || !hidden.contains(alert.id.as_str())).collect()
    }

    /// Start one delivery on its own task.
    fn start(&mut self, send: SendId, target: &AlertTarget, alerts: &[Alert], now: DateTime<Utc>) {
        let redactor = self.redactor();
        let occasion = Occasion {
            store: self.context.store(),
            host: self.context.host(),
            settings: &self.settings,
            redactor: redactor.as_deref(),
            now,
        };
        let outgoing = occasion.outgoing(target, Some(alerts));
        let senders = self.senders.clone();
        let target_id = target.target_id.clone();
        let landing = target_id.clone();
        let task = self.flights.spawn(async move {
            let outcome = match outgoing {
                Ok(outgoing) => senders.deliver(outgoing).await,
                Err(error) => Err(error),
            };
            Landed { send, target_id: landing, outcome }
        });
        self.flying.insert(task.id(), (send, target_id));
        self.handles.insert(send, task);
    }

    /// Drop the delivery `send`: its task is cancelled where it stands, so
    /// that what is still waiting in a line inside tenawa (the line of a
    /// bridge, the queue of a joined computer) is not handed over. What
    /// already left is not called back: a text a bridge took, and an order
    /// that a joined computer already took from the main computer's queue,
    /// which that computer still carries out. A task that already finished
    /// is not touched: its outcome lands as a fact.
    fn recall(&mut self, send: SendId) {
        if let Some(handle) = self.handles.remove(&send) {
            handle.abort();
        }
    }

    /// A delivery came back: write down how it went and tell the decider.
    fn land(&mut self, result: Result<(Id, Landed), JoinError>) {
        let landed = match result {
            Ok((id, landed)) => {
                self.flying.remove(&id);
                self.handles.remove(&landed.send);
                landed
            }
            Err(error) => {
                let Some((send, target_id)) = self.flying.remove(&error.id()) else { return };
                self.handles.remove(&send);
                // Called back: it was dropped on purpose, so it is no
                // failure of the target and nothing is written down about
                // it (the target's record would say something about a
                // session that is not to be seen).
                if error.is_cancelled() {
                    return;
                }
                // The sender broke: that delivery failed.
                Landed { send, target_id, outcome: Err(DeliveryError::Failed) }
            }
        };
        let now = self.context.now();
        if let Err(error) = self.context.store().record_delivery(&landed.target_id, landed.outcome, now) {
            self.say(format!("the outcome of a delivery could not be written down: {error}"));
        }
        self.decider.delivered(landed.send, landed.outcome, now);
    }

    /// [`Watcher::act`], then wait for every delivery that was started and
    /// act on how it went, until nothing is under way. (The running watcher
    /// does not wait like this; tests and one-off runs do.)
    pub async fn settle(&mut self) {
        loop {
            self.act().await;
            match self.flights.join_next_with_id().await {
                Some(result) => self.land(result),
                None => return,
            }
        }
    }

    /// When something is due next, if ever.
    pub fn next_due(&self) -> Option<DateTime<Utc>> {
        self.decider.next_due(self.context.now())
    }

    /// How long until the decider has something due (a batch, a reminder),
    /// if it has; never shorter than [`SHORTEST_PAUSE`].
    fn pause(&self) -> Option<Duration> {
        let now = self.context.now();
        let due = self.decider.next_due(now).map(|at| (at - now).to_std().unwrap_or(Duration::ZERO));
        due.map(|due| due.max(SHORTEST_PAUSE))
    }

    /// Follow the engine until `shutdown` completes.
    ///
    /// On start what waits already is alerted with `after_restart` (9.4-4);
    /// after a lost and regained engine connection what became blocked or
    /// failed in between is alerted at once (9.4-5). Settings and targets
    /// are read again in every round, so changes need no restart.
    ///
    /// # When it looks
    ///
    /// - when the engine reports a change that can matter;
    /// - at once when a session was hidden or shown again through this
    ///   service ([`tenawa_tools::ThisComputer::note_hidden`]);
    /// - when the decider has something due;
    /// - and in any case [`WatcherOptions::refresh_every`] after the last
    ///   look, because marks and targets change without an engine event.
    ///   That moment is fixed when a look ends. Nothing else the loop does
    ///   (reports of joined computers, changes that do not matter,
    ///   deliveries that land) pushes it back.
    pub async fn run(mut self, options: WatcherOptions, shutdown: impl Future<Output = ()>) {
        tokio::pin!(shutdown);
        let this = self.context.this_computer().clone();
        let mut changes = Some(self.context.engine().subscribe(options.subscription.clone()));
        // When the next look is due at the latest.
        let mut look_due = Instant::now() + options.refresh_every;
        // When to subscribe again, once the subscription is over.
        let mut subscribe_due: Option<Instant> = None;
        loop {
            // Before anything else: a look that is due happens, however
            // much there is to take in.
            let now = Instant::now();
            if now >= look_due || subscribe_due.is_some_and(|due| now >= due) {
                if changes.is_none() {
                    changes = Some(self.context.engine().subscribe(options.subscription.clone()));
                    subscribe_due = None;
                }
                self.look().await;
                look_due = Instant::now() + options.refresh_every;
                self.act().await;
            }
            let wake = [Some(look_due), subscribe_due, self.pause().map(|pause| Instant::now() + pause)];
            let wake = wake.into_iter().flatten().min().unwrap_or(look_due);
            tokio::select! {
                biased;
                () = &mut shutdown => break,
                change = next_change(&mut changes) => {
                    let mut worth_a_look = change.as_ref().is_none_or(matters);
                    if change.is_none() {
                        // The subscription is over: subscribe again later.
                        changes = None;
                        let retry = options.subscription.retry_every.max(SHORTEST_PAUSE);
                        subscribe_due = Some(Instant::now() + retry);
                    }
                    // Take with it what is already waiting: one look covers all.
                    if let Some(stream) = changes.as_mut() {
                        while let Ok(Some(more)) = tokio::time::timeout(Duration::ZERO, stream.next()).await {
                            worth_a_look |= matters(&more);
                        }
                    }
                    if worth_a_look {
                        self.look().await;
                        look_due = Instant::now() + options.refresh_every;
                        self.act().await;
                    }
                }
                Some(result) = self.flights.join_next_with_id(), if !self.flights.is_empty() => {
                    self.land(result);
                    self.act().await;
                }
                report = next_report(&mut self.inbox) => {
                    // What a joined computer says is judged by the targets
                    // and settings in force now, like this computer's own.
                    self.read_files();
                    match report {
                        Some(report) => self.take_in(report),
                        // Nobody hands reports in any more.
                        None => self.inbox = None,
                    }
                    // Take with it what is already waiting.
                    while let Some(more) = self.inbox.as_mut().and_then(|inbox| inbox.try_recv().ok()) {
                        self.take_in(more);
                    }
                    self.act().await;
                }
                // A session was hidden or shown again: looked at now, not
                // at the next regular look.
                () = this.marks_changed() => look_due = Instant::now(),
                // Something is due: the decider's, or the regular look.
                () = tokio::time::sleep_until(wake) => look_due = look_due.min(Instant::now()),
            }
        }
        // What is still under way is dropped: after the next start whatever
        // still waits is alerted again.
        self.flights.shutdown().await;
    }
}

/// The next report of another computer; never, when nobody hands any in.
async fn next_report(inbox: &mut Option<mpsc::Receiver<Report>>) -> Option<Report> {
    match inbox {
        Some(inbox) => inbox.recv().await,
        None => std::future::pending().await,
    }
}

/// The senders of a watcher that never sends.
struct NoSender;

impl crate::send::WebhookSender for NoSender {
    fn post(
        &self,
        _request: crate::send::WebhookRequest,
    ) -> tenawa_tools::BoxFuture<'_, Result<(), DeliveryError>> {
        Box::pin(async { Err(DeliveryError::Failed) })
    }
}

impl crate::send::TerminalSender for NoSender {
    fn type_into<'a>(
        &'a self,
        _host: &'a str,
        _session: &'a str,
        _text: &'a str,
    ) -> tenawa_tools::BoxFuture<'a, Result<(), DeliveryError>> {
        Box::pin(async { Err(DeliveryError::Failed) })
    }
}

/// The next change of the subscription; never, when there is none.
async fn next_change(changes: &mut Option<ChangeStream>) -> Option<Change> {
    match changes {
        Some(stream) => stream.next().await,
        None => std::future::pending().await,
    }
}

/// Whether a change can matter to an alert. A new size or a changed shared
/// document cannot; everything else is worth a look, a lost connection
/// included (the look then finds that nobody can tell what the sessions do).
fn matters(change: &Change) -> bool {
    !matches!(change, Change::Event(event) if matches!(event.kind.as_str(), "size" | "doc"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use tenawa_core::names::Dirs;
    use tenawa_engine::Engine;
    use tenawa_engine::fake::FakeEngine;
    use tenawa_store::{AlertKind, NewTarget};
    use tenawa_tools::ManualClock;

    /// A scratch folder that is gone with the test.
    struct Scratch(std::path::PathBuf);

    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn broken() -> Landed {
        panic!("the sender broke")
    }

    fn last_of(
        store: &tenawa_store::Store,
        target_id: &str,
    ) -> (Option<DateTime<Utc>>, Option<DeliveryError>) {
        let targets = store.alert_targets().unwrap();
        let target = targets.into_iter().find(|target| target.target_id == target_id).unwrap();
        (target.last_ok_at, target.last_error)
    }

    /// `land` is given the task of a delivery that was called back (it is
    /// cancelled where it stands) and the task of one whose sender broke.
    /// The first is no failure of its target and leaves nothing in its
    /// record; the second is a failed delivery, as ever.
    #[tokio::test]
    async fn a_delivery_that_was_called_back_is_no_failure_and_a_sender_that_breaks_still_is() {
        let root = std::env::temp_dir().join(format!("tenawa-watch-unit-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let scratch = Scratch(root);
        let dirs = Dirs { config: scratch.0.join("config"), data: scratch.0.join("data") };
        let store = tenawa_store::Store::open(&dirs).unwrap();
        let clock = Arc::new(ManualClock::new(DateTime::<Utc>::MIN_UTC));
        let engine: Arc<dyn Engine> = Arc::new(FakeEngine::new());
        let context =
            ToolContext::new(engine, store.clone(), tenawa_agents::AgentSet::builtin(), "studio", clock);
        let new = NewTarget {
            kind: TargetKind::Webhook,
            value: "https://hooks.example.com/w".to_string(),
            kinds: [AlertKind::NeedsYou].into_iter().collect(),
            key: None,
            added_by: "cli".to_string(),
        };
        let target_id = store.add_alert_target(new, DateTime::<Utc>::MIN_UTC).unwrap().0.target_id;
        let senders = Senders {
            webhook: Arc::new(NoSender),
            terminal: Arc::new(NoSender),
            channel: Arc::new(NoBridge),
        };
        let mut watcher = Watcher::new(context, senders, Arc::new(NoJournal));

        // Called back: the task is cancelled before it ever answers.
        let called_back = SendId(1);
        let landing = target_id.clone();
        let task = watcher.flights.spawn(async move {
            std::future::pending::<()>().await;
            Landed { send: called_back, target_id: landing, outcome: Ok(()) }
        });
        watcher.flying.insert(task.id(), (called_back, target_id.clone()));
        watcher.handles.insert(called_back, task.clone());
        task.abort();
        let result = watcher.flights.join_next_with_id().await.unwrap();
        assert!(result.as_ref().is_err_and(JoinError::is_cancelled), "the task was not cancelled");
        watcher.land(result);
        assert_eq!(last_of(&store, &target_id), (None, None), "a delivery called back leaves no record");
        assert!(watcher.flying.is_empty() && watcher.handles.is_empty(), "and nothing of it is kept");

        // Broken: the sender panicked, which is a failed delivery.
        let broke = SendId(2);
        let task = watcher.flights.spawn(async { broken() });
        watcher.flying.insert(task.id(), (broke, target_id.clone()));
        watcher.handles.insert(broke, task);
        let result = watcher.flights.join_next_with_id().await.unwrap();
        assert!(result.as_ref().is_err_and(JoinError::is_panic), "the task did not panic");
        watcher.land(result);
        assert_eq!(last_of(&store, &target_id), (None, Some(DeliveryError::Failed)));
        assert!(watcher.flying.is_empty() && watcher.handles.is_empty());
    }
}
