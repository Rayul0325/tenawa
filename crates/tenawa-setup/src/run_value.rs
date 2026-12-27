//! Windows: the value of the account's `Run` key that starts the service when
//! the person signs in.
//!
//! ```text
//! HKCU\Software\Microsoft\Windows\CurrentVersion\Run
//!     tenawa    REG_SZ    "<full path of tenawa.exe>" serve --detach
//! ```
//!
//! It is written, asked about and deleted with `reg.exe`, found through the
//! `PATH` of the place and run through its boundary, so that a test whose
//! `PATH` holds a stand-in cannot reach the registry.
//!
//! **Only a value that holds, exactly, a text the setup record names is
//! setup's** ([`Value::Ours`]); only that one is written over or deleted. The
//! comparison is made by `reg.exe` itself (`/f <text> /d /e /c`: in the data,
//! the whole of it, case and all), never by reading data back: `reg.exe`
//! writes in the console's code page, where a path with a name in Hangul does
//! not come back as it was. Never with `/t`: the real `reg.exe` then ignores
//! the text and answers with every value.
//!
//! **No answer is not "absent".** `reg.exe` ends with 1 both when nothing
//! matches and when it fails, so "there is no value" is only what a listing of
//! the whole key says that ended with 0 and names no `tenawa`.
//!
//! **Only what is known is said.** A failure before anything was changed
//! ([`RunValueError::NoAnswer`] and those above it) may say that nothing was.
//! Once `reg.exe` was told to write or delete, the value may hold anything:
//! [`RunValueError::Failed`] and [`RunValueError::Unconfirmed`] say that it is
//! not known, and [`RunValueError::NotAsAsked`] is only for what was asked and
//! answered. The record of what setup wrote stays in all three.
//!
//! **What `reg.exe` prints is never passed on.** The listing holds the values
//! of other programs; nothing of any output, of a failure or of a run that
//! took too long, is kept in a value of this module.

use crate::boundary::{Ran, RunError};
use crate::made::{self, Unreadable};
use crate::place::Place;
use std::path::{Path, PathBuf};
use std::time::Duration;

/// The key the value is in.
pub const RUN_KEY: &str = r"HKCU\Software\Microsoft\Windows\CurrentVersion\Run";
/// The name of the value.
pub const VALUE_NAME: &str = "tenawa";
/// The longest command a `Run` value may hold (in the UTF-16 units Windows
/// counts in): Windows does not run a longer one.
pub const MAX_COMMAND: usize = 260;

// The switches of `reg.exe`. Put together from the sign and the letter: a text that begins with
// that sign and a letter is what this crate's test of paths written into the code looks for
// (`tests/boundary.rs`), and a switch is no path.
const FIND: &str = concat!('/', "f");
const IN_DATA: &str = concat!('/', "d");
const WHOLE: &str = concat!('/', "e");
const WITH_CASE: &str = concat!('/', "c");
pub(crate) const NAMED: &str = concat!('/', "v");
/// (The same word as [`FIND`]: in `add` and `delete` it means "do not ask".)
const FORCE: &str = FIND;
/// (The same word as [`IN_DATA`]: in `add` it gives the data.)
const DATA: &str = IN_DATA;

/// What follows the quoted program in the value.
const ARGUMENTS: &str = " serve --detach";
/// How long one run of `reg.exe` may take.
const REG_LIMIT: Duration = Duration::from_secs(30);

/// What the value is now.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Value {
    /// It holds a text the setup record names (given here): setup's own.
    Ours(String),
    /// A value named `tenawa` is there that holds nothing the record names:
    /// somebody else's, or changed since setup wrote it.
    NotOurs,
    /// The key was listed and has no value of that name.
    Absent,
    /// It is not known.
    NoAnswer(NoAnswer),
}

/// Why `reg.exe` gave no answer, or did not do what it was asked.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum NoAnswer {
    #[error("`reg.exe` was not found on PATH")]
    NotFound,
    /// What the system said when the program was to be started or watched.
    #[error("`reg.exe` could not be run: {0}")]
    NotRun(String),
    #[error("`reg.exe` did not finish in time")]
    TimedOut,
    #[error("`reg.exe` ended with {}", code_words(.0))]
    Failed(Option<i32>),
}

fn code_words(code: &Option<i32>) -> String {
    code.map_or_else(|| "no exit code".to_string(), |code| format!("exit code {code}"))
}

