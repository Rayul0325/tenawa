//! Deciding: which alert is born when, and what is sent to whom at which
//! moment. Nothing here does anything: no file, no network, no engine, no
//! clock. Time comes in as an argument and what has to be done comes out as
//! [`Action`]s; how each one went is told back.
//!
//! # The one entrance
//!
//! Every state change enters through [`Decider::session_changed`]: "the
//! session `id` of the computer `host` is now in this state" (or has ended).
//! It does not matter who says so. The watcher of this computer says it for
//! its own engine; the layer that joins several computers says it for the
//! others, in the order things happened there. [`Decider::picture`] is a
//! convenience on top of it for a complete list of one computer's sessions.
//!
//! A computer that cannot be reached is not fed at all
//! ([`Decider::unreachable`]): what is missing from a list nobody could get
//! has not ended. While a computer is unreachable its waits are not reminded
//! and its batched alerts are held back, because nobody can tell whether they
//! are still true; failed deliveries of its immediate alerts are still
//! retried.
//!
//! When it is heard from again it says what is true then. A session that
//! was busy and ended (or fell silent) while nobody could be told is said
//! with [`Decider::was`] right before its change, so that the exit in
//! between is still alerted; a wait that was over before the computer came
//! back is never born. A computer that left for good is forgotten
//! ([`Decider::forget`]): its sessions have not ended, they are no longer
//! this decider's.
//!
//! # Hidden sessions
//!
//! Nothing is ever said of a session that is hidden, or that was hidden
//! when it ended: no alert is born of it, and what already waited to be
//! said about it from the time it could be seen (in the open batch, held
//! back, in a message not delivered yet) is withdrawn the moment the
//! decider hears that it is hidden ([`Standing::Unwatched`]) or that it
//! ended hidden ([`Decider::forget_session`]). For a session of a joined
//! computer this fails closed: what waits about a session that its
//! computer lists no more stays only when that computer itself said that
//! the session ended without the hidden mark ([`Decider::picture_said`]).
//!
//! A delivery of the immediate class (`needs_you`, `error`) that is under
//! way about such a session is called back too: [`Action::Recall`] comes
//! out first of what [`Decider::work`] gives, and the delivery is no longer
//! in the table of deliveries under way. What is still standing in a line
//! inside tenawa when the task is dropped is not handed over; what already
//! left (a webhook that was sent, a text the engine has) cannot be called
//! back. A delivery of the batched class (`done`, `exited`) is not called
//! back: a message carries the alerts of other sessions too, and sending
//! the rest again would say them twice.
//!
//! # Muted sessions
//!
//! A mute switches off the batched class of one session, and switches it
//! off everywhere: while a session is muted no `done` and no `exited` is
//! born of it, so nothing of them enters the ledger and nothing reaches a
//! target. The immediate class (`needs_you`, `error`) does not care about
//! a mute. What the session does while muted is still taken note of, so
//! that nothing is made up for once the mute ends: alerts start again with
//! what happens after that. An alert born before the mute stays in the
//! ledger, and is not sent when the session is muted by the time its
//! batch goes out.
//!
//! # `terminal` targets
//!
//! A `terminal` target names a session: a bare address is a session of
//! the main computer, `<host>/<address>` one of the computer `host`
//! ([`terminal_session`]).
//!
//! # The round trip
//!
//! 1. [`Decider::set_targets`] and [`Decider::set_settings`] with what the
//!    files hold now, then the changes through the entrance.
//! 2. [`Decider::work`] gives what is due: alerts to write to the ledger
//!    ([`Action::Record`], answered with [`Decider::recorded`]), messages to
//!    deliver ([`Action::Send`], answered with [`Decider::delivered`]),
//!    deliveries to drop ([`Action::Recall`], answered with nothing),
//!    attempts the decider refused itself ([`Action::Refused`]) and lines for
//!    the record ([`Action::Note`]).
//! 3. Call [`Decider::work`] again after recording: an alert is only sent
//!    once the ledger gave it its number.
//! 4. [`Decider::next_due`] is when to come back at the latest.

use std::collections::{BTreeMap, BTreeSet};
use tenawa_session::{SessionRow, SessionState, WaitKind, can_alert, is_watched};
use tenawa_store::chrono::{DateTime, TimeDelta, Utc};
use tenawa_store::{Alert, AlertKind, AlertSettings, AlertTarget, DeliveryError, NewAlert, TargetKind};

/// How often a batched message is tried before it is given up.
const BATCH_ATTEMPTS: u32 = 3;
/// How many ended sessions are remembered so that their end is not taken
/// twice. Beyond this many the oldest is forgotten.
pub const MAX_ENDED: usize = 4096;
/// The longest title or message an alert carries, in characters.
const MAX_LINE_CHARS: usize = 300;
/// How long a living session whose status vanished from `working` or
/// `blocked` (reported by the agent) is given to report it again before its
/// `exited` is born. An agent that cleans up its status between two turns
/// (or while it starts the next step) is not gone; one that is still silent
/// this long is. A session that really ends is alerted at once.
pub const EXIT_GRACE_SECONDS: u64 = 20;

/// Names an alert between its birth and its number from the ledger.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct Token(u64);

/// Names one message handed out for delivery.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct SendId(pub(crate) u64);

/// What a session is to the watch rule (9.1).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Standing {
    /// Hidden, or started by another session: never alerted about.
    Unwatched,
    /// Would be watched, but reports no status right now (`none`, `unknown`).
    Quiet,
    /// Watched, but its state is a word the engine made up: no alerts.
    Unlisted,
    /// Watched, and its state is a word of the state table.
    Watched,
}

/// What the decider needs to know about a running session.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionFacts {
    pub name: Option<String>,
    pub title: String,
    pub state: SessionState,
    pub wait_kind: Option<WaitKind>,
    /// The status message (one line; never screen text).
    pub msg: String,
    pub turn: u64,
    pub standing: Standing,
    pub muted: bool,
    /// The `blocked` was told by the screen, not reported by the agent (the
    /// row's inside mark, see `tenawa_session::SessionRow::told_by_screen`).
    /// Such a wait is no proof that the session was busy: when it is
    /// answered and the row goes back to `unknown`, nothing exited.
    pub told_by_screen: bool,
}

impl SessionFacts {
    /// From a session row built for an inside caller (the watch rule is only
    /// right on those rows).
    pub fn from_row(row: &SessionRow) -> SessionFacts {
        let standing = if can_alert(row) {
            Standing::Watched
        } else if is_watched(row) {
            Standing::Unlisted
        } else if is_watched(&SessionRow { state: SessionState::Working, ..row.clone() }) {
            // Only its silence keeps it from being watched.
            Standing::Quiet
        } else {
            Standing::Unwatched
        };
        SessionFacts {
            name: row.name.clone(),
            title: row.title.clone(),
            state: row.state.clone(),
            wait_kind: row.wait_kind,
            msg: row.msg.clone(),
            turn: row.turn,
            standing,
            muted: row.muted,
            told_by_screen: row.told_by_screen,
        }
    }

