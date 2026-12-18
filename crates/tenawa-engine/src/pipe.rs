//! Talking to the engine over its named pipe on Windows, and only to a pipe
//! that is the engine of the account that asks (decision 0100).
//!
//! The rule and the reading of the bytes are in [`crate::pipe_trust`] and are
//! tested on every platform. What is here opens the pipe and gathers the
//! facts the rule needs, from the OPEN handle and before a byte is written:
//!
//! - the pipe is opened with the right to read its security
//!   (`READ_CONTROL`) and at the identification level of impersonation
//!   (`SECURITY_IDENTIFICATION`, stated here and not left to a default: the
//!   engine can learn who this process is, it cannot act as it);
//! - the owner and the access list are read from that handle;
//! - a pipe that fails the rule is closed without a byte, and the error says
//!   so (for `doctor`), without the name of any other account;
//! - a pipe that Windows refuses to open for this account is another
//!   account's engine: "not this one", not an error.
//!
//! The name is never computed: the engine drops characters of the account's
//! name. `HC_SOCKET` names a pipe outright; otherwise the pipes named
//! `herdr-core-<anything>-<session>.sock` are looked at and the one that
//! passes is used (more than one passing is refused).
//!
//! Every `unsafe` here is one call with a `// SAFETY:` comment.

use crate::error::EngineError;
use crate::pipe_trust::{
    Caller, Choice, Outcome, PipeFacts, PipeLook, PipeRefusal, PipeTarget, Verdict, candidates, choose,
    exact_pipe_denied_reason, facts_from_descriptor, judge, no_pipe_usable_reason, refusal_of_choice,
    target_of,
};
use std::fs::{File, OpenOptions};
use std::os::windows::fs::OpenOptionsExt;
use std::os::windows::io::{AsRawHandle, IntoRawHandle, RawHandle};
use std::path::Path;
use std::time::{Duration, Instant};
use tokio::net::windows::named_pipe::NamedPipeClient;
use windows_sys::Win32::Foundation::{
    ERROR_ACCESS_DENIED, ERROR_FILE_NOT_FOUND, ERROR_PIPE_BUSY, GENERIC_READ, GENERIC_WRITE,
};
use windows_sys::Win32::Storage::FileSystem::{FILE_FLAG_OVERLAPPED, READ_CONTROL, SECURITY_IDENTIFICATION};

/// How long a pipe that is busy (all its instances in use) is tried again.
const BUSY_LIMIT: Duration = Duration::from_secs(10);
/// How long to wait between two tries of a busy pipe.
const BUSY_PAUSE: Duration = Duration::from_millis(10);

/// The words of a reading that fails (the engine's pipe speaks of "the security of the pipe" and
/// says the first bytes it got).
const WORDING: tenawa_win::Wording =
    tenawa_win::Wording { what: "the security of the pipe", first_bytes: true };

/// The account and the elevation of this process, read once (by `tenawa-win`, the one place that
/// opens the access token).
pub fn caller() -> Result<&'static Caller, String> {
    tenawa_win::caller()
}

/// The facts the rule needs, read from the object that `handle` is open on.
/// The handle must have been opened with the right `READ_CONTROL`.
pub fn facts_of_handle(handle: RawHandle) -> Result<PipeFacts, String> {
    let caller = caller()?;
    let (descriptor, trace) = tenawa_win::security_descriptor(handle, WORDING)?;
    facts_from_descriptor(&descriptor, caller).map_err(|why| format!("{why} ({trace})"))
}

/// The rule applied to the object that `handle` is open on. `Err` says what
/// could not be read; the callers treat it as a refusal.
pub fn verdict_of_handle(handle: RawHandle) -> Result<Verdict, String> {
    let facts = facts_of_handle(handle)?;
    Ok(judge(&facts, caller()?.elevated))
}

/// What opening one pipe came to.
enum Opened {
    File(File),
    Busy,
    /// Windows refused: another account's engine.
    Denied,
    Gone,
    Failed(std::io::Error),
}