/// Why who can write a program or its folder could not be told.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum AccessProblem {
    #[error("it is not there")]
    Missing,
    #[error("access to its security settings was denied")]
    Denied,
    /// The access list was not read, or holds what tenawa does not understand.
    #[error("its access list could not be read")]
    NotRead,
    /// What the system said.
    #[error("{0}")]
    System(String),
}

impl From<std::io::Error> for AccessProblem {
    fn from(error: std::io::Error) -> AccessProblem {
        match error.kind() {
            std::io::ErrorKind::NotFound => AccessProblem::Missing,
            std::io::ErrorKind::PermissionDenied => AccessProblem::Denied,
            std::io::ErrorKind::InvalidData => AccessProblem::NotRead,
            _ => AccessProblem::System(error.to_string()),
        }
    }
}

/// Why the value was not written or not taken away.
///
/// [`Failed`](Self::Failed), [`Unconfirmed`](Self::Unconfirmed),
/// [`NotAsAsked`](Self::NotAsAsked), [`WrittenNotTidied`](Self::WrittenNotTidied)
/// and [`DeletedNotTidied`](Self::DeletedNotTidied) come after `reg.exe` was told
/// to change the value; all the others come when nothing was changed in it.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum RunValueError {
    /// The setup record cannot be read: nothing was asked or changed.
    #[error("{0}, so nothing was written or deleted")]
    RecordUnreadable(Unreadable),
    /// The setup record could not be written (what the system said), and the
    /// value was not changed.
    #[error("the setup record could not be written: {0}")]
    Record(String),
    /// The value was written and seen to be there; the setup record, which
    /// still names the older text beside the new one, could not be tidied.
    #[error(
        "the value `{VALUE_NAME}` in {RUN_KEY} was written, but the setup record could not be tidied afterwards: {0}"
    )]
    WrittenNotTidied(String),
    /// The value was deleted and seen to be gone; the setup record could not
    /// be told.
    #[error(
        "the value `{VALUE_NAME}` in {RUN_KEY} was deleted, but the setup record could not be tidied afterwards: {0}"
    )]
    DeletedNotTidied(String),
    /// The program's path cannot be put into the value: it is not a full
    /// path, not text, or holds a quote or a control character.
    #[error("the path of the tenawa program cannot be written into a `Run` value")]
    Unwritable,
    /// The command would be longer than Windows runs.
    #[error(
        "the command for the `Run` value is {0} characters long, more than the {MAX_COMMAND} that Windows runs"
    )]
    TooLong(usize),
    /// Another account may be able to write the program or its folder: what
    /// would run at every sign-in would then be that account's to choose. ("May
    /// be": deny entries of the access list are not weighed.)
    #[error("another account may be able to write {}, so it was not set to start at sign-in", .0.display())]
    WritableByOthers(PathBuf),
    /// Who can write the program or its folder could not be read.
    #[error("who can write {} could not be read ({problem}), so it was not set to start at sign-in", .path.display())]
    AccessUnknown { path: PathBuf, problem: AccessProblem },
    /// A value named `tenawa` is there that is not setup's: it was left.
    #[error(
        "the value `{VALUE_NAME}` in {RUN_KEY} is not one that setup wrote, or it was changed since, so it was left as it is"
    )]
    NotOurs,
    /// It is not known what the value is: nothing was changed.
    #[error(
        "it could not be asked what the value `{VALUE_NAME}` in {RUN_KEY} holds ({0}), so nothing was changed"
    )]
    NoAnswer(NoAnswer),
    /// `reg.exe` was told to write or delete and did not say that it did. It
    /// may have done it all the same: what the value holds is to be asked again.
    #[error(
        "`reg.exe` did not report that the value `{VALUE_NAME}` in {RUN_KEY} was written or deleted ({0}), so what it holds now is not known"
    )]
    Failed(NoAnswer),
    /// `reg.exe` said that it did, and asking afterwards did not settle whether
    /// the value is as it should be.
    #[error(
        "`reg.exe` reported success, but it could not be confirmed afterwards that the value `{VALUE_NAME}` in {RUN_KEY} is as it should be ({0})"
    )]
    Unconfirmed(NoAnswer),
    /// `reg.exe` said that it did, was asked, and answered that the value is
    /// not as it should be: not there, of another shape, or still there.
    #[error("`reg.exe` reported success, but the value `{VALUE_NAME}` in {RUN_KEY} is not as it should be")]
    NotAsAsked,
}

/// What [`register`] did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Registered {
    /// The text the value holds.
    pub command: String,
    /// Whether it was written now (it was missing or held an older text).
    pub wrote: bool,
}