    /// Whether the session was busy: working, or waiting for an answer that the
    /// agent itself reported. A wait that only the screen told is not busy: the
    /// agent never reported anything, so its going silent again is no exit.
    pub fn was_busy(&self) -> bool {
        self.standing == Standing::Watched
            && match self.state {
                SessionState::Working => true,
                SessionState::Blocked => !self.told_by_screen,
                _ => false,
            }
    }
}

impl SessionFacts {
    /// What one computer tells another about a session row built for an
    /// inside caller. A hidden session is told without any of its text
    /// (no name, no title, no message, no reason for waiting) and as
    /// unwatched: no alert can be born from it, and none could say
    /// anything about it.
    pub fn for_another_computer(row: &SessionRow) -> SessionFacts {
        let facts = SessionFacts::from_row(row);
        if row.hidden != Some(true) {
            return facts;
        }
        SessionFacts {
            name: None,
            title: String::new(),
            wait_kind: None,
            msg: String::new(),
            standing: Standing::Unwatched,
            ..facts
        }
    }
}

/// What a session is now.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SessionNow {
    /// It runs, with these facts.
    Running(SessionFacts),
    /// It has ended, or its computer's engine does not know it any more.
    /// Never say this for a session that is merely out of reach.
    Ended,
}

/// "This session is now in this state."
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionChange {
    /// The name of the computer the session runs on.
    pub host: String,
    /// The session's id on that computer.
    pub id: String,
    pub now: SessionNow,
    /// True when this is what was found when the service started (or when
    /// this computer was first heard from after it), rather than something
    /// seen happening: a wait found that way is alerted with `after_restart`,
    /// and a session found `done` is not news.
    pub at_start: bool,
}

/// Something to do. See the module documentation for the answers.
#[derive(Debug, Clone, PartialEq)]
pub enum Action {
    /// Drop the delivery `send`, which is under way about a session that
    /// may not be seen any more: no answer is wanted, and its outcome, if
    /// it comes at all, is of no interest. Comes before everything else
    /// of one [`Decider::work`].
    Recall { send: SendId },
    /// Write this alert to the ledger; answer with [`Decider::recorded`].
    Record { token: Token, alert: NewAlert },
    /// Deliver these alerts to this target as one message; answer with
    /// [`Decider::delivered`].
    Send { send: SendId, target: AlertTarget, alerts: Vec<Alert> },
    /// An attempt the decider refused itself (a `terminal` target that is
    /// blocked, reports no status or is gone): nothing is to be sent, the
    /// failure is only to be written down for the target.
    Refused { target_id: String, error: DeliveryError },
    /// One line for the record. Never holds a key, an address or session text.
    Note(String),
}

type Key = (String, String);

/// The computer and the session a `terminal` target's value names: a bare
/// address (or `<main_host>/<address>`) is a session of the main computer,
/// `<host>/<address>` one of a joined computer. An engine address holds no
/// slash, so the first one ends the host name.
pub fn terminal_session<'a>(main_host: &'a str, value: &'a str) -> (&'a str, &'a str) {
    value.split_once('/').unwrap_or((main_host, value))
}

/// One delivery to one target.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Try {
    /// To be tried at `at`; `delay` is how long to wait after the next failure.
    Waiting {
        at: DateTime<Utc>,
        delay: TimeDelta,
    },
    /// Handed out; `delay` as above.
    Flying {
        delay: TimeDelta,
    },
    Done {
        at: DateTime<Utc>,
    },
}

#[derive(Debug)]
struct Progress {
    first: Try,
    /// `None` until the reminder is due.
    reminder: Option<Try>,
}

/// One stop of the immediate class: a session waiting in `blocked` or `error`.
#[derive(Debug)]
struct Wait {
    kind: AlertKind,
    turn: u64,
    first: Token,
    reminder: Option<Token>,
    /// The targets that chose this alert when it was born.
    to: BTreeMap<String, Progress>,
}

#[derive(Debug)]
struct Tracked {
    facts: SessionFacts,
    wait: Option<Wait>,
    /// The turn `done` was last taken note of.
    done_turn: Option<u64>,
    /// The turn `exited` was last alerted for.
    exited_turn: Option<u64>,
    /// The status of a living session vanished from `working` or `blocked`
    /// and its `exited` waits for [`EXIT_GRACE_SECONDS`]. Kept only while
    /// the session stays silent.
    pending_exit: Option<PendingExit>,
}

/// An `exited` that waits to see whether the status comes back.
#[derive(Debug, Clone, Copy)]
struct PendingExit {
    /// The turn the session was in when its status vanished.
    turn: u64,
    /// When the alert is born if the session is still silent.
    due: DateTime<Utc>,
}

#[derive(Debug)]
struct Slot {
    new: NewAlert,
    written: Option<Alert>,
}

/// One alert of the batched class on its way out.
#[derive(Debug, Clone)]
struct Item {
    token: Token,
    key: Key,
    kind: AlertKind,
    turn: u64,
    /// The session had ended when the alert was born.
    ended: bool,
    /// The session was registered as a `terminal` target when the alert was born.
    of_terminal_target: bool,
}

#[derive(Debug)]
struct OpenBatch {
    due: DateTime<Utc>,
    items: Vec<Item>,
}

/// A batch on its way to one target.
#[derive(Debug)]
struct Parcel {
    id: u64,
    target_id: String,
    items: Vec<Item>,
    failures: u32,
    try_at: DateTime<Utc>,
    flying: bool,
}

#[derive(Debug)]
enum Flight {
    Wait { key: Key, first: Token, target_id: String, reminder: bool },
    Parcel(u64),
}

enum Verdict {
    Keep,
    Drop,
    /// Nobody can tell right now.
    Hold,
}

/// The deciding side of the alerts. See the module documentation.
#[derive(Debug)]
pub struct Decider {
    main_host: String,
    settings: AlertSettings,
    targets: Vec<AlertTarget>,
    sessions: BTreeMap<Key, Tracked>,
    unreachable: BTreeSet<String>,
    slots: BTreeMap<Token, Slot>,
    batch: Option<OpenBatch>,
    held: Vec<Item>,
    parcels: Vec<Parcel>,
    flights: BTreeMap<SendId, Flight>,
    /// The deliveries called back since the last [`Decider::work`].
    recalled: Vec<SendId>,
    notes: Vec<String>,
    counter: u64,
    /// The sessions whose end was taken note of, with the turn they ended
    /// in: an end that is said a second time (a message that was repeated)
    /// is not an end again. Only asked about a session that is not known;
    /// the next end under the same id takes the entry's place.
    ended: BTreeMap<Key, Ended>,
    /// How many ends were taken note of so far.
    ended_count: u64,
}

