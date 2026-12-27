//! The service's own background jobs.
//!
//! - **sessions** (every `capture.holder_check_s` seconds, and once when the
//!   service starts): end the captured sessions that are not kept and whose
//!   holder process is gone, remove from the engine the records of ended
//!   captured sessions that nothing holds any more, and forget the hidden
//!   and mute marks of sessions that have ended (this round forgets a
//!   hidden mark only after it removed what the engine held of its session;
//!   the alert watcher usually forgets the mark before this round sees it).
//!   A hidden mark that is forgotten becomes an entry of the sessions that
//!   ended hidden, and that entry is what keeps the session out of outside
//!   view from then on. The round also writes into an entry when another
//!   session was made under its address, and, before it removes the record
//!   an ended captured window left behind, that the engine held that record
//!   until now.
//! - **retention** (once when the service starts, then every hour): delete
//!   history lines and ledger entries older than their retention, then say
//!   of which sessions that ended hidden the engine still holds something,
//!   and drop the entries of which nothing can be shown any more. (In a
//!   round that could not delete the old history no entry is dropped; what
//!   the engine holds is written down all the same.)
//! - **engine** (once before the service listens, then every few seconds):
//!   start the engine when it is down and the setting `engine_start` is
//!   `self`, on every shape of the service; with `external`, or nothing
//!   chosen, never start one. (A service whose person chooses by a line in
//!   the settings file says once, while the engine is down and nothing was
//!   chosen, where that line goes.) A start that failed is not tried again
//!   in every round: the wait grows from 5 seconds to 5 minutes
//!   ([`StartPace`]). That it failed stands as the last error until the
//!   engine answers again. Nothing here stops or restarts an engine.
//!
//! Each round is a plain function ([`tidy_sessions`], [`prune`],
//! [`drop_ended_hidden`], [`engine_round`]) so that it can be tested
//! without waiting for an interval.

use crate::health::Health;
use crate::job::{Job, Shutdown};
use crate::profile::Profile;
use std::collections::BTreeSet;
use std::io::Write;
use std::path::Path;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;
use tenawa_capture::{Holder, records_without_holder, sessions_without_holder};
use tenawa_core::engine::MIN_VERSION;
use tenawa_engine::{
    Engine, EngineConfig, EngineError, EngineExt, EngineStart, ListQuery, StartOutcome, Terminal,
    ensure_running,
};
use tenawa_session::{local_address, qualified_id};
use tenawa_store::chrono::{DateTime, SecondsFormat, TimeDelta, Utc};
use tenawa_store::{EndedHidden, Mark, Settings, Store, StoreError};
use tenawa_tools::{Clock, addresses_taken, held_by_engine, is_record_of};

/// How often the service looks whether the engine is still there.
pub const ENGINE_CHECK_EVERY: Duration = Duration::from_secs(5);
/// How long the service waits after a start of the engine failed before it
/// tries again; after each further failure twice as long.
pub const ENGINE_RETRY_FIRST: Duration = Duration::from_secs(5);
/// The longest the service waits between two tries to start the engine.
pub const ENGINE_RETRY_MOST: Duration = Duration::from_secs(300);
/// How long starting the engine may take.
pub const ENGINE_START_LIMIT: Duration = Duration::from_secs(20);
/// How often old history lines and ledger entries are deleted.
pub const RETENTION_EVERY: Duration = Duration::from_secs(3600);
/// The interval of the session round when the settings cannot be read.
const FALLBACK_SESSIONS_EVERY: Duration = Duration::from_secs(5);

/// How to upgrade an engine that is too old. tenawa says it and never does it.
pub use tenawa_core::engine::UPGRADE_HINT;

/// Where the service writes what it has to say (one line at a time). Every
/// line starts with the time it was written, so that the service log says
/// when a request was approved, a key issued or a session hidden.
#[derive(Clone)]
pub struct Log {
    out: Arc<Mutex<Box<dyn Write + Send>>>,
    clock: Arc<dyn Clock>,
}

impl Log {
    /// Lines go to `out`, each with the time `clock` says. (The clock is
    /// handed in by the entry point: nothing here reads the time by itself.)
    pub fn to(out: impl Write + Send + 'static, clock: Arc<dyn Clock>) -> Log {
        Log { out: Arc::new(Mutex::new(Box::new(out))), clock }
    }

    /// Write one line: the time (RFC 3339, UTC, to the second), the
    /// program's name, the text.
    pub fn line(&self, text: &str) {
        let at = self.clock.now().to_rfc3339_opts(SecondsFormat::Secs, true);
        let mut out = self.out.lock().unwrap_or_else(PoisonError::into_inner);
        let _ = writeln!(out, "{at} {}: {text}", tenawa_core::names::PROGRAM);
        let _ = out.flush();
    }
}

impl std::fmt::Debug for Log {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.debug_struct("Log").finish_non_exhaustive()
    }
}

/// When the service may try to start the engine, after tries that failed.
///
/// Every try runs a program (on Unix the person's login shell, on Windows the
/// engine program itself), so an engine that cannot be started is not tried in
/// every round: after a failed start the service
/// waits [`ENGINE_RETRY_FIRST`], after each further failure twice as long,
/// up to [`ENGINE_RETRY_MOST`]. The wait starts anew as soon as the engine
/// answers, or the setting `engine_start` changes. What went wrong is said
/// once for as long as the engine stays away, and is remembered here so
/// that it can be taken back when that time is over.
///
/// Shared by every copy of an [`Upkeep`]. The time is the one handed in.
#[derive(Debug, Clone, Default)]
pub struct StartPace(Arc<Mutex<Pace>>);

#[derive(Debug, Default)]
struct Pace {
    /// The setting the tries below were made under.
    setting: Option<EngineStart>,
    /// After a failed start: no try before this moment, and how long to
    /// wait after the next failure.
    wait: Option<(DateTime<Utc>, Duration)>,
    /// What was said about the engine staying away, and stands as a
    /// problem until it is taken back.
    said: Option<String>,
}

impl StartPace {
    fn pace(&self) -> std::sync::MutexGuard<'_, Pace> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The setting `engine_start` as it is now: when it changed, what
    /// failed under the old one does not count any more. Returns what was
    /// said under the old one, to be taken back.
    fn under(&self, setting: Option<EngineStart>) -> Option<String> {
        let mut pace = self.pace();
        if pace.setting == setting {
            return None;
        }
        std::mem::replace(&mut *pace, Pace { setting, ..Pace::default() }).said
    }

    /// Whether a start may be tried at `now`.
    fn due(&self, now: DateTime<Utc>) -> bool {
        self.pace().wait.is_none_or(|(not_before, _)| now >= not_before)
    }

    /// A start failed at `now`.
    fn failed(&self, now: DateTime<Utc>) {
        let mut pace = self.pace();
        let wait = pace.wait.map_or(ENGINE_RETRY_FIRST, |(_, next)| next);
        let not_before = TimeDelta::from_std(wait).ok().and_then(|wait| now.checked_add_signed(wait));
        let next = wait.saturating_mul(2).min(ENGINE_RETRY_MOST);
        pace.wait = Some((not_before.unwrap_or(DateTime::<Utc>::MAX_UTC), next));
    }

    /// The engine answers. Returns what was said while it stayed away, to
    /// be taken back.
    fn answered(&self) -> Option<String> {
        let mut pace = self.pace();
        pace.wait = None;
        pace.said.take()
    }

    /// `message` is what there is to say about the engine staying away
    /// now. Returns what was said before, since the engine last answered
    /// (`None`: nothing yet).
    fn said(&self, message: &str) -> Option<String> {
        self.pace().said.replace(message.to_string())
    }
}

/// What one job found wrong and said, for as long as it lasts: remembered
/// so that it is said once (however often it is found, and whatever else
/// is said in between) and can be taken back when it is over. Shared by
/// every copy of an [`Upkeep`].
#[derive(Debug, Clone, Default)]
pub struct Lasting(Arc<Mutex<Option<String>>>);

/// The failures the last round of one job found, by their words. A failure
/// a round finds again with the same words is not written to the log
/// again, whatever else was said in between (another failure of the same
/// round, something that lasts); one that comes back after a round without
/// it is. Shared by every copy of an [`Upkeep`].
#[derive(Debug, Clone, Default)]
pub struct FoundBefore(Arc<Mutex<BTreeSet<String>>>);

/// What the service says once, for as long as the engine stays away, when the engine is down and
/// nothing was chosen about who starts it, and the person chooses by a line in the settings file
/// ([`Profile::engine_choice_is_a_line_in_the_settings_file`]): where the line goes. Nothing else is said
/// of the file.
pub(crate) fn where_to_choose(settings_file: &Path) -> String {
    format!(
        "The engine is not running and nothing was chosen about starting it: tenawa starts the engine only when `engine_start` is set to `\"self\"` in the settings file {} (add the line `engine_start = \"self\"` if there is none; the line stands at the top of the file, before any `[section]`). Nothing was started.",
        settings_file.display()
    )
}

/// What the log says about an engine that was started by the service. `found_in` is the folder of
/// `PATH` that the engine program was found in, on the system where the program is found on `PATH`
/// (Windows); elsewhere the program is found by the login shell and the line says no more than that the
/// engine was started.
pub(crate) fn started_line(found_in: Option<&Path>) -> String {
    match found_in {
        None => "started the engine (engine_start is `self`)".to_string(),
        Some(folder) => format!(
            "started the engine (engine_start is `self`): `{}` was found in {} on PATH",
            tenawa_engine::WINDOWS_PROGRAM,
            folder.display()
        ),
    }
}

/// [`started_line`] for an engine that was found in the folder of the engine's installer and not on `PATH`
/// (Windows, decision 0121).
#[cfg(any(windows, test))]
pub(crate) fn started_from_the_installers_folder_line(folder: &Path) -> String {
    format!(
        "started the engine (engine_start is `self`): `{}` was not on PATH and was found in {}, the folder the engine's installer installs into",
        tenawa_engine::WINDOWS_PROGRAM,
        folder.display()
    )
}

/// The line about the start of an engine of Windows: where the program was found, by the search the start
/// itself makes (`PATH`, else the folder of the engine's installer).
#[cfg(any(windows, test))]
fn windows_started_line(
    env: &std::collections::BTreeMap<String, String>,
    is_full_path: impl Fn(&str) -> bool,
    is_file: impl Fn(&Path) -> bool,
) -> String {
    match tenawa_engine::find_on_path_by(env, tenawa_engine::WINDOWS_PROGRAM, &is_full_path, &is_file) {
        Some(program) => started_line(program.parent()),
        None => tenawa_engine::official_windows_engine(env, is_full_path, is_file)
            .and_then(|program| program.parent().map(started_from_the_installers_folder_line))
            .unwrap_or_else(|| started_line(None)),
    }
}

/// The line about the start of an engine with this configuration: where the program is looked for
/// (Windows), it says the folder it was found in.
#[cfg(windows)]
fn started_with(config: &EngineConfig) -> String {
    windows_started_line(&config.env, tenawa_engine::is_windows_absolute, |file| file.is_file())
}

#[cfg(not(windows))]
fn started_with(_config: &EngineConfig) -> String {
    started_line(None)
}

/// What the jobs work with.
#[derive(Clone)]
pub struct Upkeep {
    pub engine: Arc<dyn Engine>,
    /// Where the engine is and how it would be started.
    pub engine_config: EngineConfig,
    pub store: Store,
    /// This computer's host name.
    pub host: String,
    pub clock: Arc<dyn Clock>,
    pub health: Arc<Health>,
    pub log: Log,
    /// When the engine may be started next.
    pub starts: StartPace,
    /// What the session round said about not being able to keep the
    /// entries about sessions that ended hidden up to date.
    pub entries_trouble: Lasting,
    /// What the last session round found that it could not do.
    pub session_failures: FoundBefore,
    /// The shape of the service: whether a holder is ever judged gone, and what is said when the engine
    /// is down and nothing was chosen.
    pub profile: Profile,
}

impl Upkeep {
    /// Remember a problem, and say it once.
    fn problem(&self, message: String) {
        if self.health.problem(message.clone()) {
            self.log.line(&message);
        }
    }

    /// A start of the engine failed. That stands as the last error, with
    /// the time of this try, until the engine answers again (or starting
    /// it is not tenawa's part any more). It is written to the log once
    /// for as long as the engine stays away with the same words.
    fn start_failed(&self, message: String) {
        let before = self.starts.said(&message);
        if before.as_deref() != Some(message.as_str()) {
            self.take_back(before);
            self.log.line(&message);
        }
        self.health.standing_again(message);
    }

