//! The capture entry: decide whether to capture, start the session, attach
//! the window, relay until it is over, and say what the window's shell must
//! do next.
//!
//! The rule above every other: **capture never breaks the shell.** Whatever
//! goes wrong, the answer is "not captured" and the ordinary shell opens.
//! An attempt may take no longer than the time limit from the settings,
//! undoing a half-made capture included. Nothing here starts an engine: an
//! engine that cannot be reached means "not captured", and so does a tenawa
//! service that does not take a connection on its inside channel (nothing
//! would look after the session).

use crate::holder::{Holder, captured_labels, is_kept};
use crate::line::{ArgsError, ENGINE_SESSION_VAR, Shell, parse_run_args};
use crate::relay::{RelayEnd, RelayOptions, exit_code_for, relay};
use crate::window::{Window, WindowNote};
use std::collections::BTreeMap;
use std::fs::File;
use std::path::{Path, PathBuf};
use std::time::Duration;
use tenawa_core::names::dirs_from;
use tenawa_engine::{
    AttachRequest, Attachment, Engine, EngineConfig, EngineError, EngineExt, EngineStart, ListQuery,
    RunRequest, SocketEngine, assumed_runtime_dir, with_runtime_dir,
};
#[cfg(unix)]
use tokio::net::UnixStream;
use tokio::time::{Instant, sleep, timeout, timeout_at};

/// Connect to the service's inside channel (a file in the data folder).
#[cfg(unix)]
async fn connect_service(service: &Path) -> std::io::Result<UnixStream> {
    UnixStream::connect(service).await
}

/// How the service's inside channel is reached on Windows is not decided.
#[cfg(windows)]
async fn connect_service(_service: &Path) -> std::io::Result<()> {
    Err(std::io::Error::new(
        std::io::ErrorKind::Unsupported,
        "the service's channel is not supported on Windows yet",
    ))
}

/// Variables of the window that the session does not get: the terminal
/// identity is the engine's own (it is the engine's terminal the program
/// talks to), the engine names the session itself, and `_` names the capture
/// command that happens to be running.
const NOT_INHERITED: [&str; 7] = [
    "TERM",
    "COLORTERM",
    "TERM_PROGRAM",
    "TERM_PROGRAM_VERSION",
    ENGINE_SESSION_VAR,
    "HC_TERMINAL_SOCKET",
    "_",
];

/// The shell's own count of how deep it is nested.
const SHELL_LEVEL: &str = "SHLVL";

/// The part of the time limit held back for undoing a half-made capture:
/// this share of it, at most [`UNDO_RESERVE_MAX`].
const UNDO_RESERVE_SHARE: u32 = 4;
const UNDO_RESERVE_MAX: Duration = Duration::from_millis(250);

/// Stands in for a time limit too large to be a point in time.
const FAR_AWAY: Duration = Duration::from_secs(24 * 60 * 60);

/// How long a captured window waits for an engine that went away before it
/// gives the window back to its own shell, and how often it tries.
const REATTACH_LIMIT: Duration = Duration::from_secs(15);
const REATTACH_EVERY: Duration = Duration::from_millis(250);

/// How long each engine call may take once the window is gone (the process
/// has nothing else left to do, but must not linger).
const GONE_CALL_LIMIT: Duration = Duration::from_secs(3);

/// How long removing the record of a session that has ended may hold back
/// the window's own shell, which waits for the exit code.
const REMOVE_LIMIT: Duration = Duration::from_secs(1);

/// Why a window is not captured at all.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Skip {
    /// The shell already lives inside an engine session.
    InsideSession,
    /// There is no terminal: this is not an interactive shell in a window.
    NotInteractive,
    /// Capture is switched off (or was never switched on).
    Disabled,
}