/// One remembered end: the turn the session ended in, and the how-many-th
/// end it was (the smallest is the oldest).
#[derive(Debug, Clone, Copy)]
struct Ended {
    turn: u64,
    nth: u64,
}

fn seconds(count: u64) -> TimeDelta {
    i64::try_from(count).ok().and_then(TimeDelta::try_seconds).unwrap_or(TimeDelta::MAX)
}

fn later(time: DateTime<Utc>, by: TimeDelta) -> DateTime<Utc> {
    time.checked_add_signed(by).unwrap_or(DateTime::<Utc>::MAX_UTC)
}

/// The word of a delivery error, as it is listed.
pub(crate) fn error_word(error: DeliveryError) -> &'static str {
    match error {
        DeliveryError::Refused => "refused",
        DeliveryError::Http4xx => "http_4xx",
        DeliveryError::Http5xx => "http_5xx",
        DeliveryError::Timeout => "timeout",
        DeliveryError::Unreachable => "unreachable",
        DeliveryError::Blocked => "blocked",
        DeliveryError::Gone => "gone",
        DeliveryError::Failed => "failed",
    }
}

/// One line of at most [`MAX_LINE_CHARS`] characters, or nothing.
fn one_line(text: &str) -> Option<String> {
    let flat: String = text.chars().map(|c| if c.is_control() { ' ' } else { c }).collect();
    let line: String = flat.split_whitespace().collect::<Vec<_>>().join(" ");
    let line: String = line.chars().take(MAX_LINE_CHARS).collect();
    (!line.is_empty()).then_some(line)
}

fn new_alert(
    key: &Key,
    facts: &SessionFacts,
    kind: AlertKind,
    turn: u64,
    now: DateTime<Utc>,
    reminder: bool,
    after_restart: bool,
) -> NewAlert {
    let wait_kind = match kind {
        AlertKind::NeedsYou => facts.wait_kind.map(|kind| kind.as_str().to_string()),
        _ => None,
    };
    NewAlert {
        at: now,
        kind,
        wait_kind,
        id: key.1.clone(),
        host: key.0.clone(),
        // A `terminal` target is typed the name: one line, like the rest.
        name: facts.name.as_deref().and_then(one_line),
        title: one_line(&facts.title),
        msg: one_line(&facts.msg),
        turn: Some(turn),
        reminder,
        after_restart,
    }
}

impl Decider {
    /// `main_host` is the computer whose sessions a `terminal` target names
    /// by a bare address.
    pub fn new(main_host: impl Into<String>, settings: AlertSettings) -> Decider {
        Decider {
            main_host: main_host.into(),
            settings,
            targets: Vec::new(),
            sessions: BTreeMap::new(),
            unreachable: BTreeSet::new(),
            slots: BTreeMap::new(),
            batch: None,
            held: Vec::new(),
            parcels: Vec::new(),
            flights: BTreeMap::new(),
            recalled: Vec::new(),
            notes: Vec::new(),
            counter: 0,
            ended: BTreeMap::new(),
            ended_count: 0,
        }
    }

    /// The alert settings in force from now on.
    pub fn set_settings(&mut self, settings: AlertSettings) {
        self.settings = settings;
    }

    /// The alert targets as the file holds them now. A target that is gone
    /// gets nothing more; a new one gets the alerts born from now on.
    pub fn set_targets(&mut self, targets: Vec<AlertTarget>) {
        self.targets = targets;
    }

    /// `host` cannot be reached right now: what is known about its sessions
    /// stays as it is until it is heard from again.
    pub fn unreachable(&mut self, host: &str) {
        self.unreachable.insert(host.to_string());
    }

    /// `host` can be reached again.
    pub fn reachable(&mut self, host: &str) {
        self.unreachable.remove(host);
    }

    /// What the session `id` of `host` was right before the change that is
    /// fed next, when that could not be said while it happened (the
    /// computer was out of reach): the next change is judged against these
    /// facts instead of what was known last. By itself this alerts nothing.
    ///
    /// For a session that is not known any more because its end was
    /// already taken note of (in that same turn), this does nothing: the
    /// end that follows is the one that was said before, said again.
    pub fn was(&mut self, host: &str, id: &str, facts: SessionFacts) {
        let key: Key = (host.to_string(), id.to_string());
        match self.sessions.get_mut(&key) {
            Some(tracked) => {
                tracked.facts = facts;
                // What was said about the session before this is replaced
                // by what it was; the next change is judged anew.
                tracked.pending_exit = None;
            }
            None if self.ended.get(&key).is_some_and(|ended| ended.turn == facts.turn) => {}
            None => {
                let tracked =
                    Tracked { facts, wait: None, done_turn: None, exited_turn: None, pending_exit: None };
                self.sessions.insert(key, tracked);
            }
        }
    }

    /// `host` is no longer one of the computers (it left, or was removed):
    /// what is known about its sessions is dropped without a word. Nothing
    /// of it has ended, so nothing is alerted, and its waits are over as
    /// far as this decider is concerned. What still waited to be said
    /// about a session of it that was running is not said either: nobody
    /// can be asked any more whether that session was hidden meanwhile.
    /// (An exit its computer itself said before it left is still told.)
    pub fn forget(&mut self, host: &str) {
        self.unreachable.remove(host);
        self.sessions.retain(|key, _| key.0 != host);
        self.ended.retain(|key, _| key.0 != host);
        self.withdraw(|item| item.key.0 == host && !item.ended);
        self.recall(|key| key.0 == host);
    }

    /// The session `id` of `host` is nothing this decider knows any more,
    /// without a word: it carried the hidden mark when it ended, and
    /// nothing is ever said of such a session. That holds for what already
    /// waited to be said about it as well: an alert that was born while
    /// the session could still be seen leaves the open batch, what is held
    /// back and every message that was not delivered yet.
    pub fn forget_session(&mut self, host: &str, id: &str) {
        let key: Key = (host.to_string(), id.to_string());
        self.sessions.remove(&key);
        self.withdraw(|item| item.key == key);
        self.recall(|flown| *flown == key);
    }