fn open_pipe(name: &str) -> Opened {
    let path = format!(r"\\.\pipe\{name}");
    let result = OpenOptions::new()
        .access_mode(GENERIC_READ | GENERIC_WRITE | READ_CONTROL)
        .custom_flags(FILE_FLAG_OVERLAPPED)
        .security_qos_flags(SECURITY_IDENTIFICATION)
        .open(path);
    match result {
        Ok(file) => Opened::File(file),
        Err(error) => match error.raw_os_error().map(|code| code as u32) {
            Some(ERROR_PIPE_BUSY) => Opened::Busy,
            Some(ERROR_ACCESS_DENIED) => Opened::Denied,
            Some(ERROR_FILE_NOT_FOUND) => Opened::Gone,
            _ => Opened::Failed(error),
        },
    }
}

/// What one try at connecting came to.
enum Attempt {
    Ready(File),
    /// Undecided because a pipe is busy; `another_passed` says whether a pipe had passed the rule.
    Busy {
        another_passed: bool,
    },
    /// No pipe is there (yet): the error is what a connection says of it.
    Absent(EngineError),
    /// A pipe holds the name and cannot be used: the error is what a connection says (it may name the
    /// pipe), the refusal is the same said in kinds and counts only.
    Failed(EngineError, PipeRefusal),
}

/// A pipe that is open and has passed the rule, or why it did not.
fn check(file: File) -> Result<File, String> {
    match verdict_of_handle(file.as_raw_handle()) {
        Ok(Verdict::Trust) => Ok(file),
        Ok(Verdict::Refuse(reason)) => Err(format!("{} (nothing was sent to it)", reason.describe())),
        Err(why) => Err(format!("it could not be checked: {why} (nothing was sent to it)")),
    }
}

fn try_exact(name: &str) -> Attempt {
    match open_pipe(name) {
        Opened::File(file) => match check(file) {
            Ok(file) => Attempt::Ready(file),
            Err(why) => Attempt::Failed(
                EngineError::down(format!(
                    "a pipe named `{name}` exists and is not the engine of this account: {why}"
                )),
                PipeRefusal::Unusable { not_the_engine: 1, denied: 0, first: why },
            ),
        },
        Opened::Busy => Attempt::Busy { another_passed: false },
        Opened::Denied => Attempt::Failed(
            EngineError::down(exact_pipe_denied_reason(name)),
            PipeRefusal::Unusable { not_the_engine: 0, denied: 1, first: String::new() },
        ),
        Opened::Gone => Attempt::Absent(EngineError::down(format!("no pipe named `{name}` exists"))),
        Opened::Failed(error) => Attempt::Failed(
            EngineError::down(format!("the pipe `{name}`: {error}")),
            PipeRefusal::Other(format!("it could not be opened: {error}")),
        ),
    }
}