/// Why a capture that was tried did not happen. The ordinary shell opens.
#[derive(Debug, Clone, PartialEq, thiserror::Error)]
pub enum Failure {
    /// The command line was not understood.
    #[error("{0}")]
    Arguments(#[from] ArgsError),
    /// The settings file has a mistake.
    #[error("the settings cannot be read: {0}")]
    Settings(String),
    /// Nothing says where the engine's socket would be.
    #[error("the engine's location is unknown")]
    NoEngineLocation,
    /// Nothing says where the tenawa service's inside channel would be.
    #[error("the tenawa service's location is unknown")]
    NoServiceLocation,
    /// The tenawa service does not take a connection on its inside channel:
    /// it is not running.
    #[error("the tenawa service cannot be reached: {0}")]
    ServiceUnreachable(String),
    /// The engine is down, too old, or refused.
    #[error("{0}")]
    Engine(#[from] EngineError),
    /// The attempt ran into the time limit.
    #[error("capture took longer than {0:?}")]
    TimeLimit(Duration),
    /// The window could not be used as a terminal.
    #[error("the window cannot be used: {0}")]
    Window(String),
    /// The process could not set itself up.
    #[error("{0}")]
    Runtime(String),
}

/// What became of one `capture run`.
#[derive(Debug, Clone, PartialEq)]
pub enum Outcome {
    /// The window was captured and its session has ended: the window must
    /// end with this exit code.
    Ended { session: String, exit_code: u8 },
    /// The window was captured and then went away. `ended`: this process
    /// ended the session. `false`: the session was kept, or nobody could
    /// say whether it was (then the service decides).
    WindowGone { session: String, ended: bool },
    /// The window was captured, then lost its session without the session
    /// ending (the engine went away). The ordinary shell takes over.
    Released { session: String, reason: String },
    /// Not captured, by rule. The ordinary shell opens.
    Skipped(Skip),
    /// Not captured, because something went wrong. The ordinary shell opens.
    Failed(Failure),
}

impl Outcome {
    /// What `capture run` prints on its standard output: the exit code and a
    /// line break after a captured session ended, nothing in every other
    /// case. The capture line acts on exactly this (see the `line` module).
    pub fn stdout(&self) -> String {
        match self {
            Outcome::Ended { exit_code, .. } => format!("{exit_code}\n"),
            _ => String::new(),
        }
    }
}

/// Whether to capture: not inside an engine session, in a window, switched
/// on. `env` is the window's environment; an empty value counts as unset.
pub fn should_capture(
    env: impl Fn(&str) -> Option<String>,
    interactive: bool,
    enabled: bool,
) -> Result<(), Skip> {
    if env(ENGINE_SESSION_VAR).is_some_and(|session| !session.is_empty()) {
        return Err(Skip::InsideSession);
    }
    if !interactive {
        return Err(Skip::NotInteractive);
    }
    if !enabled {
        return Err(Skip::Disabled);
    }
    Ok(())
}

/// The environment a captured session gets from its window: every variable
/// of the window except the terminal identity (the engine's own: `TERM`,
/// `COLORTERM`, `TERM_PROGRAM`, `TERM_PROGRAM_VERSION`), the engine's
/// session variables and `_`. `SHLVL` is lowered by one, because the shell in
/// the session takes the place of the window's shell and counts itself again.
pub fn window_environment(env: impl IntoIterator<Item = (String, String)>) -> BTreeMap<String, String> {
    env.into_iter()
        .filter(|(key, _)| !key.is_empty() && !NOT_INHERITED.contains(&key.as_str()))
        .map(|(key, value)| {
            let value = match value.parse::<u32>() {
                Ok(level) if key == SHELL_LEVEL => level.saturating_sub(1).to_string(),
                _ => value,
            };
            (key, value)
        })
        .collect()
}

/// Everything one capture needs to know.
#[derive(Debug, Clone, PartialEq)]
pub struct CapturePlan {
    /// The shell to run in the session.
    pub shell: Shell,
    /// Run it as a login shell (the window's shell is one).
    pub login: bool,
    /// The window's folder.
    pub cwd: Option<PathBuf>,
    /// The window's environment, as [`window_environment`] prepares it.
    pub env: BTreeMap<String, String>,
    /// The process that will hold the window (this process).
    pub holder: Holder,
    /// The socket of the tenawa service's inside channel. The window is
    /// captured only when something takes a connection there.
    pub service: PathBuf,
    /// The longest the attempt may take, undoing included.
    pub time_limit: Duration,
    /// When the attempt began; the limit counts from here.
    pub started: Instant,
}

impl CapturePlan {
    /// What to ask of the engine for a window of this size.
    fn run_request(&self, cols: u16, rows: u16) -> RunRequest {
        let mut request = RunRequest::new(self.shell.argv(self.login));
        request.cwd = self.cwd.as_ref().map(|cwd| cwd.display().to_string());
        request.env = self.env.clone();
        request.labels = captured_labels(self.holder);
        request.size = Some((u32::from(cols), u32::from(rows)));
        request.no_parent = true;
        request
    }
}

/// Capture `window`: start the session with the window's folder,
/// environment and size, attach the window to it and relay until it is over.
///
/// Nothing is asked of the engine unless the tenawa service takes a
/// connection on its inside channel ([`CapturePlan::service`]): without the
/// service nothing would look after the session, so the window stays
/// ordinary ([`Failure::ServiceUnreachable`]).
///
/// Until the window is attached the attempt is bound by the plan's time
/// limit: when the limit is reached, or anything fails, a session that was
/// already started is ended and removed again and the answer is
/// [`Outcome::Failed`], with the window untouched. Once attached there is no
/// limit. A session that has ended, by itself or because its window went
/// away, is removed from the engine (best effort: what stays is removed by
/// the service). When the window goes away the session is ended at once,
/// unless its "kept" label is set at that moment. When the engine goes away
/// and comes back (it restarts for an update) the window is attached to its
/// session again; when it stays away the window is given back to its own
/// shell ([`Outcome::Released`]).
pub async fn capture<E: Engine + ?Sized>(engine: &E, plan: &CapturePlan, window: &mut Window) -> Outcome {
    // Trying stops early enough to leave time for undoing before the limit.
    let limit = plan.started.checked_add(plan.time_limit).unwrap_or_else(|| plan.started + FAR_AWAY);
    let reserve = (plan.time_limit / UNDO_RESERVE_SHARE).min(UNDO_RESERVE_MAX);
    let try_until = limit - reserve;
    let out_of_time = || Outcome::Failed(Failure::TimeLimit(plan.time_limit));

    let (cols, rows) = match window.size() {
        Ok((cols, rows)) if cols > 0 && rows > 0 => (cols, rows),
        Ok(_) => return Outcome::Failed(Failure::Window("it has no size".to_string())),
        Err(error) => return Outcome::Failed(Failure::Window(error.to_string())),
    };

    // The service first: without it, no session is started at all.
    match timeout_at(try_until, connect_service(&plan.service)).await {
        Ok(Ok(_)) => {}
        Ok(Err(error)) => return Outcome::Failed(Failure::ServiceUnreachable(error.to_string())),
        Err(_) => return out_of_time(),
    }

    let session = match timeout_at(try_until, engine.run(&plan.run_request(cols, rows))).await {
        Ok(Ok(started)) => started.address.clone(),
        Ok(Err(error)) => {
            // "Down" means nothing was asked of the engine. Any other failure
            // may have left a session behind.
            if !error.is_down() {
                end_own_sessions(engine, plan.holder, limit).await;
            }
            return Outcome::Failed(Failure::Engine(error));
        }
        Err(_) => {
            end_own_sessions(engine, plan.holder, limit).await;
            return out_of_time();
        }
    };

    let attachment =
        match timeout_at(try_until, engine.attach(AttachRequest::new(&session, cols, rows))).await {
            Ok(Ok(attachment)) => attachment,
            Ok(Err(error)) => {
                discard(engine, &session, limit).await;
                return Outcome::Failed(Failure::Engine(error));
            }
            Err(_) => {
                discard(engine, &session, limit).await;
                return out_of_time();
            }
        };

    let mut attachment = attachment;
    let mut attached_before = false;
    loop {
        let end = match relay(attachment, window, &RelayOptions::default()).await {
            Ok(end) => end,
            // The window could not be put to use, the very first time: undo.
            Err(error) if !attached_before => {
                discard(engine, &session, limit).await;
                return Outcome::Failed(Failure::Window(error.to_string()));
            }
            Err(error) => return Outcome::Released { session, reason: error.to_string() },
        };
        attached_before = true;
        let lost = match end {
            RelayEnd::Exited { exit_code, .. } => return ended(engine, session, exit_code).await,
            RelayEnd::WindowGone => return window_gone(engine, session).await,
            RelayEnd::Detached => return Outcome::Released { session, reason: "detached".to_string() },
            RelayEnd::Lost { error } => error,
        };
        // The engine went away (it restarts for an update, for one). The
        // session usually lives on: wait for the engine and attach again.
        match attach_again(engine, &session, window).await {
            Again::Attached(again) => attachment = *again,
            Again::SessionOver { exit_code } => return ended(engine, session, exit_code).await,
            Again::WindowGone => return window_gone(engine, session).await,
            Again::EngineAway => return Outcome::Released { session, reason: lost.to_string() },
        }
    }
}

/// The session has ended: the window must end with its exit code. Its
/// record in the engine is of no use any more (an ended session is in no
/// list and nothing can be sent to it), and it still holds the session's
/// screen, so it is removed. Best effort and bound in time: whatever becomes
/// of the removal the exit code is given, and the service removes a record
/// that was left once this process is gone.
async fn ended<E: Engine + ?Sized>(engine: &E, session: String, exit_code: u8) -> Outcome {
    let _ = timeout(REMOVE_LIMIT, engine.remove(&session)).await;
    Outcome::Ended { session, exit_code }
}

/// The window is gone: end its session unless it is kept, and say so.
async fn window_gone<E: Engine + ?Sized>(engine: &E, session: String) -> Outcome {
    let ended = end_unless_kept(engine, &session).await;
    Outcome::WindowGone { session, ended }
}

/// What became of trying to attach a window again.
enum Again {
    Attached(Box<Attachment>),
    /// The session ended while nobody was attached.
    SessionOver {
        exit_code: u8,
    },
    /// The window went away while waiting for the engine.
    WindowGone,
    /// The engine did not come back in time.
    EngineAway,
}

/// Attach `window` to `session` again once the engine answers, trying for
/// [`REATTACH_LIMIT`].
async fn attach_again<E: Engine + ?Sized>(engine: &E, session: &str, window: &mut Window) -> Again {
    let give_up = Instant::now() + REATTACH_LIMIT;
    loop {
        if let Ok((cols, rows)) = window.size() {
            let request =
                AttachRequest { timeout: Some(REATTACH_EVERY), ..AttachRequest::new(session, cols, rows) };
            match engine.attach(request).await {
                Ok(attachment) => return Again::Attached(Box::new(attachment)),
                Err(error) if error.is_finished() || error.is_not_found() => {
                    // What it ended with is in its record, if the record is still there.
                    let exit_code = match engine.get(session).await {
                        Ok(ended) => exit_code_for(ended.exit_code, ended.signal),
                        Err(_) => exit_code_for(None, None),
                    };
                    return Again::SessionOver { exit_code };
                }
                Err(_) => {}
            }
        }
        if window.keyboard_closed() {
            return Again::WindowGone;
        }
        if Instant::now() >= give_up {
            return Again::EngineAway;
        }
        // Wait a moment before the next try, unless the window goes away first.
        let next_try = sleep(REATTACH_EVERY);
        tokio::pin!(next_try);
        loop {
            tokio::select! {
                () = &mut next_try => break,
                note = window.next_note() => {
                    if note == WindowNote::Gone {
                        return Again::WindowGone;
                    }
                }
            }
        }
    }
}

/// End and remove a session this capture started but could not use. Best
/// effort, and never past `limit`.
async fn discard<E: Engine + ?Sized>(engine: &E, session: &str, limit: Instant) {
    let _ = timeout_at(limit, async {
        let _ = engine.kill(session).await;
        let _ = engine.remove(session).await;
    })
    .await;
}

/// End and remove whatever sessions carry this holder's labels: the engine
/// may have started one although its answer never arrived. Best effort, and
/// never past `limit`.
///
/// A kept session is left alone. What this attempt started cannot be kept
/// yet (nobody was shown it), so a kept session with this holder's label is
/// an older one: its holder died, and this process was given the same
/// process id since.
async fn end_own_sessions<E: Engine + ?Sized>(engine: &E, holder: Holder, limit: Instant) {
    let _ = timeout_at(limit, async {
        let query = ListQuery { all: false, labels: captured_labels(holder) };
        let found = engine.list(&query).await.unwrap_or_default();
        for session in found.iter().filter(|session| !is_kept(&session.labels)) {
            let _ = engine.kill(&session.address).await;
            let _ = engine.remove(&session.address).await;
        }
    })
    .await;
}

/// The window is gone: end its session, unless it is kept right now, and
/// remove what it leaves in the engine (best effort). Returns whether the
/// session was ended here. A session whose labels cannot be read is left
/// alone.
async fn end_unless_kept<E: Engine + ?Sized>(engine: &E, session: &str) -> bool {
    let Ok(Ok(now)) = timeout(GONE_CALL_LIMIT, engine.get(session)).await else { return false };
    if !now.is_live() || is_kept(&now.labels) {
        return false;
    }
    let ended = matches!(timeout(GONE_CALL_LIMIT, engine.kill(session)).await, Ok(Ok(_)));
    if ended {
        let _ = timeout(GONE_CALL_LIMIT, engine.remove(session)).await;
    }
    ended
}

/// What the entry point knows about its own process. The entry point reads
/// these once; nothing in this crate looks at the process itself.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProcessFacts {
    /// The process environment: the window's environment.
    pub env: Vec<(String, String)>,
    /// The current folder: the window's folder.
    pub cwd: Option<PathBuf>,
    /// The process id: this process holds the window.
    pub pid: u32,
}

/// `tenawa capture run`, from its arguments to its outcome.
///
/// `args` are the words after `capture run`; `terminal` is the window (the
/// result of [`crate::controlling_terminal`], `None` when there is none);
/// `service` is the socket of the tenawa service's inside channel (`None`
/// when the entry point cannot tell where it is). The caller prints
/// [`Outcome::stdout`] on the standard output and leaves; see the `line`
/// module for what the shell makes of it.
///
/// This reads the settings from the config folder the environment names,
/// finds the engine socket the way the engine does and runs [`capture`] on a
/// runtime of its own, so it must not be called from inside a tokio runtime.
/// It never starts an engine and never returns an error: every problem is an
/// [`Outcome`] that lets the ordinary shell open.
pub fn run_command<S: AsRef<str>>(
    args: &[S],
    facts: &ProcessFacts,
    terminal: Option<File>,
    service: Option<&Path>,
) -> Outcome {
    let runtime = match tokio::runtime::Builder::new_current_thread().enable_all().build() {
        Ok(runtime) => runtime,
        Err(error) => return Outcome::Failed(Failure::Runtime(error.to_string())),
    };
    runtime.block_on(run(args, facts, terminal, service))
}

async fn run<S: AsRef<str>>(
    args: &[S],
    facts: &ProcessFacts,
    terminal: Option<File>,
    service: Option<&Path>,
) -> Outcome {
    let started = Instant::now();
    let args = match parse_run_args(args) {
        Ok(args) => args,
        Err(error) => return Outcome::Failed(Failure::Arguments(error)),
    };
    let lookup = |key: &str| facts.env.iter().find(|(name, _)| name == key).map(|(_, value)| value.clone());
    let window = terminal.and_then(|terminal| Window::new(terminal).ok());
    // Settings that cannot be found mean capture was never switched on;
    // settings with a mistake are a failure, but only for a window that
    // would otherwise be captured.
    let settings = dirs_from(lookup).map(|dirs| tenawa_store::load_settings(&dirs.config));
    let enabled = match &settings {
        Some(Ok(settings)) => settings.capture_enabled(),
        Some(Err(_)) => true,
        None => false,
    };
    if let Err(skip) = should_capture(lookup, window.is_some(), enabled) {
        return Outcome::Skipped(skip);
    }
    let (Some(mut window), Some(settings)) = (window, settings) else {
        return Outcome::Skipped(Skip::Disabled);
    };
    let settings = match settings {
        Ok(settings) => settings,
        Err(error) => return Outcome::Failed(Failure::Settings(error.to_string())),
    };
    // Capture never starts an engine: it only looks for one that runs. The
    // lookup is wrapped so the engine is also found where it lives on Linux
    // when XDG_RUNTIME_DIR is unset.
    let located = with_runtime_dir(lookup, assumed_runtime_dir(Path::new("/")));
    let Some(config) = EngineConfig::from_env(located, EngineStart::External) else {
        return Outcome::Failed(Failure::NoEngineLocation);
    };
    let Some(service) = service else {
        return Outcome::Failed(Failure::NoServiceLocation);
    };
    let time_limit = Duration::from_millis(settings.capture.time_limit_ms);
    let engine =
        SocketEngine::new(config.socket).with_connect_timeout(time_limit).with_call_timeout(time_limit);
    // From here on a hang-up is a note for the relay, not the end of this process.
    if let Err(error) = window.follow_process_signals() {
        return Outcome::Failed(Failure::Window(error.to_string()));
    }
    let plan = CapturePlan {
        shell: args.shell,
        login: args.login,
        cwd: facts.cwd.clone(),
        env: window_environment(facts.env.iter().cloned()),
        holder: Holder::new(facts.pid),
        service: service.to_path_buf(),
        time_limit,
        started,
    };
    capture(&engine, &plan, &mut window).await
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    fn lookup(pairs: &[(&str, &str)]) -> impl Fn(&str) -> Option<String> {
        let map: HashMap<String, String> =
            pairs.iter().map(|(key, value)| ((*key).to_string(), (*value).to_string())).collect();
        move |key| map.get(key).cloned()
    }

    #[test]
    fn capture_needs_a_window_outside_any_session_and_the_switch_on() {
        let outside = [("HOME", "/h")];
        assert_eq!(should_capture(lookup(&outside), true, true), Ok(()));
        assert_eq!(should_capture(lookup(&outside), true, false), Err(Skip::Disabled));
        assert_eq!(should_capture(lookup(&outside), false, true), Err(Skip::NotInteractive));
        let inside = [("HOME", "/h"), ("HC_TERMINAL_ID", "t7")];
        assert_eq!(should_capture(lookup(&inside), true, true), Err(Skip::InsideSession));
        // An empty value counts as unset.
        assert_eq!(should_capture(lookup(&[("HC_TERMINAL_ID", "")]), true, true), Ok(()));
        // The first reason that applies is the one given.
        assert_eq!(should_capture(lookup(&inside), false, false), Err(Skip::InsideSession));
        assert_eq!(should_capture(lookup(&outside), false, false), Err(Skip::NotInteractive));
    }

    #[test]
    fn only_an_ended_session_prints_an_exit_code() {
        let session = || "t1".to_string();
        assert_eq!(Outcome::Ended { session: session(), exit_code: 0 }.stdout(), "0\n");
        assert_eq!(Outcome::Ended { session: session(), exit_code: 137 }.stdout(), "137\n");
        let silent = [
            Outcome::WindowGone { session: session(), ended: true },
            Outcome::WindowGone { session: session(), ended: false },
            Outcome::Released { session: session(), reason: "the engine went away".to_string() },
            Outcome::Skipped(Skip::InsideSession),
            Outcome::Skipped(Skip::NotInteractive),
            Outcome::Skipped(Skip::Disabled),
            Outcome::Failed(Failure::NoEngineLocation),
            Outcome::Failed(Failure::NoServiceLocation),
            Outcome::Failed(Failure::ServiceUnreachable("refused".to_string())),
            Outcome::Failed(Failure::TimeLimit(Duration::from_secs(1))),
        ];
        for outcome in silent {
            assert_eq!(outcome.stdout(), "", "{outcome:?}");
        }
    }

    #[test]
    fn the_session_gets_the_windows_environment_but_not_its_identity() {
        let window = [
            ("HOME", "/h"),
            ("PATH", "/usr/bin:/bin"),
            ("LANG", "ko_KR.UTF-8"),
            ("MY_SETTING", "a b=c"),
            ("EMPTY", ""),
            ("SHLVL", "1"),
            ("PWD", "/w"),
            // The terminal identity belongs to the engine's terminal.
            ("TERM", "xterm-kitty"),
            ("COLORTERM", "24bit"),
            ("TERM_PROGRAM", "Apple_Terminal"),
            ("TERM_PROGRAM_VERSION", "455"),
            ("HC_TERMINAL_ID", ""),
            ("HC_TERMINAL_SOCKET", ""),
            // The name of the program the shell ran last: the capture command itself.
            ("_", "/usr/local/bin/tenawa"),
        ];
        let env =
            window_environment(window.iter().map(|(key, value)| ((*key).to_string(), (*value).to_string())));
        let expected: BTreeMap<String, String> = [
            ("HOME", "/h"),
            ("PATH", "/usr/bin:/bin"),
            ("LANG", "ko_KR.UTF-8"),
            ("MY_SETTING", "a b=c"),
            ("EMPTY", ""),
            // The inner shell takes the window shell's place: it counts itself again.
            ("SHLVL", "0"),
            ("PWD", "/w"),
        ]
        .iter()
        .map(|(key, value)| ((*key).to_string(), (*value).to_string()))
        .collect();
        assert_eq!(env, expected);
    }

    #[test]
    fn the_shell_level_is_only_lowered_when_it_is_a_number() {
        let level = |value: &str| {
            window_environment([("SHLVL".to_string(), value.to_string())]).remove("SHLVL").unwrap()
        };
        assert_eq!(level("3"), "2");
        assert_eq!(level("0"), "0");
        assert_eq!(level("deep"), "deep");
        assert_eq!(level(""), "");
    }
}