    /// The session `id` of `host` was hidden since the last time its
    /// computer's sessions were looked at, and is still known to this
    /// decider as it was before: it is a session nobody is told about from
    /// now on, as at a look that finds it hidden. What waited to be said
    /// about it while it could be seen is not said any more (the open batch,
    /// what is held back, every message not delivered yet, a wait and its
    /// retries and reminder), and a delivery under way about it is called
    /// back. A session this decider does not know is not made known (and
    /// nothing waits about it: what waits belongs to a session that is known,
    /// or that ended, and ended sessions are not hidden).
    pub fn hidden(&mut self, host: &str, id: &str, now: DateTime<Utc>) {
        let key: Key = (host.to_string(), id.to_string());
        let Some(known) = self.sessions.get(&key) else { return };
        // The way a look takes for a session that turned hidden: it is fed
        // as unwatched, which withdraws and recalls and ends its wait.
        let facts = SessionFacts { standing: Standing::Unwatched, ..known.facts.clone() };
        let change =
            SessionChange { host: key.0, id: key.1, now: SessionNow::Running(facts), at_start: false };
        self.session_changed(change, now);
    }

    /// The session `id` of `host` carries the muted mark, whatever was
    /// known of it last. For a session that ended before any list showed
    /// it as muted: said right before its end is fed, so that the end is
    /// the end of a muted session. By itself this alerts nothing, and a
    /// session that is not known is not made known by it.
    pub fn muted(&mut self, host: &str, id: &str) {
        if let Some(tracked) = self.sessions.get_mut(&(host.to_string(), id.to_string())) {
            tracked.facts.muted = true;
        }
    }

    /// The alerts of the batched class that `gone` names and that still
    /// wait to be said are not said any more: they leave the open batch,
    /// what is held back for a computer out of reach, and every message on
    /// its way to a target (one that is being delivered right now cannot
    /// be called back, but is not tried again with them). The ledger keeps
    /// them.
    ///
    /// (The immediate class needs nothing here: a wait lives in what is
    /// known of its session and goes with it, and with it its retries and
    /// its reminder. A delivery of it that is under way is called back by
    /// [`Decider::recall`].)
    fn withdraw(&mut self, gone: impl Fn(&Item) -> bool) {
        if let Some(batch) = self.batch.as_mut() {
            batch.items.retain(|item| !gone(item));
        }
        // An open batch nothing is left in is none: the next alert of the
        // batched class starts its own collecting time.
        if self.batch.as_ref().is_some_and(|batch| batch.items.is_empty()) {
            self.batch = None;
        }
        self.held.retain(|item| !gone(item));
        for parcel in &mut self.parcels {
            parcel.items.retain(|item| !gone(item));
        }
        // A message nothing is left in is none either (also one that is
        // being delivered: how that goes does not matter any more).
        self.parcels.retain(|parcel| !parcel.items.is_empty());
    }

    /// The deliveries of the immediate class that are under way about the
    /// sessions `gone` names are called back: they leave the table of
    /// deliveries under way, and [`Decider::work`] says so with an
    /// [`Action::Recall`] each. A late answer to one of them is the answer
    /// to a number nobody knows and changes nothing.
    ///
    /// The batched class is left alone on purpose: a message of it carries
    /// the alerts of other sessions as well, and what is left of it, sent
    /// again, would reach a target twice.
    fn recall(&mut self, gone: impl Fn(&Key) -> bool) {
        let called: Vec<SendId> = self
            .flights
            .iter()
            .filter(|(_, flight)| matches!(flight, Flight::Wait { key, .. } if gone(key)))
            .map(|(send, _)| *send)
            .collect();
        for send in called {
            self.flights.remove(&send);
            self.recalled.push(send);
        }
    }

    /// The complete list of the running sessions of `host`, as its engine
    /// gave it: every session in it is fed through the entrance, and every
    /// session known before that is not in it has ended.
    pub fn picture(
        &mut self,
        host: &str,
        sessions: impl IntoIterator<Item = (String, SessionFacts)>,
        at_start: bool,
        now: DateTime<Utc>,
    ) {
        self.reachable(host);
        let mut present = BTreeSet::new();
        for (id, facts) in sessions {
            present.insert(id.clone());
            let change =
                SessionChange { host: host.to_string(), id, now: SessionNow::Running(facts), at_start };
            self.session_changed(change, now);
        }
        let gone: Vec<String> = self
            .sessions
            .keys()
            .filter(|(known, id)| known == host && !present.contains(id))
            .map(|(_, id)| id.clone())
            .collect();
        for id in gone {
            let change = SessionChange { host: host.to_string(), id, now: SessionNow::Ended, at_start };
            self.session_changed(change, now);
        }
    }

    /// The complete list of the running sessions of the joined computer
    /// `host`, as that computer said it. Unlike [`Decider::picture`], a
    /// session known before that is not in it has *not* ended as far as
    /// this decider is concerned: only its own computer says that a
    /// session ended ([`SessionNow::Ended`], fed by whoever took its
    /// word), and it never says so for a session that was hidden. Such a
    /// session is forgotten without a word.
    ///
    /// `ended_shown` are the sessions of which that computer said that
    /// they ended without the hidden mark. What still waits to be said
    /// about a session that is forgotten here (the exit of one that had
    /// fallen silent) stays only for those: of any other nobody can tell
    /// whether it was hidden when it ended, and nothing is said.
    pub fn picture_said(
        &mut self,
        host: &str,
        sessions: impl IntoIterator<Item = (String, SessionFacts)>,
        ended_shown: &BTreeSet<String>,
        at_start: bool,
        now: DateTime<Utc>,
    ) {
        self.reachable(host);
        let mut present = BTreeSet::new();
        for (id, facts) in sessions {
            present.insert(id.clone());
            let change =
                SessionChange { host: host.to_string(), id, now: SessionNow::Running(facts), at_start };
            self.session_changed(change, now);
        }
        let unvouched: Vec<Key> = self
            .sessions
            .keys()
            .filter(|(known, id)| known == host && !present.contains(id) && !ended_shown.contains(id))
            .cloned()
            .collect();
        self.withdraw(|item| unvouched.contains(&item.key));
        self.recall(|key| unvouched.contains(key));
        self.sessions.retain(|(known, id), _| known != host || present.contains(id));
    }