/// What [`remove`] did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Removed {
    /// Whether the value was there (it is deleted now).
    pub existed: bool,
}

/// The text the value holds for the program of this place. Refused when the
/// path cannot be written or the command is too long.
pub fn command(place: &Place<'_>) -> Result<String, RunValueError> {
    let program = place
        .program
        .to_str()
        .filter(|path| place.program.is_absolute() && !path.contains(|c: char| c == '"' || c.is_control()))
        .ok_or(RunValueError::Unwritable)?;
    let command = format!("\"{program}\"{ARGUMENTS}");
    let length = command.encode_utf16().count();
    if length > MAX_COMMAND {
        return Err(RunValueError::TooLong(length));
    }
    Ok(command)
}

/// The command with which a person looks at what the value holds.
pub fn query_command() -> String {
    format!("reg query \"{RUN_KEY}\" /v {VALUE_NAME}")
}

/// The command a person types to delete the value.
pub fn delete_command() -> String {
    format!("reg delete \"{RUN_KEY}\" /v {VALUE_NAME} /f")
}

/// Run `reg.exe`. Only an exit code and, for the caller in this module to look
/// at and drop, the output come back.
pub(crate) fn reg(place: &Place<'_>, args: &[&str]) -> Result<Ran, NoAnswer> {
    let program = place.find("reg").ok_or(NoAnswer::NotFound)?;
    place.run(&program, args, REG_LIMIT).map_err(|error| match error {
        // (What it had printed until then may hold other programs' values.)
        RunError::TimedOut { .. } => NoAnswer::TimedOut,
        RunError::Start { problem, .. } => NoAnswer::NotRun(problem),
    })
}

/// Search the data of the key for exactly `text`: the exit code, and whether
/// the value `tenawa`, a plain text (`REG_SZ`), was among what was found. With
/// another code than 0 the answer "no" may as well be a failure (`reg.exe` ends
/// with 1 for both): the listing is asked then.
fn search(place: &Place<'_>, text: &str) -> Result<(Option<i32>, bool), NoAnswer> {
    let ran = reg(place, &["query", RUN_KEY, FIND, text, IN_DATA, WHOLE, WITH_CASE])?;
    // A value's line: four spaces, name, four spaces, type, four spaces, data.
    let ours = format!("    {VALUE_NAME}    REG_SZ    ");
    let found = ran.ok() && ran.stdout.lines().any(|line| line.starts_with(&ours));
    Ok((ran.code, found))
}

/// Whether the key holds a value of the name (of any case: the registry has
/// none), asked by listing the whole key.
fn listed(place: &Place<'_>) -> Result<bool, NoAnswer> {
    let ran = reg(place, &["query", RUN_KEY])?;
    if !ran.ok() {
        return Err(NoAnswer::Failed(ran.code));
    }
    Ok(ran.stdout.lines().any(|line| {
        line.strip_prefix("    ")
            .and_then(|value| value.split("    ").next())
            .is_some_and(|name| name.eq_ignore_ascii_case(VALUE_NAME))
    }))
}

fn ask(place: &Place<'_>, recorded: &[String]) -> Result<Value, NoAnswer> {
    for text in recorded {
        if search(place, text)?.1 {
            return Ok(Value::Ours(text.clone()));
        }
    }
    Ok(if listed(place)? { Value::NotOurs } else { Value::Absent })
}

/// What the value is now. Reads only. `Err` when the setup record, which says
/// what is setup's, cannot be read.
pub fn value(place: &Place<'_>) -> Result<Value, Unreadable> {
    let recorded = made::run_values(place)?;
    Ok(ask(place, &recorded).unwrap_or_else(Value::NoAnswer))
}

/// Ask `reg.exe` to write or delete: `Ok` only for exit code 0.
fn change(place: &Place<'_>, args: &[&str]) -> Result<(), RunValueError> {
    let ran = reg(place, args).map_err(RunValueError::Failed)?;
    if ran.ok() { Ok(()) } else { Err(RunValueError::Failed(NoAnswer::Failed(ran.code))) }
}

/// After an `add` that reported success: is the value there with `text`?
/// [`RunValueError::NotAsAsked`] only when `reg.exe` answered that it is not.
fn confirm_written(place: &Place<'_>, text: &str) -> Result<(), RunValueError> {
    match search(place, text).map_err(RunValueError::Unconfirmed)? {
        (_, true) => Ok(()),
        // It searched, and the value of this name is not among what holds the text.
        (Some(0), false) => Err(RunValueError::NotAsAsked),
        // Nothing matches, or the search failed: only a listing without the name
        // says for certain that the value is not there.
        (code, false) => {
            if listed(place).map_err(RunValueError::Unconfirmed)? {
                Err(RunValueError::Unconfirmed(NoAnswer::Failed(code)))
            } else {
                Err(RunValueError::NotAsAsked)
            }
        }
    }
}