    /// What stood about a start of the engine that failed is over.
    fn take_back(&self, said: Option<String>) {
        if let Some(said) = said {
            self.health.resolved(&said);
        }
    }

    /// `found` is what a round found wrong with `lasting`'s matter just
    /// now, or `None` when nothing is. While it lasts it stands as the
    /// last error for `tenawa status`, with the time of this round and
    /// whatever else was said in between; it is written to the log once for
    /// as long as its words stay the same, and taken back when a round
    /// finds it over.
    fn lasting(&self, lasting: &Lasting, found: Option<String>) {
        let mut said = lasting.0.lock().unwrap_or_else(PoisonError::into_inner);
        if *said != found {
            self.take_back(said.take());
            if let Some(message) = &found {
                self.log.line(message);
            }
            said.clone_from(&found);
        }
        if let Some(message) = found {
            self.health.standing_again(message);
        }
    }

    /// What a round found that it could not do, one sentence each (none
    /// when all went well). Each is the last problem for `tenawa status`
    /// with the time of this round; it is written to the log only when the
    /// round before did not find it with the same words.
    fn found(&self, before: &FoundBefore, failures: Vec<String>) {
        let mut before = before.0.lock().unwrap_or_else(PoisonError::into_inner);
        for failure in &failures {
            self.health.problem(failure.clone());
            if !before.contains(failure) {
                self.log.line(failure);
            }
        }
        *before = failures.into_iter().collect();
    }

    fn settings(&self) -> Option<Settings> {
        match self.store.settings() {
            Ok(settings) => Some(settings),
            Err(error) => {
                self.problem(format!("The settings cannot be used: {error}."));
                None
            }
        }
    }

    /// One round of the session job.
    pub async fn sessions_round(&self) {
        let clock = self.clock.as_ref();
        let holder_alive = |holder: &Holder| self.profile.holder_alive(holder);
        match tidy_sessions(self.engine.as_ref(), &self.store, &self.host, clock, holder_alive).await {
            Ok(tidied) => {
                for session in &tidied.ended {
                    self.log.line(&format!("ended session {session}: nothing holds its window any more"));
                }
                self.lasting(&self.entries_trouble, tidied.entries_trouble);
                self.found(&self.session_failures, tidied.failures);
            }
            // An engine that is not there has no sessions to look after.
            // (Nothing was looked at: what the round before found is still
            // what was found last.)
            Err(TidyError::Engine(error)) if error.is_down() => {}
            Err(error) => {
                let failed = format!("Looking after the sessions failed: {error}.");
                self.found(&self.session_failures, vec![failed]);
            }
        }
    }

    /// One round of the retention job: the history and the ledger first,
    /// then, with the same moment, the entries about sessions that ended
    /// hidden. An entry is what keeps lines and alerts out of outside
    /// view: it goes after them, never before, and not at all in a round
    /// in which they could not be deleted.
    ///
    /// Such a round still writes down of which sessions the engine holds
    /// something: a call can be aimed at what it holds, and leave a line,
    /// whether the old history can be deleted or not, and an entry whose
    /// last such moment is not written down would count as older than that
    /// line once the rounds drop again.
    pub async fn retention_round(&self) {
        let now = self.clock.now();
        if let Err(error) = prune(&self.store, now) {
            self.problem(format!("Deleting old history failed: {error}."));
            // (What is wrong with this round has been said.)
            let _ = note_what_is_held(self.engine.as_ref(), &self.store, &self.host, now).await;
            return;
        }
        match drop_ended_hidden(self.engine.as_ref(), &self.store, &self.host, now).await {
            Ok(_) => {}
            // Nobody can say what the engine still holds: nothing is dropped.
            Err(TidyError::Engine(error)) if error.is_down() => {}
            Err(error) => {
                self.problem(format!("Dropping old entries of sessions that ended hidden failed: {error}."));
            }
        }
    }

    /// One round of the engine job: start it when that is tenawa's part, and
    /// say so when the engine that is there is too old.
    ///
    /// A start that failed is tried again only when its wait is over
    /// ([`StartPace`]); whether the engine answers is looked at in every
    /// round. That a start failed is the last error for as long as the
    /// engine stays away: the first round in which it answers takes that
    /// back.
    pub async fn engine_round(&self) {
        let Some(settings) = self.settings() else { return };
        let setting = settings.engine_start;
        self.take_back(self.starts.under(setting));
        let down = |hello: &Result<_, EngineError>| hello.as_ref().is_err_and(EngineError::is_down);
        let mut hello = self.engine.hello().await;
        // (The setting is checked again inside `engine_round` below, where the test of it is; the check here only
        // repeats it, so that nothing but the setting `self` ever reaches a start. It stays here because without it
        // the Unix path would ask the engine once more.)
        if down(&hello) && setting == Some(EngineStart::Own) && self.starts.due(self.clock.now()) {
            match engine_round(&self.engine_config, setting, ENGINE_START_LIMIT).await {
                Ok(started) => {
                    match started {
                        Some(StartOutcome::Started) => {
                            self.log.line(&started_with(&self.engine_config));
                        }
                        Some(StartOutcome::StartedFrom(program)) => self.log.line(&format!(
                            "started the engine (engine_start is `self`) from {}: the login shell did not find `{}`",
                            program.display(),
                            tenawa_core::engine::PROGRAM
                        )),
                        _ => {}
                    }
                    hello = self.engine.hello().await;
                }
                Err(error) => {
                    self.starts.failed(self.clock.now());
                    self.start_failed(format!("The engine could not be started: {error}."));
                    return;
                }
            }
        }
        // Where nothing asks the person who starts the engine, the service says once, for as long as the
        // engine is away and nothing is chosen, where the choice is made.
        if down(&hello) && setting.is_none() && self.profile.engine_choice_is_a_line_in_the_settings_file() {
            self.start_failed(where_to_choose(&self.store.settings_path()));
        }
        if !down(&hello) {
            self.take_back(self.starts.answered());
        }
        if let Err(EngineError::TooOld { version, .. }) = hello {
            self.problem(too_old_sentence(&version));
        }
    }

    /// The jobs, ready for the service to run.
    pub fn jobs(&self, shutdown: &Shutdown) -> Vec<Job> {
        let (sessions, mut stop) = (self.clone(), shutdown.clone());
        let sessions = Job::new("sessions", async move {
            loop {
                sessions.sessions_round().await;
                let every = sessions.store.settings().map_or(FALLBACK_SESSIONS_EVERY, |settings| {
                    Duration::from_secs(settings.capture.holder_check_s)
                });
                if !stop.pause(every).await {
                    return;
                }
            }
        });
        let (retention, mut stop) = (self.clone(), shutdown.clone());
        let retention = Job::new("retention", async move {
            loop {
                retention.retention_round().await;
                if !stop.pause(RETENTION_EVERY).await {
                    return;
                }
            }
        });
        // The first engine round ran before the service began to listen.
        let (engine, mut stop) = (self.clone(), shutdown.clone());
        let engine = Job::new("engine", async move {
            while stop.pause(ENGINE_CHECK_EVERY).await {
                if stop.stop(engine.engine_round()).await.is_none() {
                    return;
                }
            }
        });
        vec![sessions, retention, engine]
    }
}

/// What one session round did.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Tidied {
    /// The sessions that were ended because their holder is gone.
    pub ended: Vec<String>,
    /// The ended sessions whose record was removed from the engine.
    pub removed: Vec<String>,
    /// How many hidden and mute marks of ended sessions were forgotten.
    pub marks_forgotten: usize,
    /// What could not be done, one sentence each.
    pub failures: Vec<String>,
    /// Why the entries about sessions that ended hidden could not be
    /// brought up to date in this round, in one sentence that is the same
    /// for as long as the cause is; `None` when they are up to date.
    pub entries_trouble: Option<String>,
}