    /// The one entrance for state changes. See the module documentation.
    pub fn session_changed(&mut self, change: SessionChange, now: DateTime<Utc>) {
        let key: Key = (change.host, change.id);
        let before = self.sessions.remove(&key);
        let facts = match change.now {
            SessionNow::Running(facts) => facts,
            SessionNow::Ended => {
                if let Some(before) = before {
                    let turn = before.facts.turn;
                    // A pending exit is the exit of a session that was busy:
                    // it ended before the grace was over, and says so once.
                    let busy = before.facts.was_busy() || before.pending_exit.is_some();
                    if busy && before.exited_turn != Some(turn) {
                        self.born_batched(&key, &before.facts, AlertKind::Exited, turn, true, now);
                    }
                    // Remembered, so that the same end said again is nothing.
                    if self.ended.len() >= MAX_ENDED {
                        let oldest = self.ended.iter().min_by_key(|(_, ended)| ended.nth);
                        if let Some(oldest) = oldest.map(|(key, _)| key.clone()) {
                            self.ended.remove(&oldest);
                        }
                    }
                    self.ended_count += 1;
                    self.ended.insert(key, Ended { turn, nth: self.ended_count });
                }
                return;
            }
        };
        // Hidden (or started by another session): what waited to be said
        // about it while it could be seen is not said any more, whatever
        // becomes of the session later.
        if facts.standing == Standing::Unwatched {
            self.withdraw(|item| item.key == key);
            self.recall(|flown| *flown == key);
        }
        let (mut wait, mut done_turn, mut exited_turn, mut pending_exit) = (None, None, None, None);
        let mut busy_before = false;
        if let Some(before) = before {
            busy_before = before.facts.was_busy();
            (wait, done_turn, exited_turn) = (before.wait, before.done_turn, before.exited_turn);
            // An exit that waits goes on waiting while the session stays
            // silent; it is dropped, with nothing said, as soon as it is
            // anything else (the status came back, it was hidden).
            if facts.standing == Standing::Quiet {
                pending_exit = before.pending_exit;
            }
        }

        // Alive, but the status vanished straight from working or blocked:
        // its exit is born only if it is still gone after the grace.
        if busy_before && facts.standing == Standing::Quiet && exited_turn != Some(facts.turn) {
            let due = later(now, seconds(EXIT_GRACE_SECONDS));
            pending_exit = Some(PendingExit { turn: facts.turn, due });
        }

        // The immediate class: one wait per stop.
        let wanted = match (facts.standing, &facts.state) {
            (Standing::Watched, SessionState::Blocked) => Some(AlertKind::NeedsYou),
            (Standing::Watched, SessionState::Error) => Some(AlertKind::Error),
            _ => None,
        };
        let wait = match (wait, wanted) {
            (Some(wait), Some(kind)) if wait.kind == kind && wait.turn == facts.turn => Some(wait),
            (_, Some(kind)) => Some(self.born_wait(&key, &facts, kind, change.at_start, now)),
            (_, None) => None,
        };

        // `done`: once per session and turn.
        if facts.state == SessionState::Done {
            let news = facts.standing == Standing::Watched && done_turn != Some(facts.turn);
            if news && !change.at_start {
                self.born_batched(&key, &facts, AlertKind::Done, facts.turn, false, now);
            }
            if matches!(facts.standing, Standing::Watched | Standing::Unwatched) {
                done_turn = Some(facts.turn);
            }
        }
        self.sessions.insert(key, Tracked { facts, wait, done_turn, exited_turn, pending_exit });
    }

    fn next_number(&mut self) -> u64 {
        self.counter += 1;
        self.counter
    }

    fn born(&mut self, alert: NewAlert) -> Token {
        let token = Token(self.next_number());
        self.slots.insert(token, Slot { new: alert, written: None });
        token
    }

    fn born_wait(
        &mut self,
        key: &Key,
        facts: &SessionFacts,
        kind: AlertKind,
        after_restart: bool,
        now: DateTime<Utc>,
    ) -> Wait {
        let first = self.born(new_alert(key, facts, kind, facts.turn, now, false, after_restart));
        let delay = seconds(self.settings.retry_start_s);
        let to = self
            .targets
            .iter()
            .filter(|target| self.chosen(target, kind, key, false))
            .map(|target| {
                (
                    target.target_id.clone(),
                    Progress { first: Try::Waiting { at: now, delay }, reminder: None },
                )
            })
            .collect();
        Wait { kind, turn: facts.turn, first, reminder: None, to }
    }

    /// A `done` or an `exited` is born, unless the session is muted: then
    /// there is no alert at all, nothing for the ledger and nothing for a
    /// target. (Whoever calls this takes note of the turn either way, so
    /// that nothing is made up for once the mute ends.)
    fn born_batched(
        &mut self,
        key: &Key,
        facts: &SessionFacts,
        kind: AlertKind,
        turn: u64,
        ended: bool,
        now: DateTime<Utc>,
    ) {
        if facts.muted {
            return;
        }
        let token = self.born(new_alert(key, facts, kind, turn, now, false, false));
        let item = Item {
            token,
            key: key.clone(),
            kind,
            turn,
            ended,
            of_terminal_target: self.is_terminal_target(key),
        };
        // Collected from the first one on.
        let due = later(now, seconds(self.settings.batch_window_s));
        self.batch.get_or_insert_with(|| OpenBatch { due, items: Vec::new() }).items.push(item);
    }