/// Refuse when somebody else may be able to write the program or the folder it is in
/// (and, where the path goes through a link, what it leads to), or when that
/// cannot be told.
fn check_who_can_write(place: &Place<'_>) -> Result<(), RunValueError> {
    let unknown = |path: &Path, problem: std::io::Error| RunValueError::AccessUnknown {
        path: path.to_path_buf(),
        problem: problem.into(),
    };
    let real = std::fs::canonicalize(&place.program).map_err(|error| unknown(&place.program, error))?;
    let mut looked: Vec<&Path> = Vec::new();
    for file in [place.program.as_path(), real.as_path()] {
        for path in [Some(file), file.parent()].into_iter().flatten() {
            if looked.contains(&path) {
                continue;
            }
            looked.push(path);
            match place.boundary.writable_by_others(path) {
                Ok(false) => {}
                Ok(true) => return Err(RunValueError::WritableByOthers(path.to_path_buf())),
                Err(error) => return Err(unknown(path, error)),
            }
        }
    }
    Ok(())
}

/// Set the service to start at sign-in: write the value, when it is absent or
/// setup's own. Doing it twice writes once. The text is recorded before it is
/// written, and an older recorded text is forgotten only after the value is
/// seen to hold the new one. Nothing is started now.
pub fn register(place: &Place<'_>) -> Result<Registered, RunValueError> {
    let command = command(place)?;
    check_who_can_write(place)?;
    let recorded = made::run_values(place).map_err(RunValueError::RecordUnreadable)?;
    let record = |error: std::io::Error| RunValueError::Record(error.to_string());
    match ask(place, &recorded).map_err(RunValueError::NoAnswer)? {
        Value::NotOurs => return Err(RunValueError::NotOurs),
        Value::NoAnswer(problem) => return Err(RunValueError::NoAnswer(problem)),
        Value::Ours(there) if there == command => {
            made::keep_only_run_value(place, &command).map_err(record)?;
            return Ok(Registered { command, wrote: false });
        }
        Value::Ours(_) | Value::Absent => {}
    }
    made::remember_run_value(place, &command).map_err(record)?;
    // (`reg add` makes a REG_SZ value when no type is named.)
    change(place, &["add", RUN_KEY, NAMED, VALUE_NAME, DATA, &command, FORCE])?;
    confirm_written(place, &command)?;
    made::keep_only_run_value(place, &command)
        .map_err(|error| RunValueError::WrittenNotTidied(error.to_string()))?;
    Ok(Registered { command, wrote: true })
}

/// Take the value away when it is setup's. An absent value is nothing to do;
/// one that is not setup's, or an unknown one, is left and is a failure.
pub fn remove(place: &Place<'_>) -> Result<Removed, RunValueError> {
    let recorded = made::run_values(place).map_err(RunValueError::RecordUnreadable)?;
    let existed = match ask(place, &recorded).map_err(RunValueError::NoAnswer)? {
        Value::NotOurs => return Err(RunValueError::NotOurs),
        Value::NoAnswer(problem) => return Err(RunValueError::NoAnswer(problem)),
        Value::Absent => false,
        Value::Ours(_) => {
            change(place, &["delete", RUN_KEY, NAMED, VALUE_NAME, FORCE])?;
            if listed(place).map_err(RunValueError::Unconfirmed)? {
                return Err(RunValueError::NotAsAsked);
            }
            true
        }
    };
    made::forget_run_values(place).map_err(|error| {
        let problem = error.to_string();
        if existed { RunValueError::DeletedNotTidied(problem) } else { RunValueError::Record(problem) }
    })?;
    Ok(Removed { existed })
}

/// The program the value starts, when the value is setup's now; `None` in
/// every other case. Reads only. With nothing recorded no value can be setup's,
/// and `reg.exe` is not run.
pub(crate) fn program_of_our_value(place: &Place<'_>) -> Option<PathBuf> {
    let recorded = made::run_values(place).ok()?;
    if recorded.is_empty() {
        return None;
    }
    let Ok(Value::Ours(command)) = ask(place, &recorded) else { return None };
    let program = command.strip_prefix('"')?.strip_suffix(ARGUMENTS)?.strip_suffix('"')?;
    Some(PathBuf::from(program))
}