/// The names of the pipes that exist, or why they cannot be listed.
fn pipe_names() -> Result<Vec<String>, String> {
    std::fs::read_dir(r"\\.\pipe\")
        .map(|entries| {
            entries
                .filter_map(Result::ok)
                .map(|entry| entry.file_name().to_string_lossy().into_owned())
                .collect()
        })
        .map_err(|error| format!("the pipes of this computer cannot be listed: {error}"))
}

fn try_session(session: &str) -> Attempt {
    let names = match pipe_names() {
        Ok(names) => names,
        Err(why) => return Attempt::Failed(EngineError::down(why.clone()), PipeRefusal::Other(why)),
    };
    let found = candidates(&names, session);
    if found.is_empty() {
        return Attempt::Absent(EngineError::down(format!(
            "no pipe of the engine's name shape exists for the session `{session}`"
        )));
    }
    let mut files: Vec<Option<File>> = Vec::new();
    let mut outcomes: Vec<Outcome> = Vec::new();
    let mut first_refusal = String::new();
    for name in &found {
        let (outcome, file) = match open_pipe(name) {
            Opened::File(file) => match check(file) {
                Ok(file) => (Outcome::Trusted, Some(file)),
                Err(why) => {
                    if first_refusal.is_empty() {
                        first_refusal = why;
                    }
                    (Outcome::NotTheEngine, None)
                }
            },
            Opened::Busy => (Outcome::Busy, None),
            Opened::Denied => (Outcome::Denied, None),
            Opened::Gone => (Outcome::Gone, None),
            Opened::Failed(error) => {
                if first_refusal.is_empty() {
                    first_refusal = format!("it could not be opened: {error}");
                }
                (Outcome::Unopenable, None)
            }
        };
        outcomes.push(outcome);
        files.push(file);
    }
    let choice = choose(&outcomes);
    let refusal = refusal_of_choice(choice, &first_refusal);
    match choice {
        Choice::Use(at) => files.swap_remove(at).map_or_else(
            || {
                Attempt::Failed(
                    EngineError::down("a pipe that passed the rule was lost"),
                    PipeRefusal::Other("a pipe that passed the rule was lost".to_string()),
                )
            },
            Attempt::Ready,
        ),
        // Nothing was sent to any of them: every file opened here is closed when this returns.
        Choice::Busy { a_pipe_passed } => Attempt::Busy { another_passed: a_pipe_passed },
        Choice::Ambiguous => Attempt::Failed(
            EngineError::down(format!(
                "more than one pipe of this account fits the session `{session}`; name the one you mean in HC_SOCKET (nothing was sent)"
            )),
            refusal.unwrap_or_else(|| PipeRefusal::Other("the choice of a pipe failed".to_string())),
        ),
        Choice::NoneUsable { not_the_engine, denied } => {
            let error =
                EngineError::down(no_pipe_usable_reason(session, &first_refusal, not_the_engine, denied));
            // Every one of them went away between the listing and the opening: nothing is there now.
            if outcomes.iter().all(|outcome| *outcome == Outcome::Gone) {
                Attempt::Absent(error)
            } else {
                Attempt::Failed(
                    error,
                    refusal.unwrap_or(PipeRefusal::Unusable { not_the_engine, denied, first: first_refusal }),
                )
            }
        }
    }
}

/// Look at the pipe that `path` stands for (the same reading of the path as [`connect`]), once: no
/// waiting, and no byte sent whatever is found.
pub(crate) fn look(path: &Path) -> PipeLook {
    let text = path.to_string_lossy().into_owned();
    let target = match target_of(&text) {
        Ok(target) => target,
        // (The words of the error carry the configured path: they are not repeated.)
        Err(_) => {
            return PipeLook::Refused(PipeRefusal::Other(
                "the pipe the configuration names is not a path of a pipe that this client reads".to_string(),
            ));
        }
    };
    let attempt = match &target {
        PipeTarget::Exact(name) => try_exact(name),
        PipeTarget::Session(session) => try_session(session),
    };
    match attempt {
        // The file is dropped, and so the pipe is closed, with nothing written to it.
        Attempt::Ready(_file) => PipeLook::Trusted,
        Attempt::Busy { .. } => PipeLook::Busy,
        Attempt::Absent(_) => PipeLook::Absent,
        Attempt::Failed(_, refusal) => PipeLook::Refused(refusal),
    }
}

/// Open the engine's pipe, check it, and hand it over to tokio. Must be
/// called inside a tokio runtime.
pub(crate) async fn connect(path: &Path) -> Result<NamedPipeClient, EngineError> {
    let text = path.to_string_lossy().into_owned();
    let target = target_of(&text).map_err(EngineError::down)?;
    let started = Instant::now();
    let file = loop {
        let attempt = match &target {
            PipeTarget::Exact(name) => try_exact(name),
            PipeTarget::Session(session) => try_session(session),
        };
        match attempt {
            Attempt::Ready(file) => break file,
            Attempt::Absent(error) | Attempt::Failed(error, _) => return Err(error),
            Attempt::Busy { another_passed } if started.elapsed() >= BUSY_LIMIT => {
                // Nothing was sent. The engine is "down" for the caller: which pipe is the engine's is not known.
                return Err(EngineError::down(if another_passed {
                    format!(
                        "a pipe of this account passed the check but another pipe of the same name shape stayed busy for {BUSY_LIMIT:?}, so which one is the engine's is not known (nothing was sent)"
                    )
                } else {
                    format!("the engine's pipe stayed busy for {BUSY_LIMIT:?} (nothing was sent)")
                }));
            }
            Attempt::Busy { .. } => tokio::time::sleep(BUSY_PAUSE).await,
        }
    };
    let raw = file.into_raw_handle();
    // SAFETY: `raw` is the open, overlapped handle of a pipe that has just been taken out of `file`, so
    // nothing else owns or closes it; tokio takes it over (the call is made inside a runtime).
    #[allow(unsafe_code)]
    let client = unsafe { NamedPipeClient::from_raw_handle(raw) };
    client.map_err(|error| EngineError::down(format!("the pipe could not be given to the runtime: {error}")))
}