    /// The computer and the session a `terminal` target names.
    fn session_of<'a>(&'a self, target: &'a AlertTarget) -> (&'a str, &'a str) {
        terminal_session(&self.main_host, &target.value)
    }

    /// Whether `target` is the `terminal` target that is the session `key`.
    fn is_session(&self, target: &AlertTarget, key: &Key) -> bool {
        target.kind == TargetKind::Terminal && self.session_of(target) == (key.0.as_str(), key.1.as_str())
    }

    /// Whether the session is registered as a `terminal` target.
    fn is_terminal_target(&self, key: &Key) -> bool {
        self.targets.iter().any(|target| self.is_session(target, key))
    }

    /// Whether `target` gets an alert of `kind` about the session `about`.
    /// `of_director`: the alert is a `done` or `exited` of a session that is
    /// itself registered as a `terminal` target.
    fn chosen(&self, target: &AlertTarget, kind: AlertKind, about: &Key, of_director: bool) -> bool {
        if !target.kinds.contains(&kind) {
            return false;
        }
        if target.kind != TargetKind::Terminal {
            return true;
        }
        // A terminal target hears nothing about itself, and the done and
        // exited of one directing agent never wake another.
        !self.is_session(target, about) && !of_director
    }

    /// Whether text may be typed into a `terminal` target right now.
    fn typeable(&self, target: &AlertTarget) -> Result<(), DeliveryError> {
        if target.kind != TargetKind::Terminal {
            return Ok(());
        }
        let (host, session) = self.session_of(target);
        match self.sessions.get(&(host.to_string(), session.to_string())) {
            None => Err(DeliveryError::Gone),
            // It waits for an answer itself: never forced in.
            Some(session) if session.facts.state == SessionState::Blocked => Err(DeliveryError::Blocked),
            // No agent says it is there: a shell would run the text.
            Some(session) if !session.facts.state.is_reported() => Err(DeliveryError::Refused),
            Some(_) => Ok(()),
        }
    }

    fn target(&self, target_id: &str) -> Option<&AlertTarget> {
        self.targets.iter().find(|target| target.target_id == target_id)
    }

    fn written(&self, token: Token) -> Option<&Alert> {
        self.slots.get(&token).and_then(|slot| slot.written.as_ref())
    }

    /// The ledger gave the alert `token` its number.
    pub fn recorded(&mut self, token: Token, alert: Alert) {
        if let Some(slot) = self.slots.get_mut(&token) {
            slot.written = Some(alert);
        }
    }

    /// What is due at `now`. See the module documentation.
    pub fn work(&mut self, now: DateTime<Utc>) -> Vec<Action> {
        // What is called back comes first: nothing of it is to be started
        // again, or written down, before the watcher has dropped it.
        let mut actions: Vec<Action> = self.recalled.drain(..).map(|send| Action::Recall { send }).collect();
        self.mature_exits(now);
        self.start_reminders(now);
        self.close_batch(now);
        self.release_held(now);
        for (token, slot) in &self.slots {
            if slot.written.is_none() {
                actions.push(Action::Record { token: *token, alert: slot.new.clone() });
            }
        }
        self.send_immediate(now, &mut actions);
        self.send_parcels(now, &mut actions);
        actions.extend(self.notes.drain(..).map(Action::Note));
        self.forget_unused_slots();
        actions
    }

    /// The exits whose grace is over: a session that is still silent (it
    /// would not be pending otherwise) has its `exited` born. Nobody can
    /// tell about a computer that is out of reach: its exits wait.
    fn mature_exits(&mut self, now: DateTime<Utc>) {
        let due: Vec<Key> = self
            .sessions
            .iter()
            .filter(|(key, session)| {
                !self.unreachable.contains(&key.0)
                    && session.pending_exit.is_some_and(|pending| pending.due <= now)
            })
            .map(|(key, _)| key.clone())
            .collect();
        for key in due {
            let Some(session) = self.sessions.get_mut(&key) else { continue };
            let Some(pending) = session.pending_exit.take() else { continue };
            session.exited_turn = Some(pending.turn);
            let facts = session.facts.clone();
            self.born_batched(&key, &facts, AlertKind::Exited, pending.turn, false, now);
        }
    }

    /// A wait that is still the same 15 minutes after its first delivery to
    /// a target is said once more to that target.
    fn start_reminders(&mut self, now: DateTime<Utc>) {
        let after = seconds(self.settings.reminder_after_s);
        let delay = seconds(self.settings.retry_start_s);
        let mut born = Vec::new();
        for (key, session) in &mut self.sessions {
            // Nobody can tell whether the wait goes on.
            if self.unreachable.contains(&key.0) {
                continue;
            }
            let Some(wait) = session.wait.as_mut() else { continue };
            let mut due = false;
            for progress in wait.to.values_mut() {
                if let (Try::Done { at }, None) = (progress.first, progress.reminder)
                    && later(at, after) <= now
                {
                    progress.reminder = Some(Try::Waiting { at: now, delay });
                    due = true;
                }
            }
            if due && wait.reminder.is_none() {
                self.counter += 1;
                let token = Token(self.counter);
                wait.reminder = Some(token);
                born.push((token, new_alert(key, &session.facts, wait.kind, wait.turn, now, true, false)));
            }
        }
        for (token, alert) in born {
            self.slots.insert(token, Slot { new: alert, written: None });
        }
    }

    /// Whether a batched alert is still true at the moment it goes out.
    fn verdict(&self, item: &Item) -> Verdict {
        if self.unreachable.contains(&item.key.0) {
            return Verdict::Hold;
        }
        if item.ended {
            return Verdict::Keep;
        }
        let still_so = match self.sessions.get(&item.key) {
            // It ended since: an exit stays true, a `done` does not.
            None => item.kind == AlertKind::Exited,
            // Muted since the alert was born (the ledger has it from
            // before the mute): it is not sent any more.
            Some(session) if session.facts.muted => false,
            Some(session) => match item.kind {
                AlertKind::Done => {
                    session.facts.standing == Standing::Watched
                        && session.facts.state == SessionState::Done
                        && session.facts.turn == item.turn
                }
                AlertKind::Exited => session.facts.standing == Standing::Quiet,
                AlertKind::NeedsYou | AlertKind::Error => false,
            },
        };
        if still_so { Verdict::Keep } else { Verdict::Drop }
    }

    /// The collecting time of the open batch is over: what is still true
    /// becomes one message per target.
    fn close_batch(&mut self, now: DateTime<Utc>) {
        if self.batch.as_ref().is_none_or(|batch| batch.due > now) {
            return;
        }
        let items = self.batch.take().map(|batch| batch.items).unwrap_or_default();
        self.pack(items, now);
    }

    /// What was held back for a computer out of reach goes out once it is back.
    fn release_held(&mut self, now: DateTime<Utc>) {
        let items = std::mem::take(&mut self.held);
        self.pack(items, now);
    }

    fn pack(&mut self, items: Vec<Item>, now: DateTime<Utc>) {
        let mut kept = Vec::new();
        for item in items {
            match self.verdict(&item) {
                Verdict::Keep => kept.push(item),
                Verdict::Hold => self.held.push(item),
                Verdict::Drop => {}
            }
        }
        if kept.is_empty() {
            return; // nothing to pack (only saves work: an empty message is never sent anyway)
        }
        // One message per target. Which of the alerts a target chose, and
        // whether any is left to send, is decided at the moment of sending.
        let target_ids: Vec<String> = self.targets.iter().map(|target| target.target_id.clone()).collect();
        for target_id in target_ids {
            let id = self.next_number();
            let items = kept.clone();
            self.parcels.push(Parcel { id, target_id, items, failures: 0, try_at: now, flying: false });
        }
    }

    fn send_immediate(&mut self, now: DateTime<Utc>, actions: &mut Vec<Action>) {
        let keys: Vec<Key> = self
            .sessions
            .iter()
            .filter(|(_, session)| session.wait.is_some())
            .map(|(key, _)| key.clone())
            .collect();
        for key in keys {
            let Some(wait) = self.sessions.get(&key).and_then(|session| session.wait.as_ref()) else {
                continue;
            };
            let (kind, first, reminder) = (wait.kind, wait.first, wait.reminder);
            let target_ids: Vec<String> = wait.to.keys().cloned().collect();
            for target_id in target_ids {
                // A target that is gone, or no longer chooses this kind, is
                // done with this wait.
                let target =
                    self.target(&target_id).filter(|target| self.chosen(target, kind, &key, false)).cloned();
                let Some(target) = target else {
                    self.progress(&key, |wait| {
                        wait.to.remove(&target_id);
                    });
                    continue;
                };
                for (token, is_reminder) in [(Some(first), false), (reminder, true)] {
                    let Some(token) = token else { continue };
                    let Some(alert) = self.written(token).cloned() else { continue };
                    let pending = self
                        .sessions
                        .get(&key)
                        .and_then(|session| session.wait.as_ref())
                        .and_then(|wait| wait.to.get(&target_id))
                        .and_then(
                            |progress| if is_reminder { progress.reminder } else { Some(progress.first) },
                        );
                    let Some(Try::Waiting { at, delay }) = pending else { continue };
                    if at > now {
                        continue;
                    }
                    let next = match self.typeable(&target) {
                        Ok(()) => {
                            let send = SendId(self.next_number());
                            self.flights.insert(
                                send,
                                Flight::Wait {
                                    key: key.clone(),
                                    first,
                                    target_id: target_id.clone(),
                                    reminder: is_reminder,
                                },
                            );
                            actions.push(Action::Send { send, target: target.clone(), alerts: vec![alert] });
                            Try::Flying { delay }
                        }
                        Err(error) => {
                            actions.push(Action::Refused { target_id: target_id.clone(), error });
                            self.after_failure(now, delay)
                        }
                    };
                    self.progress(&key, |wait| {
                        if let Some(progress) = wait.to.get_mut(&target_id) {
                            if is_reminder {
                                progress.reminder = Some(next);
                            } else {
                                progress.first = next;
                            }
                        }
                    });
                }
            }
        }
    }

    fn progress(&mut self, key: &Key, change: impl FnOnce(&mut Wait)) {
        if let Some(wait) = self.sessions.get_mut(key).and_then(|session| session.wait.as_mut()) {
            change(wait);
        }
    }

    /// The next try of a failed immediate delivery: after `delay`, and the
    /// delay doubles up to the cap. There is no last try.
    fn after_failure(&self, now: DateTime<Utc>, delay: TimeDelta) -> Try {
        let cap = seconds(self.settings.retry_cap_s);
        let doubled = delay.checked_mul(2).unwrap_or(TimeDelta::MAX);
        Try::Waiting { at: later(now, delay), delay: doubled.min(cap) }
    }

    fn send_parcels(&mut self, now: DateTime<Utc>, actions: &mut Vec<Action>) {
        let ids: Vec<u64> = self
            .parcels
            .iter()
            .filter(|parcel| !parcel.flying && parcel.try_at <= now)
            .map(|p| p.id)
            .collect();
        for id in ids {
            let Some(index) = self.parcels.iter().position(|parcel| parcel.id == id) else { continue };
            let target = self.target(&self.parcels[index].target_id).cloned();
            let Some(target) = target else {
                self.parcels.remove(index);
                continue;
            };
            // Nobody can tell right now whether what the target chose is
            // still true: it waits for [`Decider::reachable`].
            if self.is_held(&self.parcels[index]) {
                continue;
            }
            // What this target chose and what is still true, looked at at
            // the moment of sending. An empty batch is not sent.
            let mut kept = Vec::new();
            for item in &self.parcels[index].items {
                if !self.chosen(&target, item.kind, &item.key, item.of_terminal_target) {
                    continue;
                }
                if matches!(self.verdict(item), Verdict::Keep) {
                    kept.push(item.clone());
                }
            }
            if kept.is_empty() {
                self.parcels.remove(index);
                continue;
            }
            let alerts: Vec<Alert> =
                kept.iter().filter_map(|item| self.written(item.token).cloned()).collect();
            if alerts.len() != kept.len() {
                continue; // the ledger has not taken all of them yet
            }
            self.parcels[index].items = kept;
            match self.typeable(&target) {
                Ok(()) => {
                    let send = SendId(self.next_number());
                    self.flights.insert(send, Flight::Parcel(id));
                    self.parcels[index].flying = true;
                    actions.push(Action::Send { send, target, alerts });
                }
                Err(error) => {
                    actions.push(Action::Refused { target_id: target.target_id.clone(), error });
                    self.parcel_failed(id, error, now);
                }
            }
        }
    }

    /// Whether the message `parcel` cannot be sent now, and is not to be
    /// tried before something changes: an alert that its target chose is
    /// about a computer that is out of reach ([`Verdict::Hold`]), so nobody
    /// can tell whether it is still true. The one place that says so: what
    /// sends ([`Decider::send_parcels`]) and what says when something is due
    /// ([`Decider::next_due`]) must not disagree about it.
    fn is_held(&self, parcel: &Parcel) -> bool {
        let Some(target) = self.target(&parcel.target_id) else { return false };
        parcel.items.iter().any(|item| {
            self.chosen(target, item.kind, &item.key, item.of_terminal_target)
                && matches!(self.verdict(item), Verdict::Hold)
        })
    }

    /// A batched message failed: three tries in all, then it is given up
    /// and that goes on the record. The ledger keeps its alerts.
    fn parcel_failed(&mut self, id: u64, error: DeliveryError, now: DateTime<Utc>) {
        let Some(index) = self.parcels.iter().position(|parcel| parcel.id == id) else { return };
        let start = seconds(self.settings.retry_start_s);
        let cap = seconds(self.settings.retry_cap_s);
        let parcel = &mut self.parcels[index];
        parcel.flying = false;
        parcel.failures += 1;
        if parcel.failures >= BATCH_ATTEMPTS {
            let parcel = self.parcels.remove(index);
            self.notes.push(format!(
                "gave up on {} batched alert(s) for target {} after {} attempts ({})",
                parcel.items.len(),
                parcel.target_id,
                BATCH_ATTEMPTS,
                error_word(error)
            ));
            return;
        }
        let factor = 1i32.checked_shl(parcel.failures - 1).unwrap_or(i32::MAX);
        let delay = start.checked_mul(factor).unwrap_or(TimeDelta::MAX).min(cap);
        parcel.try_at = later(now, delay);
    }

    /// How the delivery `send` went.
    pub fn delivered(&mut self, send: SendId, outcome: Result<(), DeliveryError>, now: DateTime<Utc>) {
        match self.flights.remove(&send) {
            Some(Flight::Wait { key, first, target_id, reminder }) => {
                // The wait may be over, or another one by now: then nothing
                // is left to do about this delivery.
                let Some(Try::Flying { delay }) = self
                    .sessions
                    .get(&key)
                    .and_then(|session| session.wait.as_ref())
                    .filter(|wait| wait.first == first)
                    .and_then(|wait| wait.to.get(&target_id))
                    .and_then(|progress| if reminder { progress.reminder } else { Some(progress.first) })
                else {
                    return;
                };
                let next = match outcome {
                    Ok(()) => Try::Done { at: now },
                    Err(_) => self.after_failure(now, delay),
                };
                self.progress(&key, |wait| {
                    if let Some(progress) = wait.to.get_mut(&target_id) {
                        if reminder {
                            progress.reminder = Some(next);
                        } else {
                            progress.first = next;
                        }
                    }
                });
            }
            Some(Flight::Parcel(id)) => match outcome {
                Ok(()) => self.parcels.retain(|parcel| parcel.id != id),
                Err(error) => self.parcel_failed(id, error, now),
            },
            None => {}
        }
    }

    /// When [`Decider::work`] has something to do next, if ever. A time that
    /// is not after `now` means: right away.
    pub fn next_due(&self, now: DateTime<Utc>) -> Option<DateTime<Utc>> {
        let mut times: Vec<DateTime<Utc>> = Vec::new();
        if self.slots.values().any(|slot| slot.written.is_none()) {
            times.push(now);
        }
        times.extend(self.batch.as_ref().map(|batch| batch.due));
        // A message that is held is not due, whatever its time: until its
        // computer is heard from again nothing can be done with it, and a
        // time in the past would have the watcher wake without end.
        let waiting = self.parcels.iter().filter(|parcel| !parcel.flying && !self.is_held(parcel));
        times.extend(waiting.map(|parcel| parcel.try_at));
        let after = seconds(self.settings.reminder_after_s);
        for (key, session) in &self.sessions {
            // An exit that waits: when its grace is over (nothing can be
            // done about a computer that is out of reach).
            if let Some(pending) = session.pending_exit
                && !self.unreachable.contains(&key.0)
            {
                times.push(pending.due);
            }
            let Some(wait) = session.wait.as_ref() else { continue };
            for progress in wait.to.values() {
                match (progress.first, progress.reminder) {
                    (Try::Waiting { at, .. }, _) | (_, Some(Try::Waiting { at, .. })) => times.push(at),
                    (Try::Done { at }, None) if !self.unreachable.contains(&key.0) => {
                        times.push(later(at, after));
                    }
                    _ => {}
                }
            }
        }
        times.into_iter().min()
    }

    /// Alerts the ledger has and nothing refers to any more are forgotten.
    /// One the ledger has not taken yet is kept whatever happens: every
    /// alert reaches the ledger.
    fn forget_unused_slots(&mut self) {
        let mut used: BTreeSet<Token> = BTreeSet::new();
        for session in self.sessions.values() {
            if let Some(wait) = &session.wait {
                used.insert(wait.first);
                used.extend(wait.reminder);
            }
        }
        let batched = self.batch.iter().flat_map(|batch| batch.items.iter());
        let packed = self.parcels.iter().flat_map(|parcel| parcel.items.iter());
        used.extend(batched.chain(packed).chain(self.held.iter()).map(|item| item.token));
        self.slots.retain(|token, slot| slot.written.is_none() || used.contains(token));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn error_words_are_the_listed_ones() {
        for error in [
            DeliveryError::Refused,
            DeliveryError::Http4xx,
            DeliveryError::Http5xx,
            DeliveryError::Timeout,
            DeliveryError::Unreachable,
            DeliveryError::Blocked,
            DeliveryError::Gone,
            DeliveryError::Failed,
        ] {
            assert_eq!(serde_json::to_value(error).unwrap(), error_word(error));
        }
    }

    #[test]
    fn an_alert_line_is_one_line_of_limited_length() {
        assert_eq!(
            one_line("  two\nlines\tand \u{1b}[31m more "),
            Some("two lines and [31m more".to_string())
        );
        assert_eq!(one_line(" \n "), None);
        assert_eq!(one_line(&"가".repeat(400)).unwrap().chars().count(), MAX_LINE_CHARS);
    }

    fn written(seq: u64, new: NewAlert) -> Alert {
        Alert {
            seq,
            at: new.at,
            kind: new.kind,
            wait_kind: new.wait_kind,
            id: new.id,
            host: new.host,
            name: new.name,
            title: new.title,
            msg: new.msg,
            turn: new.turn,
            reminder: new.reminder,
            after_restart: new.after_restart,
        }
    }

    /// The table of deliveries under way is private, and nothing outside
    /// shows whether a delivery that was called back left it: this is where
    /// that is looked at, through `recall` itself (so that no guard at a
    /// place that calls it is looked at twice).
    #[test]
    fn a_delivery_that_is_called_back_leaves_the_table_and_comes_out_of_work_before_anything_else() {
        let now = DateTime::<Utc>::MIN_UTC;
        let target = AlertTarget {
            target_id: "w".to_string(),
            kind: TargetKind::Webhook,
            value: "https://hooks.example.com/w".to_string(),
            kinds: [AlertKind::NeedsYou, AlertKind::Error].into_iter().collect(),
            has_key: false,
            added_at: now,
            added_by: "cli".to_string(),
            last_ok_at: None,
            last_error: None,
        };
        let mut decider = Decider::new("studio", AlertSettings::default());
        decider.set_targets(vec![target]);
        let blocked = |turn| SessionFacts {
            name: None,
            title: String::new(),
            state: SessionState::Blocked,
            wait_kind: Some(WaitKind::Permission),
            msg: String::new(),
            turn,
            standing: Standing::Watched,
            muted: false,
            told_by_screen: false,
        };
        let change = |id: &str| SessionChange {
            host: "studio".to_string(),
            id: id.to_string(),
            now: SessionNow::Running(blocked(1)),
            at_start: false,
        };
        decider.session_changed(change("t1"), now);
        let mut seq = 0;
        let mut send = None;
        for _ in 0..2 {
            for action in decider.work(now) {
                match action {
                    Action::Record { token, alert } => {
                        seq += 1;
                        decider.recorded(token, written(seq, alert));
                    }
                    Action::Send { send: handed, .. } => send = Some(handed),
                    other => panic!("unexpected {other:?}"),
                }
            }
        }
        let send = send.expect("the wait of t1 was handed out");
        assert_eq!(decider.flights.len(), 1);
        // Something else is due too, so that the order of the two shows.
        decider.session_changed(change("t2"), now);

        decider.recall(|key| key.1 == "t1");
        assert!(decider.flights.is_empty(), "{:?}", decider.flights);
        let actions = decider.work(now);
        assert!(
            matches!(actions.as_slice(), [Action::Recall { send: called }, Action::Record { .. }] if *called == send),
            "{actions:?}"
        );
        // Said once only.
        assert!(!decider.work(now).iter().any(|action| matches!(action, Action::Recall { .. })));
    }
}