/// Why a round did nothing.
#[derive(Debug, thiserror::Error)]
pub enum TidyError {
    /// The engine did not say which sessions there are.
    #[error("{0}")]
    Engine(#[from] EngineError),
    /// One of tenawa's own files could not be used.
    #[error("{0}")]
    Store(#[from] StoreError),
}

/// One session round: end the captured sessions that are not kept and whose
/// holder is gone, remove the records of ended captured sessions that
/// nothing holds any more, then forget the marks of sessions that have
/// ended.
///
/// Nothing is ended, nothing is removed and no mark is forgotten unless the
/// engine itself said which sessions there are: when it cannot be asked, the
/// round does nothing.
///
/// The record of an ended session is of no use to anybody (an ended session
/// is in no list and nothing can be sent to it), and it still holds the
/// session's screen. The process that held a captured window removes it
/// when the session ends; what it left behind is removed here, best effort:
/// a record that cannot be removed now is tried again in the next round.
///
/// A mark is forgotten only when it was already there before the engine was
/// asked and its session is not among the running ones the engine then
/// named. A session that starts and is hidden while the round is under way
/// is in no list of this round: its mark is not touched.
///
/// This round forgets a hidden mark only once the engine holds nothing of
/// its session any more: the record of a session that ended hidden is
/// removed first, whatever kind of session it was, and when it cannot be
/// removed the mark stays. That is what this round does, not a promise
/// about the mark: the alert watcher forgets the mark of an ended session
/// as soon as it sees the end, which is usually before this round runs,
/// and this round then finds no mark and removes no record on its account
/// (only what an ended captured window left behind). What keeps such a
/// record (it holds the session's name, folder and screen) from outside
/// callers is the entry the mark became: every listing and the veil of
/// `engine_call` read it.
///
/// A mark is forgotten with the store's one operation for it
/// ([`Store::forget_ended_mark`]): a hidden mark becomes an entry of the
/// sessions that ended hidden, with the moment `clock` says when it is
/// forgotten (after the engine answered, so that nothing recorded about
/// the session while the round was under way is later than its end).
///
/// Where the engine lists another session under the address of one that
/// ended hidden, the round writes into the entry when that session was
/// made ([`addresses_taken`]): from then on what is recorded about the
/// address is the other session's. Every listing for a caller tries the
/// same and says nothing when it cannot; this round says so
/// ([`Tidied::entries_trouble`]), because until it is written down, what
/// is recorded about that other session stays out of outside view.
///
/// Before the round removes the record an ended captured window left
/// behind, it writes into the entry of a session that ended hidden that
/// the engine held that record until now ([`Store::note_held`]): a call
/// can have been aimed at the record up to this moment, the line it left
/// is kept from its own time, and the hourly retention round, which
/// otherwise writes that moment down, may not have looked since (the
/// service has just started, say). A record whose entry cannot be written
/// is left for the next round.
pub async fn tidy_sessions<E: Engine + ?Sized>(
    engine: &E,
    store: &Store,
    host: &str,
    clock: &dyn Clock,
    holder_alive: impl Fn(&Holder) -> bool,
) -> Result<Tidied, TidyError> {
    // Before the engine is asked: only these marks can be forgotten, and
    // only what stands under the address of one of these entries in the
    // list that follows is another session than the one that ended.
    let marks_before = marks_now(store);
    let ended_before = store.ended_hidden();
    let listed = engine.list(&ListQuery { all: true, ..ListQuery::default() }).await?;
    let mut tidied = Tidied::default();
    // What could not be read from or written into the entries in this
    // round: the first failure.
    let (ended, unread) = match ended_before {
        Ok(ended) => (ended, None),
        Err(error) => (Vec::new(), Some(error)),
    };
    let unnoted = note_taken(store, host, &ended, &listed, clock.now()).err();
    for session in sessions_without_holder(&listed, &holder_alive) {
        match engine.kill(&session).await {
            Ok(_) => tidied.ended.push(session),
            // It ended by itself meanwhile: that is what was wanted.
            Err(error) if error.is_finished() || error.is_not_found() => {}
            Err(error) => tidied.failures.push(format!("Session {session} could not be ended: {error}.")),
        }
    }
    // The ended sessions the engine still has a record of.
    let mut recorded: BTreeSet<String> = listed
        .iter()
        .filter(|session| session.is_finished())
        .map(|session| session.address.clone())
        .chain(tidied.ended.iter().cloned())
        .collect();
    let mut left_behind = records_without_holder(&listed, &holder_alive);
    // The sessions that ended hidden whose record is about to go: that the
    // engine held it until now is written down first. (Asked only when
    // there is one: the round runs every few seconds.)
    let entry_of = |address: &String| {
        let record = listed.iter().find(|record| &record.address == address)?;
        ended.iter().find(|ended| is_record_of(host, ended, record)).map(|ended| ended.session.clone())
    };
    let going: BTreeSet<String> = left_behind.iter().filter_map(entry_of).collect();
    let unstamped = if going.is_empty() { None } else { store.note_held(clock.now(), &going).err() };
    if unstamped.is_some() {
        left_behind.retain(|address| entry_of(address).is_none());
    }
    // The first of the three that failed, with what follows from it.
    let unread = unread.map(|error| (error, MORE_STAYS_OUT));
    let unnoted = unnoted.map(|error| (error, MORE_STAYS_OUT));
    let unstamped = unstamped.map(|error| (error, RECORD_STAYS));
    tidied.entries_trouble = unread.or(unnoted).or(unstamped).map(|(error, what_follows)| {
        format!(
            "What is kept about the sessions that ended hidden could not be brought up to date ({}): \
             {what_follows}",
            same_words(&error)
        )
    });
    for session in left_behind.into_iter().chain(tidied.ended.clone()) {
        if remove_record(engine, &session).await.is_ok() {
            recorded.remove(&session);
            tidied.removed.push(session);
        }
    }
    // What ended hidden stays hidden until nothing of it is left.
    let mut still_hidden = Vec::new();
    let hidden_before = marks_before.iter().flatten().filter(|(mark, _)| *mark == Mark::Hidden);
    for marked in hidden_before.flat_map(|(_, sessions)| sessions) {
        let session = local_address(host, marked);
        if !recorded.contains(session) {
            continue;
        }
        match remove_record(engine, session).await {
            Ok(()) => {
                recorded.remove(session);
                tidied.removed.push(session.to_string());
            }
            Err(error) => {
                still_hidden.push(marked.clone());
                tidied.failures.push(format!(
                    "The record of the hidden session {session} could not be removed from the engine \
                     ({error}); the session stays hidden until it is."
                ));
            }
        }
    }
    // A mark may be kept under either spelling of the session's id.
    let running: Vec<String> = listed
        .iter()
        .filter(|session| !session.is_finished() && !tidied.ended.contains(&session.address))
        .flat_map(|session| [session.address.clone(), qualified_id(host, &session.address)])
        .chain(still_hidden)
        .collect();
    match marks_before.and_then(|marks| forget_ended(store, &marks, &running, clock.now())) {
        Ok(forgotten) => tidied.marks_forgotten = forgotten,
        Err(error) => {
            let why = same_words(&error);
            tidied.failures.push(format!("The marks of ended sessions could not be forgotten: {why}."))
        }
    }
    Ok(tidied)
}

/// Remove the record of an ended session from the engine. A record that is
/// not there any more is what was wanted.
async fn remove_record<E: Engine + ?Sized>(engine: &E, session: &str) -> Result<(), EngineError> {
    match engine.remove(session).await {
        Ok(_) => Ok(()),
        Err(error) if error.is_not_found() => Ok(()),
        Err(error) => Err(error),
    }
}

/// What follows while the entries about sessions that ended hidden cannot
/// be read (a connection is shown nothing that could be about one), or a
/// taken address cannot be written into one (what is recorded about the
/// later session under that address stays out).
const MORE_STAYS_OUT: &str = "until it can, more stays out of outside view than has to.";
/// What follows while the moment before a removal cannot be written into
/// an entry: nothing more is hidden, the record an ended window left
/// behind just stays where it is.
const RECORD_STAYS: &str =
    "until it can, the record the engine still holds of such a session is not removed.";

/// Why a file of the store could not be used, in words that are the same
/// every time it fails in the same way: what lasts is said once for as
/// long as its words stay the same ([`Upkeep::lasting`]), and the name of
/// the file the store writes through carries a number that grows with
/// every try.
fn same_words(error: &StoreError) -> String {
    match error {
        StoreError::Io { source, .. } => source.to_string(),
        other => other.to_string(),
    }
}

/// Write into the entries `ended` under whose address `listed` holds
/// another session when that session was made.
fn note_taken(
    store: &Store,
    host: &str,
    ended: &[EndedHidden],
    listed: &[Terminal],
    now: DateTime<Utc>,
) -> Result<(), StoreError> {
    for (session, taken_at) in addresses_taken(host, ended, listed, now) {
        store.note_address_taken(&session, taken_at)?;
    }
    Ok(())
}

/// The marks as the store holds them now.
fn marks_now(store: &Store) -> Result<Vec<(Mark, BTreeSet<String>)>, StoreError> {
    [Mark::Hidden, Mark::Muted].into_iter().map(|mark| Ok((mark, store.marked(mark)?))).collect()
}

/// Forget those of `marks` whose session is not in `running` (the
/// sessions that run, and the marks that have to stay for another reason):
/// their sessions ended, at `now` at the latest. Returns how many were
/// forgotten. Marks that are not in `marks` are never touched.
fn forget_ended(
    store: &Store,
    marks: &[(Mark, BTreeSet<String>)],
    running: &[String],
    now: DateTime<Utc>,
) -> Result<usize, StoreError> {
    let mut forgotten = 0;
    for (mark, sessions) in marks {
        for session in sessions.iter().filter(|session| !running.contains(session)) {
            forgotten += usize::from(store.forget_ended_mark(*mark, session, now)?);
        }
    }
    Ok(forgotten)
}

/// One round over the entries about sessions that ended hidden: say of
/// which of them the engine still holds something, and drop the ones of
/// which nothing can be shown any more ([`Store::prune_ended_hidden`]).
/// Returns how many were dropped.
///
/// The engine holds something of a session while it lists the session's
/// finished record, or a session that names its address as its parent
/// ([`held_by_engine`]). The record keeps the session's name, its folder
/// and its screen, a call can still be aimed at it (and leaves a line in
/// the history), and the entry is what keeps all of that from outside
/// callers: while the engine holds something the entry stays, however old,
/// and afterwards for as long as a line written until then is kept.
///
/// When the engine cannot be asked, nobody can say what it holds: it may
/// hold something of every one of them. Nothing is dropped then, and the
/// error is handed back. (With no entry at all the engine is not asked.)
pub async fn drop_ended_hidden<E: Engine + ?Sized>(
    engine: &E,
    store: &Store,
    host: &str,
    now: DateTime<Utc>,
) -> Result<usize, TidyError> {
    let ended = store.ended_hidden()?;
    if ended.is_empty() {
        return Ok(0);
    }
    match engine.list(&ListQuery { all: true, ..ListQuery::default() }).await {
        Ok(listed) => Ok(store.prune_ended_hidden(now, &held_by_engine(host, &ended, &listed))?),
        Err(error) => {
            let all = ended.into_iter().map(|ended| ended.session).collect();
            store.prune_ended_hidden(now, &all)?;
            Err(error.into())
        }
    }
}

/// Write into the entries about sessions that ended hidden of which of
/// them the engine still holds something ([`held_by_engine`]; all of them
/// when it cannot be asked, and its error is handed back), and drop none:
/// what a round does that may not drop ([`Store::note_held`]).
pub async fn note_what_is_held<E: Engine + ?Sized>(
    engine: &E,
    store: &Store,
    host: &str,
    now: DateTime<Utc>,
) -> Result<(), TidyError> {
    let ended = store.ended_hidden()?;
    if ended.is_empty() {
        return Ok(());
    }
    let asked = engine.list(&ListQuery { all: true, ..ListQuery::default() }).await;
    let held = match &asked {
        Ok(listed) => held_by_engine(host, &ended, listed),
        Err(_) => ended.iter().map(|ended| ended.session.clone()).collect(),
    };
    store.note_held(now, &held)?;
    Ok(asked.map(|_| ())?)
}

/// Delete history lines and ledger entries older than the retention the
/// settings give. Returns how many of each were deleted.
pub fn prune(store: &Store, now: DateTime<Utc>) -> Result<(usize, usize), StoreError> {
    let settings = store.settings()?;
    let history = store.prune_history(now, settings.history.retention_days)?;
    let alerts = store.prune_alerts(now, settings.alerts.retention_days)?;
    Ok((history, alerts))
}

/// Start the engine when it is down and `setting` is `self`. With
/// `external`, or with nothing chosen, nothing is started and the answer is
/// `None`: the engine is somebody else's to start.
pub async fn engine_round(
    config: &EngineConfig,
    setting: Option<EngineStart>,
    limit: Duration,
) -> Result<Option<StartOutcome>, EngineError> {
    if setting != Some(EngineStart::Own) {
        return Ok(None);
    }
    let own = EngineConfig { start: EngineStart::Own, ..config.clone() };
    ensure_running(&own, limit).await.map(Some)
}

/// What to say about an engine that is too old.
pub fn too_old_sentence(version: &str) -> String {
    format!("The engine is version {version}; tenawa needs {MIN_VERSION} or newer. {UPGRADE_HINT}")
}

/// The line for an engine found in the installer's folder. (Above `tests`, whose number is pinned to the Windows
/// job.)
#[cfg(test)]
mod installers_folder_line {
    use super::*;
    use std::path::PathBuf;

    #[test]
    fn an_engine_that_is_not_on_path_is_not_said_to_be_found_there() {
        let line = started_from_the_installers_folder_line(Path::new("a-folder"));
        assert_eq!(
            line,
            "started the engine (engine_start is `self`): `herdr-core.exe` was not on PATH and was found in a-folder, the folder the engine's installer installs into"
        );
        assert!(!line.ends_with("on PATH"));
    }

    #[test]
    fn the_line_says_where_the_search_found_the_program() {
        let env: std::collections::BTreeMap<String, String> =
            [("PATH", "/tools/"), ("LOCALAPPDATA", "/local")]
                .map(|(name, value)| (name.to_string(), value.to_string()))
                .into();
        let full = |entry: &str| entry.starts_with('/');
        let official = tenawa_core::engine::windows_install_dir(Path::new("/local")).join("herdr-core.exe");
        let on_path = PathBuf::from("/tools/herdr-core.exe");
        let both = windows_started_line(&env, full, |file| file == on_path || file == official);
        assert_eq!(both, started_line(Some(Path::new("/tools"))));
        let installed = windows_started_line(&env, full, |file| file == official);
        assert_eq!(installed, started_from_the_installers_folder_line(official.parent().unwrap()));
        assert_eq!(windows_started_line(&env, full, |_| false), started_line(None));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::path::PathBuf;
    use tenawa_core::names::Dirs;
    use tenawa_engine::fake::FakeEngine;
    use tenawa_store::{AlertKind, HistoryEntry, HistoryQuery, NewAlert};
    use tenawa_testkit::refuse::no_new_files;

    #[test]
    fn every_line_of_the_log_starts_with_the_time_the_clock_says() {
        #[derive(Clone, Default)]
        struct Kept(Arc<Mutex<Vec<u8>>>);
        impl Write for Kept {
            fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
                self.0.lock().unwrap().extend_from_slice(bytes);
                Ok(bytes.len())
            }
            fn flush(&mut self) -> std::io::Result<()> {
                Ok(())
            }
        }
        let at = |time: &str| DateTime::parse_from_rfc3339(time).unwrap().with_timezone(&Utc);
        let clock = Arc::new(tenawa_tools::ManualClock::new(at("2026-03-01T10:00:05.750Z")));
        let kept = Kept::default();
        let log = Log::to(kept.clone(), clock.clone());
        log.line("request 4821 was approved");
        // Later, and the clock was given the moment in another time zone: the line says it in UTC.
        clock.set(at("2026-03-01T19:30:00+09:00"));
        log.clone().line("a session is hidden now");
        assert_eq!(
            String::from_utf8(kept.0.lock().unwrap().clone()).unwrap(),
            "2026-03-01T10:00:05Z tenawa: request 4821 was approved\n\
             2026-03-01T10:30:00Z tenawa: a session is hidden now\n"
        );
    }

    /// A scratch store, deleted when the test ends.
    struct Scratch(PathBuf);

    impl Scratch {
        fn new(name: &str) -> (Scratch, Store) {
            let root = std::env::temp_dir().join(format!("tenawa-upkeep-{}-{name}", std::process::id()));
            let _ = std::fs::remove_dir_all(&root);
            let store = Store::open(&Dirs { config: root.join("config"), data: root.join("data") }).unwrap();
            (Scratch(root), store)
        }
    }

    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn captured(engine: &FakeEngine, holder: u32, kept: bool) -> String {
        let mut labels = json!({"tenawa.origin": "captured", "tenawa.holder": holder.to_string()});
        if kept {
            labels["tenawa.kept"] = json!("true");
        }
        engine.add_terminal(json!({"labels": labels}))
    }

    fn marked(store: &Store, mark: Mark) -> BTreeSet<String> {
        store.marked(mark).unwrap()
    }

    /// A clock that stands at noon.
    /// What this system says when making a file is refused.
    fn refused_in_words() -> std::io::Error {
        std::io::Error::from_raw_os_error(if cfg!(windows) { 5 } else { 13 })
    }

    fn noon() -> tenawa_tools::ManualClock {
        tenawa_tools::ManualClock::new(at("2026-03-01T12:00:00Z"))
    }

    /// The sessions that ended hidden as the store keeps them: `(id, end)`.
    fn ended_hidden(store: &Store) -> Vec<(String, DateTime<Utc>)> {
        let ended = store.ended_hidden().unwrap();
        ended.into_iter().map(|ended| (ended.session, ended.ended_at)).collect()
    }

    #[tokio::test]
    async fn a_session_whose_holder_is_gone_is_ended_unless_it_is_kept() {
        let (_scratch, store) = Scratch::new("holders");
        let engine = FakeEngine::new();
        let orphan = captured(&engine, 100, false);
        let kept = captured(&engine, 100, true);
        let held = captured(&engine, 200, false);
        let plain = engine.add_terminal(json!({}));

        let tidied =
            tidy_sessions(&engine, &store, "box", &noon(), |holder| holder.pid != 100).await.unwrap();
        assert_eq!(tidied.ended, std::slice::from_ref(&orphan));
        assert!(tidied.failures.is_empty(), "{:?}", tidied.failures);
        assert_eq!(engine.calls_of("terminal.kill"), [json!({"terminal": orphan})]);
        let state = |address: &str| engine.record(address).unwrap()["state"].clone();
        for alive in [&kept, &held, &plain] {
            assert_eq!(state(alive), "live", "{alive}");
        }
    }

    #[tokio::test]
    async fn a_session_ended_in_this_round_leaves_no_record_in_the_engine() {
        let (_scratch, store) = Scratch::new("ended-record");
        let engine = FakeEngine::new();
        let orphan = captured(&engine, 100, false);
        let tidied = tidy_sessions(&engine, &store, "box", &noon(), |_| false).await.unwrap();
        assert_eq!((&tidied.ended, &tidied.removed), (&vec![orphan.clone()], &vec![orphan.clone()]));
        assert_eq!(engine.record(&orphan), None);
    }

    #[tokio::test]
    async fn the_record_an_ended_captured_session_left_behind_goes_once_nothing_holds_it() {
        let (_scratch, store) = Scratch::new("left-behind");
        let engine = FakeEngine::new();
        // Ended before this round; the holder of the first is gone (it could
        // not remove the record), the holder of the second is still there
        // (it reads what its session ended with, and removes the record itself).
        let left = captured(&engine, 100, false);
        let held = captured(&engine, 200, false);
        // Not a captured window: its record is nobody's to remove here.
        let opened = engine.add_terminal(json!({"labels": {"tenawa.origin": "opened"}}));
        for ended in [&left, &held, &opened] {
            engine.finish(ended, 0);
        }
        let tidied =
            tidy_sessions(&engine, &store, "box", &noon(), |holder| holder.pid != 100).await.unwrap();
        assert_eq!(tidied.removed, std::slice::from_ref(&left));
        assert!(tidied.ended.is_empty() && tidied.failures.is_empty(), "{tidied:?}");
        assert_eq!(engine.record(&left), None);
        for kept in [&held, &opened] {
            assert_eq!(engine.record(kept).unwrap()["state"], "finished", "{kept}");
        }

        // A record that cannot be removed now is tried again in the next round, without a word.
        let again = captured(&engine, 100, false);
        engine.finish(&again, 0);
        engine.fail_next("terminal.rm", EngineError::Protocol("garbled".to_string()));
        let tidied =
            tidy_sessions(&engine, &store, "box", &noon(), |holder| holder.pid != 100).await.unwrap();
        assert!(tidied.removed.is_empty() && tidied.failures.is_empty(), "{tidied:?}");
        let tidied =
            tidy_sessions(&engine, &store, "box", &noon(), |holder| holder.pid != 100).await.unwrap();
        assert_eq!(tidied.removed, std::slice::from_ref(&again));
    }

    /// The record of an ended session still holds its screen. This round
    /// removes it before it forgets the hidden mark, and a record it cannot
    /// remove keeps the mark.
    #[tokio::test]
    async fn a_session_that_ended_hidden_stays_hidden_until_its_record_is_gone() {
        let (_scratch, store) = Scratch::new("hidden-record");
        let engine = FakeEngine::new();
        // Any kind of session: this one was not a captured window.
        let private = engine.add_terminal(json!({"labels": {"tenawa.origin": "opened"}}));
        engine.finish(&private, 0);
        store.set_mark(Mark::Hidden, &format!("box/{private}")).unwrap();

        // The engine does not remove the record: the mark stays, and it is said.
        engine.fail_next("terminal.rm", EngineError::Protocol("garbled".to_string()));
        let tidied = tidy_sessions(&engine, &store, "box", &noon(), |_| true).await.unwrap();
        assert_eq!((tidied.marks_forgotten, tidied.removed.len()), (0, 0));
        assert_eq!(marked(&store, Mark::Hidden), BTreeSet::from([format!("box/{private}")]));
        assert_eq!(tidied.failures.len(), 1, "{:?}", tidied.failures);
        assert!(
            tidied.failures[0].contains(&private) && tidied.failures[0].contains("stays hidden"),
            "{:?}",
            tidied.failures
        );
        assert!(engine.record(&private).is_some());

        // The next round removes the record, and only then forgets the mark.
        let tidied = tidy_sessions(&engine, &store, "box", &noon(), |_| true).await.unwrap();
        assert_eq!((tidied.marks_forgotten, &tidied.removed), (1, &vec![private.clone()]));
        assert!(tidied.failures.is_empty(), "{:?}", tidied.failures);
        assert_eq!(engine.record(&private), None);
        assert!(marked(&store, Mark::Hidden).is_empty());
    }

    #[tokio::test]
    async fn marks_of_ended_sessions_are_forgotten_and_the_others_stay() {
        let (_scratch, store) = Scratch::new("marks");
        let engine = FakeEngine::new();
        let running = engine.add_terminal(json!({}));
        let ended = engine.add_terminal(json!({}));
        let ended_muted = engine.add_terminal(json!({}));
        engine.finish(&ended, 0);
        engine.finish(&ended_muted, 0);
        store.set_mark(Mark::Hidden, &running).unwrap();
        store.set_mark(Mark::Muted, &format!("box/{running}")).unwrap();
        store.set_mark(Mark::Hidden, &ended).unwrap();
        store.set_mark(Mark::Muted, &ended_muted).unwrap();
        store.set_mark(Mark::Muted, "t999").unwrap();

        let tidied = tidy_sessions(&engine, &store, "box", &noon(), |_| true).await.unwrap();
        assert_eq!(tidied.marks_forgotten, 3);
        assert!(tidied.failures.is_empty(), "{:?}", tidied.failures);
        assert_eq!(marked(&store, Mark::Hidden), BTreeSet::from([running.clone()]));
        assert_eq!(marked(&store, Mark::Muted), BTreeSet::from([format!("box/{running}")]));
        // Of what ended, only what was hidden had to go from the engine
        // first; nothing is asked about a session that runs, or about one
        // the engine has no record of.
        assert_eq!(engine.calls_of("terminal.rm"), [json!({"terminal": ended})]);
        assert_eq!(engine.record(&ended_muted).unwrap()["state"], "finished");
    }

    #[tokio::test]
    async fn the_hidden_mark_of_an_ended_session_becomes_an_entry_of_the_sessions_that_ended_hidden() {
        let (_scratch, store) = Scratch::new("ended-entry");
        let engine = FakeEngine::new();
        let running = engine.add_terminal(json!({}));
        let ended = engine.add_terminal(json!({}));
        let muted = engine.add_terminal(json!({}));
        engine.finish(&ended, 0);
        engine.finish(&muted, 0);
        store.set_mark(Mark::Hidden, &running).unwrap();
        // (Kept under the other spelling a mark may have.)
        store.set_mark(Mark::Hidden, &format!("box/{ended}")).unwrap();
        store.set_mark(Mark::Muted, &muted).unwrap();

        let tidied = tidy_sessions(&engine, &store, "box", &noon(), |_| true).await.unwrap();
        assert_eq!(tidied.marks_forgotten, 2);
        assert_eq!(marked(&store, Mark::Hidden), BTreeSet::from([running]), "the mark itself goes");
        // The hidden one, with the moment its mark was forgotten; the muted one left nothing.
        let entry = (format!("box/{ended}"), at("2026-03-01T12:00:00Z"));
        assert_eq!(ended_hidden(&store), std::slice::from_ref(&entry));
        // A later round has nothing to add.
        let later = tenawa_tools::ManualClock::new(at("2026-03-01T13:00:00Z"));
        let tidied = tidy_sessions(&engine, &store, "box", &later, |_| true).await.unwrap();
        assert_eq!((tidied.marks_forgotten, ended_hidden(&store)), (0, vec![entry]));
    }

    /// The in-memory engine, taking its time: ten seconds pass on the
    /// clock while it says which sessions there are.
    struct TakesItsTimeToList {
        fake: FakeEngine,
        clock: Arc<tenawa_tools::ManualClock>,
    }

    impl Engine for TakesItsTimeToList {
        fn call<'a>(
            &'a self,
            method: &'a str,
            params: serde_json::Value,
            timeout: Option<Duration>,
        ) -> tenawa_engine::BoxFuture<'a, Result<serde_json::Value, EngineError>> {
            Box::pin(async move {
                let answer = self.fake.call(method, params, timeout).await;
                if method == "terminal.list" {
                    self.clock.advance(Duration::from_secs(10));
                }
                answer
            })
        }

        fn subscribe(&self, options: tenawa_engine::SubscribeOptions) -> tenawa_engine::ChangeStream {
            self.fake.subscribe(options)
        }

        fn attach(
            &self,
            request: tenawa_engine::AttachRequest,
        ) -> tenawa_engine::BoxFuture<'_, Result<tenawa_engine::Attachment, EngineError>> {
            self.fake.attach(request)
        }
    }

    /// What is recorded about a session while the round is under way must
    /// not be later than the end that is written down.
    #[tokio::test]
    async fn the_end_that_is_written_down_is_the_moment_the_engine_had_answered() {
        let (_scratch, store) = Scratch::new("ended-moment");
        let fake = FakeEngine::new();
        let ended = fake.add_terminal(json!({}));
        fake.finish(&ended, 0);
        store.set_mark(Mark::Hidden, &ended).unwrap();
        let clock = Arc::new(noon());
        let engine = TakesItsTimeToList { fake, clock: clock.clone() };
        tidy_sessions(&engine, &store, "box", clock.as_ref(), |_| true).await.unwrap();
        assert_eq!(ended_hidden(&store), [(ended, at("2026-03-01T12:00:10Z"))]);
    }

    /// The ids of the entries about sessions that ended hidden.
    fn entries(store: &Store) -> Vec<String> {
        ended_hidden(store).into_iter().map(|(session, _)| session).collect()
    }

    /// The last round that found something of `session` in the engine.
    fn held_at(store: &Store, session: &str) -> Option<DateTime<Utc>> {
        store.ended_hidden().unwrap().into_iter().find(|ended| ended.session == session).unwrap().held_at
    }

    fn end_hidden(store: &Store, session: &str, end: &str) {
        store.set_mark(Mark::Hidden, session).unwrap();
        store.forget_ended_mark(Mark::Hidden, session, at(end)).unwrap();
    }

    #[tokio::test]
    async fn an_old_entry_is_dropped_once_the_engine_holds_nothing_of_its_session() {
        let (_scratch, store) = Scratch::new("drop-entries");
        let engine = FakeEngine::new();
        let now = at("2026-03-01T12:00:00Z");
        // With no entry at all the engine is not even asked.
        assert_eq!(drop_ended_hidden(&engine, &store, "box", now).await.unwrap(), 0);
        assert!(engine.calls_of("terminal.list").is_empty());

        // Three sessions ended hidden two months ago: the engine still
        // holds the record of the first, nothing of the second, and under
        // the address of the third another session runs.
        let held = engine.add_terminal(json!({}));
        engine.finish(&held, 0);
        let taken = engine.add_terminal(json!({}));
        for session in [format!("box/{held}"), "t900".to_string(), taken.clone()] {
            end_hidden(&store, &session, "2026-01-01T12:00:00Z");
        }
        // And one ended hidden yesterday, of which the engine holds nothing.
        end_hidden(&store, "t901", "2026-02-28T12:00:00Z");

        assert_eq!(drop_ended_hidden(&engine, &store, "box", now).await.unwrap(), 2);
        assert_eq!(entries(&store), [format!("box/{held}"), "t901".to_string()]);
        assert_eq!(held_at(&store, &format!("box/{held}")), Some(now), "the round says what it found");
        assert_eq!(held_at(&store, "t901"), None);

        // The record goes from the engine. A call may have been aimed at it
        // until this round, and its line is kept 30 days: the entry goes a
        // day after that, not now.
        engine.remove(&held).await.unwrap();
        assert_eq!(drop_ended_hidden(&engine, &store, "box", now).await.unwrap(), 0);
        let later = at("2026-04-01T12:00:00Z");
        assert_eq!(
            drop_ended_hidden(&engine, &store, "box", later).await.unwrap(),
            1,
            "the one of yesterday"
        );
        assert_eq!(entries(&store), [format!("box/{held}")]);
        let later = at("2026-04-01T12:00:01Z");
        assert_eq!(drop_ended_hidden(&engine, &store, "box", later).await.unwrap(), 1);
        assert!(entries(&store).is_empty());
    }

    /// While the engine cannot be asked, it may hold something of every
    /// session that ended hidden: no entry is dropped, and none counts as
    /// older for it afterwards.
    #[tokio::test]
    async fn an_entry_is_not_dropped_and_grows_no_older_while_the_engine_cannot_be_asked() {
        let (_scratch, store) = Scratch::new("drop-entries-down");
        let engine = FakeEngine::new();
        end_hidden(&store, "t900", "2026-01-01T12:00:00Z");
        let now = at("2026-03-01T12:00:00Z");
        engine.set_down(true);
        let outcome = drop_ended_hidden(&engine, &store, "box", now).await;
        assert!(matches!(&outcome, Err(TidyError::Engine(error)) if error.is_down()), "{outcome:?}");
        assert_eq!(entries(&store), ["t900"], "nothing is dropped");
        assert_eq!(held_at(&store, "t900"), Some(now));

        // The engine answers again, and holds nothing of the session.
        engine.set_down(false);
        for (later, dropped) in
            [("2026-03-01T13:00:00Z", 0), ("2026-04-01T12:00:00Z", 0), ("2026-04-01T12:00:01Z", 1)]
        {
            assert_eq!(
                drop_ended_hidden(&engine, &store, "box", at(later)).await.unwrap(),
                dropped,
                "{later}"
            );
        }
    }

    /// The engine names the address of a session that ended hidden as the
    /// parent of a session it started for as long as it lists that one:
    /// the entry is what keeps the address from outside callers.
    #[tokio::test]
    async fn an_entry_stays_while_a_session_names_its_address_as_its_parent() {
        let (_scratch, store) = Scratch::new("drop-entries-child");
        let engine = FakeEngine::new();
        // (The entry is kept under the other spelling an id may have.)
        end_hidden(&store, "box/t900", "2026-01-01T12:00:00Z");
        end_hidden(&store, "t901", "2026-01-01T12:00:00Z");
        let child = engine.add_terminal(json!({"parent": "t900"}));
        let now = at("2026-03-01T12:00:00Z");
        assert_eq!(drop_ended_hidden(&engine, &store, "box", now).await.unwrap(), 1);
        assert_eq!(entries(&store), ["box/t900"]);
        assert_eq!(held_at(&store, "box/t900"), Some(now));
        // The child ends and its record goes: so does the entry, in its time.
        engine.finish(&child, 0);
        engine.remove(&child).await.unwrap();
        assert_eq!(drop_ended_hidden(&engine, &store, "box", at("2026-04-01T12:00:00Z")).await.unwrap(), 0);
        assert_eq!(drop_ended_hidden(&engine, &store, "box", at("2026-04-01T12:00:01Z")).await.unwrap(), 1);
    }

    #[tokio::test]
    async fn the_round_writes_down_when_another_session_was_made_under_the_address_of_one_that_ended_hidden()
    {
        let (_scratch, store) = Scratch::new("address-taken");
        let engine = FakeEngine::new();
        // The record the engine still holds of the session is not another session.
        let ended = engine.add_terminal(json!({"labels": {"tenawa.origin": "opened"}}));
        engine.finish(&ended, 0);
        end_hidden(&store, &ended, "2026-03-01T10:00:00Z");
        let taken_at = |store: &Store| store.ended_hidden().unwrap()[0].taken_at;
        let tidied = tidy_sessions(&engine, &store, "box", &noon(), |_| true).await.unwrap();
        assert!(tidied.failures.is_empty(), "{:?}", tidied.failures);
        assert_eq!(taken_at(&store), None);

        // The engine's state was wiped: another session runs under the
        // address. The engine says when it was made.
        engine.remove(&ended).await.unwrap();
        let made = at("2026-03-01T11:30:00Z");
        let record = json!({"address": ended, "created_ms": made.timestamp_millis()});
        assert_eq!(engine.add_terminal(record), ended);
        let tidied = tidy_sessions(&engine, &store, "box", &noon(), |_| true).await.unwrap();
        assert!(tidied.failures.is_empty(), "{:?}", tidied.failures);
        assert_eq!(taken_at(&store), Some(made));
    }

    /// Until it is written down that an address is another session's, what
    /// is recorded about that session stays out of outside view: a round
    /// that cannot write it says so.
    #[tokio::test]
    async fn the_round_says_so_when_it_cannot_write_down_that_an_address_was_taken() {
        let (_scratch, store) = Scratch::new("address-taken-unwritten");
        let engine = FakeEngine::new();
        end_hidden(&store, "t1", "2026-03-01T10:00:00Z");
        assert_eq!(engine.add_terminal(json!({})), "t1");

        // Nothing can be written into the data folder.
        let refusing = no_new_files(store.data_dir()).unwrap();
        let tidied = tidy_sessions(&engine, &store, "box", &noon(), |_| true).await;
        drop(refusing);
        let tidied = tidied.unwrap();
        assert!(tidied.failures.is_empty(), "{:?}", tidied.failures);
        let trouble = tidied.entries_trouble.unwrap_or_default();
        assert_eq!(
            trouble,
            format!(
                "What is kept about the sessions that ended hidden could not be brought up to date \
                 ({}): until it can, more stays out of outside view than has to.",
                refused_in_words()
            )
        );
        assert_eq!(store.ended_hidden().unwrap()[0].taken_at, None);

        // It can be written again: the next round does, and has nothing to say.
        let tidied = tidy_sessions(&engine, &store, "box", &noon(), |_| true).await.unwrap();
        assert_eq!((tidied.failures.len(), &tidied.entries_trouble), (0, &None));
        assert_eq!(store.ended_hidden().unwrap()[0].taken_at, Some(at("2026-03-01T12:00:00Z")));
    }

    #[tokio::test]
    async fn a_session_ended_in_this_round_loses_its_marks_in_this_round() {
        let (_scratch, store) = Scratch::new("ended-now");
        let engine = FakeEngine::new();
        let orphan = captured(&engine, 100, false);
        store.set_mark(Mark::Hidden, &orphan).unwrap();
        let tidied = tidy_sessions(&engine, &store, "box", &noon(), |_| false).await.unwrap();
        assert_eq!((tidied.ended.len(), tidied.marks_forgotten), (1, 1));
        assert!(marked(&store, Mark::Hidden).is_empty());
    }

    #[tokio::test]
    async fn a_mark_set_after_the_engine_was_asked_is_not_forgotten() {
        let (_scratch, store) = Scratch::new("late-mark");
        let engine = FakeEngine::new();
        captured(&engine, 100, false);
        let gone = engine.add_terminal(json!({}));
        engine.finish(&gone, 0);
        store.set_mark(Mark::Hidden, &gone).unwrap();
        // While the round is under way (the engine has said which sessions
        // there are, the marks are not forgotten yet) a session starts and
        // is hidden and muted at once. The list cannot know it.
        let late = std::cell::RefCell::new(Vec::new());
        let tidied = tidy_sessions(&engine, &store, "box", &noon(), |_| {
            let started = engine.add_terminal(json!({}));
            store.set_mark(Mark::Hidden, &started).unwrap();
            store.set_mark(Mark::Muted, &format!("box/{started}")).unwrap();
            late.borrow_mut().push(started);
            true
        })
        .await
        .unwrap();
        let late = late.into_inner();
        assert_eq!(late.len(), 1, "the round asked about the one holder");
        assert_eq!(marked(&store, Mark::Hidden), BTreeSet::from([late[0].clone()]), "hidden stays hidden");
        assert_eq!(marked(&store, Mark::Muted), BTreeSet::from([format!("box/{}", late[0])]));
        // What had really ended lost its mark all the same.
        assert_eq!(tidied.marks_forgotten, 1);
    }

    #[tokio::test]
    async fn nothing_is_ended_or_forgotten_while_the_engine_cannot_be_asked() {
        let (_scratch, store) = Scratch::new("down");
        let engine = FakeEngine::new();
        let orphan = captured(&engine, 100, false);
        store.set_mark(Mark::Hidden, &orphan).unwrap();
        engine.set_down(true);

        let outcome = tidy_sessions(&engine, &store, "box", &noon(), |_| false).await;
        assert!(matches!(&outcome, Err(TidyError::Engine(error)) if error.is_down()), "{outcome:?}");
        assert_eq!(marked(&store, Mark::Hidden), BTreeSet::from([orphan.clone()]));
        engine.set_down(false);
        assert_eq!(engine.record(&orphan).unwrap()["state"], "live");
    }

    #[tokio::test]
    async fn a_session_that_could_not_be_ended_is_reported_and_keeps_its_marks() {
        let (_scratch, store) = Scratch::new("refused");
        let engine = FakeEngine::new();
        let orphan = captured(&engine, 100, false);
        store.set_mark(Mark::Muted, &orphan).unwrap();
        engine.fail_next("terminal.kill", EngineError::Protocol("garbled".to_string()));
        let tidied = tidy_sessions(&engine, &store, "box", &noon(), |_| false).await.unwrap();
        assert!(tidied.ended.is_empty());
        assert_eq!(tidied.failures.len(), 1);
        assert!(tidied.failures[0].contains(&orphan), "{:?}", tidied.failures);
        assert_eq!(marked(&store, Mark::Muted), BTreeSet::from([orphan]));
    }

    fn at(text: &str) -> DateTime<Utc> {
        DateTime::parse_from_rfc3339(text).unwrap().with_timezone(&Utc)
    }

    #[test]
    fn old_history_and_old_alerts_are_deleted_by_their_own_retention() {
        let (_scratch, store) = Scratch::new("retention");
        store
            .update_settings(|settings| {
                settings.history.retention_days = 2;
                settings.alerts.retention_days = 10;
            })
            .unwrap();
        let call = |time: &str| HistoryEntry {
            at: at(time),
            caller: "cli".to_string(),
            caller_kind: tenawa_core::CallerKind::Cli,
            tool: "overview".to_string(),
            host: None,
            session: None,
            ok: true,
            error: None,
            ms: 1,
            kind: None,
        };
        let alert = |time: &str| NewAlert {
            at: at(time),
            kind: AlertKind::Done,
            wait_kind: None,
            id: "t1".to_string(),
            host: "box".to_string(),
            name: None,
            title: None,
            msg: None,
            turn: None,
            reminder: false,
            after_restart: false,
        };
        // Five days old, and one hour old.
        for time in ["2026-03-05T10:00:00Z", "2026-03-10T09:00:00Z"] {
            store.append_history(&call(time)).unwrap();
            store.append_alert(alert(time)).unwrap();
        }
        let now = at("2026-03-10T10:00:00Z");
        assert_eq!(prune(&store, now).unwrap(), (1, 0), "history keeps 2 days, the ledger 10");
        assert_eq!(store.history(&HistoryQuery::newest(10)).unwrap().len(), 1);
        assert_eq!(store.alerts_after(0, 10).unwrap().len(), 2);
        assert_eq!(prune(&store, now).unwrap(), (0, 0));
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn the_engine_is_not_tenawas_to_start_unless_the_setting_says_self() {
        // A socket nobody listens on, and a start command that would fail loudly.
        // The login shell gets a scratch home, so that it reads nobody's profile.
        let (scratch, _store) = Scratch::new("engine");
        let config = EngineConfig {
            socket: scratch.0.join("no-engine.sock"),
            program: PathBuf::from("/nonexistent/engine"),
            login_shell: PathBuf::from("/bin/sh"),
            env: [("HOME".to_string(), scratch.0.display().to_string())].into(),
            start: EngineStart::External,
        };
        let limit = Duration::from_secs(10);
        assert_eq!(engine_round(&config, Some(EngineStart::External), limit).await.unwrap(), None);
        assert_eq!(engine_round(&config, None, limit).await.unwrap(), None);
        // `self` does try (and here fails: there is no such engine program).
        let tried = engine_round(&config, Some(EngineStart::Own), limit).await;
        assert!(matches!(&tried, Err(error) if error.is_down()), "{tried:?}");
    }

    /// What a log was told, line by line.
    #[derive(Clone, Default)]
    struct Said(Arc<Mutex<Vec<u8>>>);

    impl Write for Said {
        fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
            self.0.lock().unwrap().extend_from_slice(bytes);
            Ok(bytes.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    impl Said {
        fn lines_with(&self, text: &str) -> usize {
            let said = String::from_utf8(self.0.lock().unwrap().clone()).unwrap();
            said.lines().filter(|line| line.contains(text)).count()
        }
    }

    /// A service whose engine is down and cannot be started: every try
    /// runs a start command that leaves one line in a file and fails. The
    /// login shell gets a scratch home, so that it reads nobody's profile.
    ///
    /// The start command is a shell script, so the tests that count tries or change the
    /// command's failure are Unix-only (on Windows the engine is started by running `herdr-core.exe` found on
    /// `PATH`, with no shell and no script, so there is no start command to count or to make fail). On Windows this is the fixture of the tests that
    /// only need a service with an engine that is down, a store, a clock and a log.
    struct NoStart {
        _scratch: Scratch,
        upkeep: Upkeep,
        engine: FakeEngine,
        clock: Arc<tenawa_tools::ManualClock>,
        said: Said,
        #[cfg(unix)]
        tries: PathBuf,
    }

    impl NoStart {
        fn new(name: &str) -> NoStart {
            let (scratch, store) = Scratch::new(name);
            store.update_settings(|settings| settings.engine_start = Some(EngineStart::Own)).unwrap();
            #[cfg(unix)]
            let tries = scratch.0.join("tries");
            let program = scratch.0.join("engine");
            #[cfg(unix)]
            {
                let script = format!("#!/bin/sh\necho tried >> '{}'\nexit 1\n", tries.display());
                tenawa_testkit::write_program(&program, &script).unwrap();
            }
            let engine_config = EngineConfig {
                socket: scratch.0.join("no-engine.sock"),
                program,
                login_shell: PathBuf::from(if cfg!(unix) { "/bin/sh" } else { "cmd.exe" }),
                env: [("HOME".to_string(), scratch.0.display().to_string())].into(),
                start: EngineStart::External,
            };
            let engine = FakeEngine::new();
            engine.set_down(true);
            let clock = Arc::new(tenawa_tools::ManualClock::new(at("2026-03-01T10:00:00Z")));
            let said = Said::default();
            let upkeep = Upkeep {
                engine: Arc::new(engine.clone()),
                engine_config,
                store,
                host: "box".to_string(),
                clock: clock.clone(),
                health: Arc::new(Health::new(clock.clone())),
                log: Log::to(said.clone(), clock.clone()),
                starts: StartPace::default(),
                entries_trouble: Lasting::default(),
                session_failures: FoundBefore::default(),
                profile: Profile::Full,
            };
            NoStart {
                _scratch: scratch,
                upkeep,
                engine,
                clock,
                said,
                #[cfg(unix)]
                tries,
            }
        }

        #[cfg(unix)]
        fn tries(&self) -> usize {
            std::fs::read_to_string(&self.tries).map_or(0, |tries| tries.lines().count())
        }

        /// From now on the start command fails in another way: with this
        /// exit code.
        #[cfg(unix)]
        fn fails_with(&self, code: u8) {
            let script = format!("#!/bin/sh\necho tried >> '{}'\nexit {code}\n", self.tries.display());
            std::fs::write(&self.upkeep.engine_config.program, script).unwrap();
        }

        /// The last error, as `tenawa status` would show it.
        fn shown(&self) -> Option<String> {
            self.upkeep.health.last_error().map(|problem| problem.message)
        }

        /// A round every 5 seconds, as the job does, for `seconds`: the
        /// seconds (from the first round) at which a start was tried.
        #[cfg(unix)]
        async fn rounds(&self, seconds: u64) -> Vec<u64> {
            let mut tried_at = Vec::new();
            for second in (0..=seconds).step_by(5) {
                let before = self.tries();
                self.upkeep.engine_round().await;
                if self.tries() > before {
                    tried_at.push(second);
                }
                self.clock.advance(ENGINE_CHECK_EVERY);
            }
            tried_at
        }
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn an_engine_that_cannot_be_started_is_tried_after_5_s_then_twice_as_long_up_to_5_min() {
        let service = NoStart::new("pace");
        // Half an hour of rounds. The waits: 5, 10, 20, 40, 80, 160 s, then 5 minutes each.
        let tried_at = service.rounds(1800).await;
        assert_eq!(tried_at, [0, 5, 15, 35, 75, 155, 315, 615, 915, 1215, 1515]);
        let problem = service.upkeep.health.last_error().unwrap();
        assert!(problem.message.starts_with("The engine could not be started: "), "{}", problem.message);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn the_wait_starts_anew_once_the_engine_answered() {
        let service = NoStart::new("answered");
        assert_eq!(service.rounds(160).await, [0, 5, 15, 35, 75, 155], "the next try is 160 s away");
        // The engine is there for one round (somebody else started it), and gone again.
        service.engine.set_down(false);
        assert_eq!(service.rounds(0).await, [0u64; 0]);
        service.engine.set_down(true);
        assert_eq!(service.rounds(20).await, [0, 5, 15], "tried at once, and then after 5 s again");
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn the_wait_starts_anew_when_the_setting_changed() {
        let service = NoStart::new("setting");
        assert_eq!(service.rounds(160).await, [0, 5, 15, 35, 75, 155], "the next try is 160 s away");
        let set =
            |start| service.upkeep.store.update_settings(|settings| settings.engine_start = start).unwrap();
        // Not tenawa's to start for one round, then tenawa's again.
        set(Some(EngineStart::External));
        assert_eq!(service.rounds(0).await, [0u64; 0]);
        set(Some(EngineStart::Own));
        assert_eq!(service.rounds(20).await, [0, 5, 15], "tried at once, and then after 5 s again");
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn an_engine_started_from_the_install_folder_is_said_in_the_log_in_one_line() {
        let mut service = NoStart::new("install-folder");
        let root = service._scratch.0.clone();
        let config = &mut service.upkeep.engine_config;
        config.program = PathBuf::from("hc");
        config.env.insert("PATH".to_string(), "/usr/bin:/bin".to_string());
        let probe = std::process::Command::new("/bin/sh")
            .args(["-l", "-c", "command -v hc"])
            .env_clear()
            .envs(&config.env)
            .output()
            .unwrap();
        if probe.status.success() {
            let _ = std::io::Write::write_all(
                &mut std::io::stderr(),
                b"SKIPPED: a login shell finds a real hc of this computer on its own\n",
            );
            return;
        }
        // A stand-in `hc` in the install folder of the scratch home; the engine
        // "comes up" (its socket opens) once it has been run.
        let folder = tenawa_core::engine::install_dir(&root);
        std::fs::create_dir_all(&folder).unwrap();
        let script = format!("#!/bin/sh\necho tried >> '{}'\nexit 0\n", service.tries.display());
        tenawa_testkit::write_program(&folder.join("hc"), &script).unwrap();
        let (tries, socket) = (service.tries.clone(), service.upkeep.engine_config.socket.clone());
        let up = tokio::spawn(async move {
            while !tries.exists() {
                tokio::time::sleep(Duration::from_millis(25)).await;
            }
            let _listener = tokio::net::UnixListener::bind(&socket).unwrap();
            tokio::time::sleep(Duration::from_secs(30)).await;
        });
        service.upkeep.engine_round().await;
        up.abort();
        assert_eq!(service.said.lines_with("started the engine (engine_start is `self`) from"), 1);
        assert_eq!(service.said.lines_with("the login shell did not find `hc`"), 1);
        assert_eq!(service.said.lines_with("The engine could not be started"), 0);
        assert_eq!(service.shown(), None);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn an_engine_that_cannot_be_started_is_said_once_for_as_long_as_it_stays_away() {
        let service = NoStart::new("said");
        let tries = service.rounds(400).await.len();
        assert!(tries >= 7, "{tries}");
        assert_eq!(service.said.lines_with("The engine could not be started"), 1);
        // It answers, and is gone again: that is said anew, once.
        service.engine.set_down(false);
        service.rounds(0).await;
        service.engine.set_down(true);
        service.rounds(400).await;
        assert_eq!(service.said.lines_with("The engine could not be started"), 2);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_failed_start_of_the_engine_is_the_last_error_until_the_engine_answers_again() {
        let service = NoStart::new("stands");
        let health = &service.upkeep.health;
        // Something else is wrong for a while, from before.
        health.standing("Alerts: the alert targets cannot be read.");
        assert_eq!(service.rounds(5).await, [0, 5]);
        let problem = health.last_error().unwrap();
        assert!(problem.message.starts_with("The engine could not be started: "), "{}", problem.message);
        assert_eq!(problem.at, at("2026-03-01T10:00:05Z"), "the time of the last try");
        // Something happens in between. The next try fails as well: that
        // is the last error again, with the time of that try.
        health.problem("Deleting old history failed.");
        assert_eq!(service.rounds(5).await, [5], "10 s after the second try");
        let again = health.last_error().unwrap();
        assert_eq!((again.message, again.at), (problem.message.clone(), at("2026-03-01T10:00:15Z")));
        // It stands: when something newer that stood is taken back, the
        // failed start is the last error again, without another try.
        health.standing("Alerts: an alert could not be written to the ledger.");
        assert_eq!(service.shown().as_deref(), Some("Alerts: an alert could not be written to the ledger."));
        health.resolved("Alerts: an alert could not be written to the ledger.");
        assert_eq!(service.shown(), Some(problem.message));

        // The engine answers (somebody else started it): the first round
        // that sees it takes the error back, and what stands underneath
        // shows again.
        service.engine.set_down(false);
        service.rounds(0).await;
        assert_eq!(service.shown().as_deref(), Some("Alerts: the alert targets cannot be read."));
        health.resolved("Alerts: the alert targets cannot be read.");
        assert_eq!(service.shown(), None);
    }

    /// An entry is what keeps lines of the history and alerts of the
    /// ledger out of outside view: it is not dropped in a round that could
    /// not delete those.
    /// The in-memory engine, with something happening while its list is
    /// on the way back.
    struct ListsWhileThingsHappen {
        fake: FakeEngine,
        meanwhile: Mutex<Option<Box<dyn FnOnce() + Send>>>,
    }

    impl Engine for ListsWhileThingsHappen {
        fn call<'a>(
            &'a self,
            method: &'a str,
            params: serde_json::Value,
            timeout: Option<Duration>,
        ) -> tenawa_engine::BoxFuture<'a, Result<serde_json::Value, EngineError>> {
            Box::pin(async move {
                let answer = self.fake.call(method, params, timeout).await;
                if method == "terminal.list"
                    && let Some(meanwhile) = self.meanwhile.lock().unwrap().take()
                {
                    meanwhile();
                }
                answer
            })
        }

        fn subscribe(&self, options: tenawa_engine::SubscribeOptions) -> tenawa_engine::ChangeStream {
            self.fake.subscribe(options)
        }

        fn attach(
            &self,
            request: tenawa_engine::AttachRequest,
        ) -> tenawa_engine::BoxFuture<'_, Result<tenawa_engine::Attachment, EngineError>> {
            self.fake.attach(request)
        }
    }

    /// The list of the round can be older than an entry: the session ended,
    /// and the alert watcher forgot its mark, while the list was on its
    /// way. What the list still shows as running under the address is the
    /// session that ended, not a later one.
    #[tokio::test]
    async fn a_session_that_ended_while_the_engine_listed_it_is_not_taken_for_a_later_one() {
        let (_scratch, store) = Scratch::new("address-stale-list");
        let fake = FakeEngine::new();
        let hidden = fake.add_terminal(json!({}));
        store.set_mark(Mark::Hidden, &hidden).unwrap();
        let (ends, watcher_store, address) = (fake.clone(), store.clone(), hidden.clone());
        let meanwhile: Box<dyn FnOnce() + Send> = Box::new(move || {
            ends.finish(&address, 0);
            watcher_store.forget_ended_mark(Mark::Hidden, &address, at("2026-03-01T11:59:59Z")).unwrap();
        });
        let engine = ListsWhileThingsHappen { fake, meanwhile: Mutex::new(Some(meanwhile)) };
        let tidied = tidy_sessions(&engine, &store, "box", &noon(), |_| true).await.unwrap();
        assert!(tidied.failures.is_empty(), "{:?}", tidied.failures);
        let entry = store.ended_hidden().unwrap().remove(0);
        assert_eq!((entry.session.as_str(), entry.taken_at), (hidden.as_str(), None));
    }

    /// A session round runs every few seconds. What it cannot do in every
    /// round is written to the log once for as long as that lasts, and again
    /// when it comes back. Here the failure is the damaged file of the
    /// sessions that ended hidden (no holder is asked about, so this is the
    /// same on every operating system); the same with a second failure in
    /// every round, a session whose holder is gone, is the test after it.
    #[tokio::test]
    async fn a_damaged_file_of_ended_hidden_sessions_is_written_to_the_log_once_for_as_long_as_it_is_found() {
        let service = NoStart::new("damaged-once");
        service.engine.set_down(false);
        let store = &service.upkeep.store;
        let (lasting, marks) = ("could not be brought up to date", "could not be forgotten");
        let lines = |words: &str| service.said.lines_with(words);
        // A hidden session has ended, and that cannot be written down: the
        // file of the sessions that ended hidden is damaged.
        let ended = service.engine.add_terminal(json!({}));
        service.engine.finish(&ended, 0);
        store.set_mark(Mark::Hidden, &ended).unwrap();
        let entries_file = store.data_dir().join("ended-hidden.json");
        std::fs::write(&entries_file, "{ not what tenawa wrote").unwrap();
        for _ in 0..6 {
            service.upkeep.sessions_round().await;
        }
        assert_eq!((lines(lasting), lines(marks)), (1, 1), "each once, not in every round");
        assert_eq!(store.marked(Mark::Hidden).unwrap().len(), 1, "the mark stays");
        assert!(service.shown().is_some(), "and `tenawa status` shows a last error throughout");
        // A round that cannot ask the engine looks at nothing: what was
        // found before it is not news after it.
        service.engine.set_down(true);
        service.upkeep.sessions_round().await;
        service.engine.set_down(false);
        service.upkeep.sessions_round().await;
        assert_eq!((lines(lasting), lines(marks)), (1, 1));
        // The file is readable again: the mark becomes an entry, nothing is found.
        std::fs::remove_file(&entries_file).unwrap();
        service.upkeep.sessions_round().await;
        assert!(store.marked(Mark::Hidden).unwrap().is_empty());
        assert_eq!((lines(lasting), lines(marks)), (1, 1));

        // It comes back after a round without it: said again, once.
        let next = service.engine.add_terminal(json!({}));
        service.engine.finish(&next, 0);
        store.set_mark(Mark::Hidden, &next).unwrap();
        std::fs::write(&entries_file, "{ not what tenawa wrote").unwrap();
        for _ in 0..3 {
            service.upkeep.sessions_round().await;
        }
        assert_eq!((lines(lasting), lines(marks)), (2, 2));
    }

    /// The same with a second failure in every round: a captured session
    /// whose holder is gone. Unix only: whether a holder is there is asked of
    /// the operating system (on Windows the answer is always "there", which is
    /// a placeholder, so the session is never ended there; decision 0097).
    #[cfg(unix)]
    #[tokio::test]
    async fn a_failure_found_in_every_round_is_written_to_the_log_once_for_as_long_as_it_is_found() {
        let service = NoStart::new("failures-once");
        service.engine.set_down(false);
        let store = &service.upkeep.store;
        let (lasting, marks, kill) =
            ("could not be brought up to date", "could not be forgotten", "could not be ended");
        let lines = |words: &str| service.said.lines_with(words);
        // A hidden session has ended, and that cannot be written down: the
        // file of the sessions that ended hidden is damaged.
        let ended = service.engine.add_terminal(json!({}));
        service.engine.finish(&ended, 0);
        store.set_mark(Mark::Hidden, &ended).unwrap();
        let entries_file = store.data_dir().join("ended-hidden.json");
        std::fs::write(&entries_file, "{ not what tenawa wrote").unwrap();
        // And a second failure in every round: a captured session whose
        // holder is gone (no process has that number) and that the engine
        // does not end.
        let orphan = captured(&service.engine, 3_999_999, false);
        for _ in 0..6 {
            service.engine.fail_next("terminal.kill", EngineError::Protocol("garbled".to_string()));
            service.upkeep.sessions_round().await;
        }
        assert_eq!((lines(lasting), lines(marks), lines(kill)), (1, 1, 1), "each once, not in every round");
        assert_eq!(store.marked(Mark::Hidden).unwrap().len(), 1, "the mark stays");
        assert!(service.shown().is_some(), "and `tenawa status` shows a last error throughout");
        // A round that cannot ask the engine looks at nothing: what was
        // found before it is not news after it.
        service.engine.set_down(true);
        service.upkeep.sessions_round().await;
        service.engine.set_down(false);
        service.engine.fail_next("terminal.kill", EngineError::Protocol("garbled".to_string()));
        service.upkeep.sessions_round().await;
        assert_eq!((lines(lasting), lines(marks), lines(kill)), (1, 1, 1));

        // The session can be ended: that failure is over, the other goes on unsaid.
        service.upkeep.sessions_round().await;
        assert_eq!(service.engine.record(&orphan), None);
        assert_eq!((lines(lasting), lines(marks), lines(kill)), (1, 1, 1));
        // The file is readable again: the mark becomes an entry, nothing is found.
        std::fs::remove_file(&entries_file).unwrap();
        service.upkeep.sessions_round().await;
        assert!(store.marked(Mark::Hidden).unwrap().is_empty());
        assert_eq!((lines(lasting), lines(marks)), (1, 1));

        // It comes back after a round without it: said again, once.
        let next = service.engine.add_terminal(json!({}));
        service.engine.finish(&next, 0);
        store.set_mark(Mark::Hidden, &next).unwrap();
        std::fs::write(&entries_file, "{ not what tenawa wrote").unwrap();
        for _ in 0..3 {
            service.upkeep.sessions_round().await;
        }
        assert_eq!((lines(lasting), lines(marks)), (2, 2));
    }

    /// A round that cannot look at the sessions at all (the engine answers
    /// with something nobody can read) says so once for as long as that
    /// lasts, also when another job says something in between.
    #[tokio::test]
    async fn a_session_round_that_cannot_look_says_so_once_for_as_long_as_it_cannot() {
        let service = NoStart::new("cannot-look-once");
        service.engine.set_down(false);
        let words = "Looking after the sessions failed";
        for round in 0..3 {
            service.engine.fail_next("terminal.list", EngineError::Protocol("garbled".to_string()));
            service.upkeep.sessions_round().await;
            assert!(service.shown().is_some_and(|said| said.starts_with(words)), "{:?}", service.shown());
            service.upkeep.problem(format!("Something else went wrong in round {round}."));
        }
        assert_eq!(service.said.lines_with(words), 1);
        // It can look again, and then not: said again.
        service.upkeep.sessions_round().await;
        service.engine.fail_next("terminal.list", EngineError::Protocol("garbled".to_string()));
        service.upkeep.sessions_round().await;
        assert_eq!(service.said.lines_with(words), 2);
    }

    /// The store writes through a file whose name carries a number that
    /// grows with every try: the reason in the sentence is given without
    /// it, or the sentence would be new in every round.
    #[tokio::test]
    async fn a_mark_that_cannot_be_forgotten_is_said_with_the_same_words_in_every_round() {
        let service = NoStart::new("marks-same-words");
        service.engine.set_down(false);
        let store = &service.upkeep.store;
        let ended = service.engine.add_terminal(json!({}));
        service.engine.finish(&ended, 0);
        store.set_mark(Mark::Hidden, &ended).unwrap();
        // (An entry was written before: the lock and the file are there.)
        end_hidden(store, "t900", "2026-03-01T09:00:00Z");
        let refusing = no_new_files(store.data_dir()).unwrap();
        for _ in 0..3 {
            service.upkeep.sessions_round().await;
        }
        drop(refusing);
        assert_eq!(service.said.lines_with(&format!("could not be forgotten: {}", refused_in_words())), 1);
        assert_eq!(service.said.lines_with("could not be forgotten"), 1);
        assert_eq!(store.marked(Mark::Hidden).unwrap().len(), 1);
    }

    #[tokio::test]
    async fn an_address_note_that_cannot_be_written_is_said_once_and_is_the_last_error() {
        let service = NoStart::new("address-taken-said");
        service.engine.set_down(false);
        let store = &service.upkeep.store;
        end_hidden(store, "t1", "2026-03-01T09:00:00Z");
        assert_eq!(service.engine.add_terminal(json!({})), "t1");
        let words = "could not be brought up to date";

        let refusing = no_new_files(store.data_dir()).unwrap();
        for round in 0..3 {
            service.upkeep.sessions_round().await;
            assert!(service.shown().is_some_and(|said| said.contains(words)), "{:?}", service.shown());
            // Something else goes wrong in between: it is said, and this is not said again.
            service.upkeep.problem(format!("Something else went wrong in round {round}."));
        }
        drop(refusing);
        assert_eq!(service.said.lines_with(words), 1, "not in every round");
        assert_eq!(service.said.lines_with("Something else went wrong"), 3);
        assert_eq!(store.ended_hidden().unwrap()[0].taken_at, None);
        // While it lasts it stands as a problem, whatever was said after it.
        service.upkeep.health.resolved("Something else went wrong in round 2.");
        assert!(service.shown().is_some_and(|said| said.contains(words)), "{:?}", service.shown());

        // Written in the next round: the trouble is over and taken back.
        service.upkeep.sessions_round().await;
        assert_eq!(store.ended_hidden().unwrap()[0].taken_at, Some(at("2026-03-01T10:00:00Z")));
        assert_eq!((service.said.lines_with(words), service.shown()), (1, None));
        // Should it come back, it is news again.
        end_hidden(store, "t2", "2026-03-01T09:00:00Z");
        assert_eq!(service.engine.add_terminal(json!({})), "t2");
        let refusing = no_new_files(store.data_dir()).unwrap();
        service.upkeep.sessions_round().await;
        drop(refusing);
        assert_eq!(service.said.lines_with(words), 2);
    }

    /// A line of the history aimed at `session` at `time`, as the call of an
    /// inside caller leaves it that was answered "not running any more".
    fn aimed_at(session: &str, time: &str) -> HistoryEntry {
        HistoryEntry {
            at: at(time),
            caller: "cli".to_string(),
            caller_kind: tenawa_core::CallerKind::Cli,
            tool: "say".to_string(),
            host: Some("box".to_string()),
            session: Some(session.to_string()),
            ok: false,
            error: Some(tenawa_core::ErrorCode::NotRunning),
            ms: 1,
            kind: None,
        }
    }

    /// A call can be aimed at the record of a session that ended hidden
    /// until the moment the record is removed. When the session round
    /// removes it before a retention round has looked (the service has just
    /// started after days without rounds), that moment is in the entry all
    /// the same, and the entry outlives the line of that call.
    #[tokio::test]
    async fn the_record_the_session_round_removes_counts_as_held_until_that_moment() {
        let service = NoStart::new("held-until-removed");
        service.engine.set_down(false);
        let store = &service.upkeep.store;
        // A captured window whose session ended hidden; the engine holds its record.
        let record = captured(&service.engine, 100, false);
        service.engine.finish(&record, 0);
        end_hidden(store, &record, "2026-03-01T10:00:00Z");
        // The last retention round that finds the record, 0.4 days after the end.
        service.clock.set(at("2026-03-01T19:36:00Z"));
        service.upkeep.retention_round().await;
        assert_eq!(held_at(store, &record), Some(at("2026-03-01T19:36:00Z")));

        // The service is down from day 0.5 to day 3: no round runs (and no
        // call is written down). The window that held the session is closed
        // meanwhile. In the first moments after the start a call is aimed
        // at the record, and the session round removes the record, which
        // nothing holds any more, before a retention round has looked.
        service.clock.set(at("2026-03-04T10:00:00Z"));
        store.append_history(&aimed_at(&record, "2026-03-04T10:00:00Z")).unwrap();
        let tidied =
            tidy_sessions(&service.engine, store, "box", service.clock.as_ref(), |_| false).await.unwrap();
        assert_eq!((&tidied.removed, &tidied.entries_trouble), (&vec![record.clone()], &None));
        assert_eq!(service.engine.record(&record), None);
        assert_eq!(held_at(store, &record), Some(at("2026-03-04T10:00:00Z")), "held until it was removed");

        let kept = |store: &Store| {
            (store.history(&HistoryQuery::newest(10)).unwrap().len(), store.ended_hidden().unwrap().len())
        };
        for (now, lines_and_entries) in [
            // The first retention round after the start finds nothing held.
            ("2026-03-04T10:00:00Z", (1, 1)),
            // 31 days and a second after the last retention round that
            // found the record: by that the entry would go, and the line
            // of day 3 would be shown.
            ("2026-04-01T19:36:01Z", (1, 1)),
            // The line is 30 days old to the second, then a second older.
            ("2026-04-03T10:00:00Z", (1, 1)),
            ("2026-04-03T10:00:01Z", (0, 1)),
            // 31 days after the record was removed, then a second more.
            ("2026-04-04T10:00:00Z", (0, 1)),
            ("2026-04-04T10:00:01Z", (0, 0)),
        ] {
            service.clock.set(at(now));
            service.upkeep.retention_round().await;
            assert_eq!(kept(store), lines_and_entries, "{now}");
        }
    }

    /// The moment is written into the entry before the record goes: a
    /// record whose entry cannot be written is left for the next round.
    #[tokio::test]
    async fn the_record_of_a_session_that_ended_hidden_stays_when_its_entry_cannot_be_written() {
        let (_scratch, store) = Scratch::new("held-unwritten");
        let engine = FakeEngine::new();
        let ended = captured(&engine, 100, false);
        engine.finish(&ended, 0);
        end_hidden(&store, &format!("box/{ended}"), "2026-03-01T10:00:00Z");
        // The record another ended window left behind, of a session that was never hidden.
        let plain = captured(&engine, 100, false);
        engine.finish(&plain, 0);

        let refusing = no_new_files(store.data_dir()).unwrap();
        let tidied = tidy_sessions(&engine, &store, "box", &noon(), |_| false).await;
        drop(refusing);
        let tidied = tidied.unwrap();
        assert_eq!(tidied.removed, std::slice::from_ref(&plain), "the other one goes as always");
        assert!(engine.record(&ended).is_some(), "left for the next round");
        let trouble = tidied.entries_trouble.unwrap_or_default();
        assert_eq!(
            trouble,
            format!(
                "What is kept about the sessions that ended hidden could not be brought up to date \
                 ({}): until it can, the record the engine still holds of such a session is not removed.",
                refused_in_words()
            )
        );
        assert_eq!(held_at(&store, &format!("box/{ended}")), None);

        let tidied = tidy_sessions(&engine, &store, "box", &noon(), |_| false).await.unwrap();
        assert_eq!((&tidied.removed, &tidied.entries_trouble), (&vec![ended.clone()], &None));
        assert_eq!(held_at(&store, &format!("box/{ended}")), Some(at("2026-03-01T12:00:00Z")));
    }

    #[tokio::test]
    async fn the_round_says_so_when_it_cannot_read_what_is_kept_about_the_sessions_that_ended_hidden() {
        let (_scratch, store) = Scratch::new("entries-damaged");
        let engine = FakeEngine::new();
        std::fs::write(store.data_dir().join("ended-hidden.json"), "{ not what tenawa wrote").unwrap();
        // (The record an ended window left behind goes all the same.)
        let plain = captured(&engine, 100, false);
        engine.finish(&plain, 0);
        let tidied = tidy_sessions(&engine, &store, "box", &noon(), |_| false).await.unwrap();
        let trouble = tidied.entries_trouble.unwrap_or_default();
        assert!(
            trouble.starts_with(
                "What is kept about the sessions that ended hidden could not be brought up to date (stored file"
            ) && trouble.contains("is damaged")
                && trouble.ends_with("): until it can, more stays out of outside view than has to."),
            "{trouble}"
        );
        assert_eq!(tidied.removed, [plain]);
    }

    /// The whole round, as the job runs it: a line that was written about
    /// the address after the end (a call aimed at the record the engine
    /// still held) is deleted by its own age, and the entry that keeps it
    /// out of outside view is there until then.
    #[tokio::test]
    async fn the_retention_round_keeps_an_entry_for_as_long_as_a_line_written_after_the_end_is_kept() {
        let service = NoStart::new("retention-after-the-end");
        service.engine.set_down(false);
        let store = &service.upkeep.store;
        let record = service.engine.add_terminal(json!({}));
        service.engine.finish(&record, 0);
        end_hidden(store, &record, "2026-03-01T10:00:00Z");
        let kept = |store: &Store| {
            (store.history(&HistoryQuery::newest(10)).unwrap().len(), store.ended_hidden().unwrap().len())
        };

        // Ten days after the end the round finds the record the engine still holds.
        service.clock.set(at("2026-03-11T10:00:00Z"));
        service.upkeep.retention_round().await;
        // Half an hour later a call is aimed at that record (answered "not
        // running any more", and written down), and then the record goes.
        let aimed = HistoryEntry {
            at: at("2026-03-11T10:30:00Z"),
            caller: "cli".to_string(),
            caller_kind: tenawa_core::CallerKind::Cli,
            tool: "say".to_string(),
            host: Some("box".to_string()),
            session: Some(record.clone()),
            ok: false,
            error: Some(tenawa_core::ErrorCode::NotRunning),
            ms: 1,
            kind: None,
        };
        store.append_history(&aimed).unwrap();
        service.engine.remove(&record).await.unwrap();
        for (now, lines_and_entries) in [
            ("2026-03-11T11:00:00Z", (1, 1)),
            // 31 days and a second after the end.
            ("2026-04-01T10:00:01Z", (1, 1)),
            // The line is 30 days old to the second, then a second older.
            ("2026-04-10T10:30:00Z", (1, 1)),
            ("2026-04-10T10:30:01Z", (0, 1)),
            // 31 days after the last round that found the record, then a second more.
            ("2026-04-11T10:00:00Z", (0, 1)),
            ("2026-04-11T10:00:01Z", (0, 0)),
        ] {
            service.clock.set(at(now));
            service.upkeep.retention_round().await;
            assert_eq!(kept(store), lines_and_entries, "{now}");
        }
        assert_eq!(service.shown(), None);
    }

    /// That the engine is down is the engine round's to say. The retention
    /// round drops nothing then and reports nothing; another failure of the
    /// engine it does report.
    #[tokio::test]
    async fn the_retention_round_reports_nothing_about_an_engine_that_is_down() {
        let service = NoStart::new("retention-engine-down");
        let store = &service.upkeep.store;
        end_hidden(store, "t900", "2026-01-01T10:00:00Z");
        service.upkeep.retention_round().await;
        assert_eq!(service.shown(), None);
        assert_eq!(entries(store), ["t900"]);
        assert_eq!(held_at(store, "t900"), Some(at("2026-03-01T10:00:00Z")), "it may still hold something");

        service.engine.set_down(false);
        service.engine.fail_next("terminal.list", EngineError::Protocol("garbled".to_string()));
        service.upkeep.retention_round().await;
        let said = service.shown().unwrap_or_default();
        assert!(said.starts_with("Dropping old entries of sessions that ended hidden failed"), "{said}");
        assert_eq!(entries(store), ["t900"]);
    }

    #[tokio::test]
    async fn an_entry_is_not_dropped_in_a_round_that_could_not_delete_the_old_history() {
        let service = NoStart::new("retention-order");
        service.engine.set_down(false);
        let store = &service.upkeep.store;
        // The history cannot be read (a folder stands where the file is).
        let history = store.data_dir().join("history.jsonl");
        std::fs::create_dir(&history).unwrap();
        // (With no entry at all the engine is not asked in such a round either.)
        service.upkeep.retention_round().await;
        assert!(service.engine.calls_of("terminal.list").is_empty());

        // Two sessions ended hidden two months ago; the engine still holds the record of one.
        let record = service.engine.add_terminal(json!({}));
        service.engine.finish(&record, 0);
        for session in ["t900", record.as_str()] {
            end_hidden(store, session, "2026-01-01T10:00:00Z");
        }
        service.upkeep.retention_round().await;
        assert!(service.shown().is_some_and(|said| said.starts_with("Deleting old history failed")));
        assert_eq!(entries(store), ["t900", record.as_str()], "an entry outlives what it keeps out of sight");
        // What the engine holds is written down all the same: a call can
        // be aimed at it, and leave a line, while this lasts.
        let now = at("2026-03-01T10:00:00Z");
        assert_eq!((held_at(store, "t900"), held_at(store, &record)), (None, Some(now)));

        // The history can be deleted from again: the round goes on to the entries.
        std::fs::remove_dir(&history).unwrap();
        service.upkeep.retention_round().await;
        assert_eq!(entries(store), [record.as_str()]);
    }

    #[tokio::test]
    async fn a_round_that_can_neither_delete_the_old_history_nor_ask_the_engine_counts_every_entry_as_held() {
        let service = NoStart::new("retention-order-engine-down");
        let store = &service.upkeep.store;
        end_hidden(store, "t900", "2026-01-01T10:00:00Z");
        std::fs::create_dir(store.data_dir().join("history.jsonl")).unwrap();
        service.upkeep.retention_round().await;
        assert!(service.shown().is_some_and(|said| said.starts_with("Deleting old history failed")));
        assert_eq!(held_at(store, "t900"), Some(at("2026-03-01T10:00:00Z")));
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_failed_start_is_no_error_any_more_once_the_engine_answers_or_is_not_tenawas_to_start() {
        let service = NoStart::new("over");
        let failed = |shown: Option<String>| {
            shown.is_some_and(|message| message.starts_with("The engine could not be started: "))
        };
        service.rounds(20).await;
        assert!(failed(service.shown()));
        service.engine.set_down(false);
        service.rounds(0).await;
        assert_eq!(service.shown(), None, "the engine answers: nothing is wrong");
        // It goes away again and cannot be started: that stands again,
        service.engine.set_down(true);
        service.rounds(0).await;
        assert!(failed(service.shown()));
        // until starting it is not tenawa's part any more.
        let external = |settings: &mut Settings| settings.engine_start = Some(EngineStart::External);
        service.upkeep.store.update_settings(external).unwrap();
        service.rounds(0).await;
        assert_eq!(service.shown(), None, "nothing is tried, so nothing fails");
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_start_that_fails_with_other_words_takes_the_old_words_back() {
        let service = NoStart::new("words");
        service.rounds(0).await;
        let first = service.shown().unwrap();
        // The start command fails in another way from now on.
        service.fails_with(3);
        assert_eq!(service.rounds(5).await, [0], "the second try, 5 s after the first");
        let second = service.shown().unwrap();
        assert!(second.starts_with("The engine could not be started: ") && second != first, "{second}");
        assert_eq!(service.said.lines_with("The engine could not be started"), 2, "other words are said");
        // The engine answers: neither of the two stands any more.
        service.engine.set_down(false);
        service.rounds(0).await;
        assert_eq!(service.shown(), None);
    }

    #[test]
    fn the_too_old_sentence_says_how_to_upgrade() {
        let sentence = too_old_sentence("0.1.2");
        assert!(sentence.contains("0.1.2") && sentence.contains(MIN_VERSION), "{sentence}");
        assert!(sentence.ends_with("Upgrade the engine with `hc update`."), "{sentence}");
    }
}
