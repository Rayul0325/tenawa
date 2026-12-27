//! What setup itself did, remembered so that taking it away again removes
//! exactly that.
//!
//! A file in tenawa's data folder ([`RECORD_FILE`]) holds one entry per
//! line, a word and its values separated by tabs:
//!
//! | Entry | Means |
//! |---|---|
//! | `made <path>` | a start-up file or a folder setup created because it was not there |
//! | `line <path>` | a start-up file setup put the capture line into |
//! | `engine-start picked <value>` or `engine-start chosen` | the `engine_start` setup picked from whether the Herdr app is there, or that it was given as an option |
//! | `funnel <port> <path>` | the Tailscale funnel setup itself turned on: its HTTPS port and path |
//! | `funnel-to <port> <path> <local port>` | where that funnel forwards to: the local port it was turned on for. It carries the HTTPS port and the path too, and it must directly follow the `funnel` line to belong to it: an earlier binary (read in its code, not run) forgets only the `funnel` line and writes a new one at the end, so a line it leaves behind never directly follows a `funnel` line it wrote, and is read as no local port. An earlier binary leaves the line alone |
//! | `tunnel <address>` | the Cloudflare tunnel's auto-start entry setup itself wrote, and the address it is for |
//! | `address none` | "no outside address" was the answer given to setup, and none was made since |
//! | `loaded service` or `loaded tunnel` | that auto-start entry was loaded (or enabled) by setup, and has not been unloaded since |
//! | `run-value <text>` | Windows: a text setup wrote, or is about to write, into the account's `Run` value (see [`crate::run_value`]). Written **before** the value; an older text stays until the new one is in place |
//! | `engine-placed file <sha256> <path>`, `engine-placed link <sha256> <target> <path>`, `engine-placed folder <path>` | one thing a run of setup created when it installed the engine (also when the engine then did not answer): a file with what it held, a link with where it leads and what was there, a folder. What was there before is not listed. Uninstall names an entry only while it is still exactly that; setup drops the lines that no longer hold. Nothing is deleted or decided by it |
//! | `linger turned-on` | lingering of the person's account was seen off before setup registered the service and on after it waited for it (Linux): setup never turns it on; the engine's own guide says that the engine does. Uninstall says that it stays on and how to turn it off; nothing ever deletes or reverses it. A record without this line (every earlier record) reads as "not seen" |
//!
//! - When the capture line or an auto-start entry is taken away, a
//!   start-up file that is empty now, or a folder that is empty now, is
//!   deleted **only when it is `made`**. One that was there before stays,
//!   empty as it may be (an empty `.zshrc` somebody made on purpose, an
//!   empty `~/Library/LaunchAgents`, an empty `~/.config`).
//! - Switching capture off looks at every `line` file as well as at the
//!   files the environment names now, so a `ZDOTDIR` or `XDG_CONFIG_HOME`
//!   that changed in between does not leave a line behind.
//! - Only a `funnel` is ever turned off again, exactly that one; a funnel
//!   that was there before setup is the person's. It is recognised by the
//!   place it was turned on at (HTTPS port and path) **and** the local port
//!   it forwards to (`funnel-to`), whatever `[remote] port` says now. A
//!   record of an earlier version has no local port: a funnel on at that
//!   place that forwards anywhere but to the present port is then of nobody
//!   known, and it is left on, with the record ([`RecordedFunnel`]).
//! - A `funnel` and a `tunnel` are written down the moment setup turns them
//!   on, before the address is kept in the settings: when that later step
//!   fails, the record is what lets a later run, or uninstall, turn them
//!   off again.
//!
//! - `loaded` is what tenawa knows about an auto-start entry when the
//!   service manager cannot be asked. It decides on Linux only, and never
//!   alone: a unit that setup did not enable (no `loaded` line: not since
//!   the entry was last taken away) **and** that nothing enables now (no
//!   link to it in a `*.wants` or `*.requires` folder of the user unit
//!   folder) has its file deleted; one that setup enabled stays until
//!   systemd can be told. On macOS an agent file is a standing order that
//!   launchd loads at the next login, whatever the record says: with
//!   nobody to ask it always stays. See [`crate::autostart`].
//!
//! The record is read, changed and written while a lock is held (a lock
//! file next to it, [`RECORD_LOCK`]), and written in one step: two commands
//! at the same time do not lose each other's entries, and what is in the
//! record is what `uninstall` undoes.
//!
//! A path is remembered by its full path, as text; a path that cannot be
//! one line (it is not text, or holds a line break) is never remembered,
//! and so never deleted. When the file is lost (the data folder was deleted
//! by hand), nothing is deleted on its account: an emptied file and an
//! empty folder stay, and a funnel is left on.
//!
//! A person may edit the file by hand (the words for a Tailscale that is out
//! of reach ask for it), so a byte order mark and CRLF line ends are read, and
//! a line that begins with a word this version knows but cannot be understood
//! is not passed over: it would read as "setup did not do that". Empty lines
//! are passed over, and a line with a word of another version is kept.
//!
//! **A record that cannot be read is not an empty record.** Only a file
//! that is not there is empty. A file that is there and cannot be read (a
//! permission, a folder in its place, bytes that are not text, such a line) is
//! [`Unreadable`]: [`update`] writes nothing then (it would replace
//! everything that is remembered), and every place that would delete, turn
//! off or forget something because "the record does not say so" leaves it
//! and reports the failure instead. A reader that decides returns a
//! `Result`; one that only helps to say something ([`engine_start_picked`],
//! [`no_address_chosen`], [`made_paths`]) reads an unreadable record as
//! "no" and says nothing more.

use crate::files::{create_own_folder, own_lock_file, write_own_file};
use crate::place::Place;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use tenawa_core::EngineStart;

/// The record, inside tenawa's data folder.
pub const RECORD_FILE: &str = "setup-made";
/// The file next to it whose lock is held while the record is changed.
pub const RECORD_LOCK: &str = "setup-made.lock";

const MADE: &str = "made";
const LINE: &str = "line";
const ENGINE_START: &str = "engine-start";
const FUNNEL: &str = "funnel";
const FUNNEL_TO: &str = "funnel-to";
const TUNNEL: &str = "tunnel";
const ADDRESS: &str = "address";
const NONE: &str = "none";
const LOADED: &str = "loaded";
const LINGER: &str = "linger";
const TURNED_ON: &str = "turned-on";
const RUN_VALUE: &str = "run-value";
const ENGINE_PLACED: &str = "engine-placed";
const PICKED: &str = "picked";
const CHOSEN: &str = "chosen";

fn record(place: &Place<'_>) -> PathBuf {
    place.dirs.data.join(RECORD_FILE)
}

/// The setup record is there but cannot be read. It is not an empty record:
/// nothing is written to it, and nothing is deleted, turned off or forgotten
/// on its account.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("the setup record (`setup-made` in tenawa's data folder) cannot be read: {0}")]
pub struct Unreadable(UnreadableWhy);

/// Why a record that is there cannot be read.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum UnreadableWhy {
    /// The file holds bytes that are no text (UTF-8).
    #[error("its bytes are not text")]
    NotText,
    /// The system would not give it, in its own words.
    #[error("{0}")]
    System(String),
    /// A line that begins with a word this version knows, and whose value cannot be
    /// understood or that has lost its tab: its number, from 1. (The line itself is not
    /// said: it can hold an address.)
    #[error("line {0} of it cannot be understood")]
    Line(usize),
}

impl Unreadable {
    /// An unreadable record for this reason of the system (what a reader
    /// found; also what a test of the sentences that say it needs).
    pub fn because(why: impl Into<String>) -> Unreadable {
        Unreadable(UnreadableWhy::System(why.into()))
    }

    /// An unreadable record for this kind of reason.
    pub fn of(why: UnreadableWhy) -> Unreadable {
        Unreadable(why)
    }

    /// Why: the kind of reason, so that each language says it in its own words.
    pub fn why(&self) -> &UnreadableWhy {
        &self.0
    }
}

impl From<Unreadable> for io::Error {
    fn from(unreadable: Unreadable) -> io::Error {
        io::Error::new(io::ErrorKind::InvalidData, unreadable)
    }
}

/// The entries, as (word, values). A record that is not there has none; one
/// that is there and cannot be read (or is not text) is [`Unreadable`].
fn read(place: &Place<'_>) -> Result<Vec<(String, String)>, Unreadable> {
    let bytes = match fs::read(record(place)) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(Unreadable(UnreadableWhy::System(error.to_string()))),
    };
    let text = String::from_utf8(bytes).map_err(|_| Unreadable(UnreadableWhy::NotText))?;
    // An editor may save the file with a byte order mark (a person who was told to delete lines
    // of it); it is not part of the first word.
    let mut entries = Vec::new();
    for (at, line) in text.strip_prefix('\u{feff}').unwrap_or(&text).lines().enumerate() {
        // An empty line is passed over.
        let Some(first) = line.split_whitespace().next() else { continue };
        match line.split_once('\t') {
            // A word of another version is kept as it is.
            Some((word, values)) if word == first => {
                if understood(word, values) == Some(false) {
                    return Err(Unreadable(UnreadableWhy::Line(at + 1)));
                }
                entries.push((word.to_string(), values.to_string()));
            }
            // A known word that is not followed by its tab (lost, or with spaces around it).
            _ if understood(first, "").is_some() => {
                return Err(Unreadable(UnreadableWhy::Line(at + 1)));
            }
            Some((word, values)) => entries.push((word.to_string(), values.to_string())),
            None => {}
        }
    }
    Ok(entries)
}

/// Whether `values` can be understood as what follows `word`: every form any version has
/// written. `None` for a word this version does not know.
fn understood(word: &str, values: &str) -> Option<bool> {
    let fits = match word {
        MADE | LINE | RUN_VALUE => !values.is_empty(),
        ENGINE_PLACED => placed_line(values).is_some(),
        ENGINE_START => {
            values == CHOSEN
                || values == PICKED
                || values
                    .split_once('\t')
                    .is_some_and(|(how, value)| how == PICKED && EngineStart::parse(value).is_some())
        }
        FUNNEL => funnel_line(values).is_some(),
        FUNNEL_TO => funnel_to_line(values).is_some(),
        TUNNEL => values.starts_with("https://") && !values.contains(char::is_whitespace),
        ADDRESS => values == NONE,
        LOADED => values == "service" || values == "tunnel",
        LINGER => values == TURNED_ON,
        _ => return None,
    };
    // (A carriage return inside a line: line ends that were not read as line ends.)
    Some(fits && !values.contains('\r'))
}

/// The HTTPS port and the path of a `funnel` line. A path begins with `/`; a space after it is
/// an editor's, and would make it another path.
fn funnel_line(values: &str) -> Option<(u16, &str)> {
    let (port, path) = values.split_once('\t')?;
    if !path.starts_with('/') || path != path.trim_end() {
        return None;
    }
    Some((port.parse().ok()?, path))
}

/// The HTTPS port, the path and the local port of a `funnel-to` line.
fn funnel_to_line(values: &str) -> Option<(u16, &str, u16)> {
    // The local port is the last value: a path may hold a tab.
    let (rest, local) = values.rsplit_once('\t')?;
    let (port, path) = funnel_line(rest)?;
    Some((port, path, local.parse().ok()?))
}

/// Whether the record can be read: it is there and readable, or not there.
pub fn check(place: &Place<'_>) -> Result<(), Unreadable> {
    read(place).map(|_| ())
}

/// [`check`] for a command that is about to write start-up files and then
/// remember them: a record that is there as a file and cannot be read stops
/// it before it writes anything. Something that is no file at all in the
/// record's place (a folder) is a record that cannot be *written*: that is
/// left to the write, which fails and is taken back the way it always did.
pub fn check_before_writing(place: &Place<'_>) -> Result<(), Unreadable> {
    match fs::metadata(record(place)) {
        Ok(meta) if meta.is_dir() => Ok(()),
        _ => check(place),
    }
}

/// The entries to change: the one place where [`update`] refuses to go on
/// over a record that cannot be read (the error is kept as `InvalidData`).
fn read_to_change(place: &Place<'_>) -> io::Result<Vec<(String, String)>> {
    Ok(read(place)?)
}

fn write(place: &Place<'_>, entries: &[(String, String)]) -> io::Result<()> {
    let file = record(place);
    if entries.is_empty() {
        return match fs::remove_file(&file) {
            Err(error) if error.kind() != io::ErrorKind::NotFound => Err(error),
            _ => Ok(()),
        };
    }
    let text: String = entries.iter().map(|(word, values)| format!("{word}\t{values}\n")).collect();
    write_own_file(&file, text.as_bytes())
}

/// `folder` and the folders above it that are not there, nearest first.
pub(crate) fn missing_folders(folder: &Path) -> Vec<PathBuf> {
    let mut missing = Vec::new();
    let mut at = Some(folder);
    while let Some(here) = at.filter(|here| fs::symlink_metadata(here).is_err()) {
        missing.push(here.to_path_buf());
        at = here.parent();
    }
    missing
}

/// Change the entries with `change`; written only when they changed, and
/// never over a record that cannot be read ([`Unreadable`], as an
/// `io::Error` of kind `InvalidData`).
///
/// The record is read again, changed and written while its lock is held:
/// another command that changes it at the same time waits, and neither
/// loses what the other wrote. (`change` is looked at once without the
/// lock first: a change that changes nothing creates nothing, not even the
/// data folder.)
fn update(place: &Place<'_>, change: impl Fn(&mut Vec<(String, String)>)) -> io::Result<()> {
    let before = read_to_change(place)?;
    let mut entries = before.clone();
    change(&mut entries);
    if entries == before {
        return Ok(());
    }
    // The data folder, and what was missing above it, made for the record
    // are setup's too.
    let missing = missing_folders(&place.dirs.data);
    if !missing.is_empty() {
        if let Some(above) = place.dirs.data.parent() {
            fs::create_dir_all(above)?;
        }
        match create_own_folder(&place.dirs.data) {
            // Another command made it just now.
            Err(error) if error.kind() != io::ErrorKind::AlreadyExists => return Err(error),
            _ => {}
        }
    }
    let lock = own_lock_file(&place.dirs.data.join(RECORD_LOCK))?;
    lock.lock()?;
    let mut entries = read_to_change(place)?;
    change(&mut entries);
    for path in missing.iter().filter_map(|path| line(path)) {
        let entry = (MADE.to_string(), path);
        if !entries.contains(&entry) {
            entries.push(entry);
        }
    }
    // (The lock is released when `lock` goes out of scope.)
    write(place, &entries)
}

/// A path as the value of an entry. `None` for a path that cannot be one
/// (it is not a full path, not text, or holds a line break): such a path
/// is never remembered, and so never deleted.
fn line(path: &Path) -> Option<String> {
    path.to_str().filter(|text| path.is_absolute() && !text.contains(['\n', '\r'])).map(str::to_string)
}

/// The paths of the entries named `word`.
fn paths(place: &Place<'_>, word: &str) -> Result<Vec<PathBuf>, Unreadable> {
    Ok(read(place)?
        .into_iter()
        .filter(|(listed, _)| listed == word)
        .map(|(_, path)| PathBuf::from(path))
        .collect())
}

fn add(place: &Place<'_>, word: &str, added: &[PathBuf]) -> io::Result<()> {
    let added: Vec<String> = added.iter().filter_map(|path| line(path)).collect();
    update(place, |entries| {
        for path in &added {
            let entry = (word.to_string(), path.clone());
            if !entries.contains(&entry) {
                entries.push(entry);
            }
        }
    })
}

fn remove(place: &Place<'_>, word: &str, path: &Path) {
    let Some(path) = line(path) else { return };
    let _ = update(place, |entries| entries.retain(|(listed, value)| !(listed == word && *value == path)));
}

/// Remember that setup created these.
pub(crate) fn remember(place: &Place<'_>, created: &[PathBuf]) -> io::Result<()> {
    add(place, MADE, created)
}

/// Whether setup created `path`.
pub(crate) fn is_made(place: &Place<'_>, path: &Path) -> Result<bool, Unreadable> {
    let entries = read(place)?;
    Ok(line(path).is_some_and(|path| entries.iter().any(|(word, value)| word == MADE && *value == path)))
}

/// Forget that setup created `path`: it is gone, or it is the person's now.
pub(crate) fn forget(place: &Place<'_>, path: &Path) {
    remove(place, MADE, path);
}

/// Every file and folder setup created, as the record says now. Empty when
/// the record cannot be read: this is for what to say and for tests; code
/// that decides what to delete uses [`try_made_paths`].
pub fn made_paths(place: &Place<'_>) -> Vec<PathBuf> {
    paths(place, MADE).unwrap_or_default()
}

/// [`made_paths`], or why the record cannot be read.
pub fn try_made_paths(place: &Place<'_>) -> Result<Vec<PathBuf>, Unreadable> {
    paths(place, MADE)
}

/// Remember that `file` holds the capture line.
pub(crate) fn remember_line(place: &Place<'_>, file: &Path) -> io::Result<()> {
    add(place, LINE, &[file.to_path_buf()])
}

/// The start-up files setup put the capture line into.
pub(crate) fn line_files(place: &Place<'_>) -> Result<Vec<PathBuf>, Unreadable> {
    paths(place, LINE)
}

/// Forget that `file` holds the capture line: it no longer does.
pub(crate) fn forget_line(place: &Place<'_>, file: &Path) {
    remove(place, LINE, file);
}

/// The value of `engine_start` setup last picked itself (from whether the
/// Herdr app is there). `None` when it was given as an option, or setup
/// never decided it, or the record is lost or cannot be read (the value is
/// then taken for the person's own and kept).
pub fn engine_start_picked(place: &Place<'_>) -> Option<EngineStart> {
    read(place).unwrap_or_default().into_iter().find(|(word, _)| word == ENGINE_START).and_then(|(_, how)| {
        let (how, value) = how.split_once('\t')?;
        (how == PICKED).then(|| EngineStart::parse(value)).flatten()
    })
}

/// Remember how `engine_start` came about: `Some(value)` picked by setup,
/// `None` given as an option.
pub fn remember_engine_start(place: &Place<'_>, picked: Option<EngineStart>) -> io::Result<()> {
    let how = match picked {
        Some(value) => format!("{PICKED}\t{}", value.as_str()),
        None => CHOSEN.to_string(),
    };
    update(place, |entries| {
        entries.retain(|(word, _)| word != ENGINE_START);
        entries.push((ENGINE_START.to_string(), how.clone()));
    })
}

/// The Tailscale funnel setup itself turned on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct RecordedFunnel {
    /// The HTTPS port it is served on.
    pub https_port: u16,
    /// The path it is served under.
    pub path: String,
    /// The local port it was turned on for (the one it forwards to). `None`
    /// for a record of an earlier version, which did not write it down.
    pub local_port: Option<u16>,
}

/// The Tailscale funnel setup itself turned on, if the record names one.
///
/// The local port belongs to the `funnel` line only when the `funnel-to`
/// line **directly follows it** and carries the same HTTPS port and path.
/// This version writes the two lines in one step, one after the other, and
/// forgets them together. An earlier version (read in its code, not run)
/// forgets only the `funnel` line and writes a new one at the **end**, so a
/// `funnel-to` line it leaves behind never directly follows a `funnel` line
/// it wrote: it is stale, and is read as no local port (and is dropped when
/// the funnel record is written next).
pub(crate) fn funnel(place: &Place<'_>) -> Result<Option<RecordedFunnel>, Unreadable> {
    let entries = read(place)?;
    let Some((at, https_port, path)) = entries.iter().enumerate().find_map(|(at, (word, values))| {
        let (port, path) = funnel_line(values).filter(|_| word == FUNNEL)?;
        Some((at, port, path.to_string()))
    }) else {
        return Ok(None);
    };
    let local_port = entries
        .get(at + 1)
        .filter(|(word, _)| word == FUNNEL_TO)
        .and_then(|(_, values)| funnel_to_line(values))
        .and_then(|(port, there, local)| (port == https_port && there == path).then_some(local));
    Ok(Some(RecordedFunnel { https_port, path, local_port }))
}

/// Remember the funnel setup turned on (in place of one remembered before):
/// where it is served and the local port it forwards to.
pub(crate) fn remember_funnel(
    place: &Place<'_>,
    https_port: u16,
    path: &str,
    local_port: u16,
) -> io::Result<()> {
    if path.contains(['\n', '\r']) {
        return Ok(());
    }
    update(place, |entries| {
        entries.retain(|(word, _)| word != FUNNEL && word != FUNNEL_TO);
        entries.push((FUNNEL.to_string(), format!("{https_port}\t{path}")));
        entries.push((FUNNEL_TO.to_string(), format!("{https_port}\t{path}\t{local_port}")));
    })
}

/// Forget the funnel (both lines): it is off, or it is no longer setup's.
pub(crate) fn forget_funnel(place: &Place<'_>) {
    let _ = update(place, |entries| entries.retain(|(word, _)| word != FUNNEL && word != FUNNEL_TO));
}

/// The funnel and the tunnel the record names, read in one look.
pub(crate) fn funnel_and_tunnel(
    place: &Place<'_>,
) -> Result<(Option<RecordedFunnel>, Option<String>), Unreadable> {
    Ok((funnel(place)?, tunnel(place)?))
}

/// The address of the Cloudflare tunnel whose auto-start entry setup wrote.
pub(crate) fn tunnel(place: &Place<'_>) -> Result<Option<String>, Unreadable> {
    Ok(read(place)?.into_iter().find(|(word, _)| word == TUNNEL).map(|(_, address)| address))
}

/// Remember that setup writes the Cloudflare tunnel's auto-start entry, for
/// `address` (in place of one remembered before). (`address` is what
/// [`crate::outside_address`] gave: it holds no line break.)
pub(crate) fn remember_tunnel(place: &Place<'_>, address: &str) -> io::Result<()> {
    update(place, |entries| {
        entries.retain(|(word, _)| word != TUNNEL);
        entries.push((TUNNEL.to_string(), address.to_string()));
    })
}

/// Forget the tunnel's entry: it is unloaded and gone.
pub(crate) fn forget_tunnel(place: &Place<'_>) {
    let _ = update(place, |entries| entries.retain(|(word, _)| word != TUNNEL));
}

/// Whether the auto-start entry `entry` (`service` or `tunnel`) was loaded
/// or enabled by setup, and has not been unloaded since.
pub(crate) fn was_loaded(place: &Place<'_>, entry: &str) -> Result<bool, Unreadable> {
    Ok(read(place)?.iter().any(|(word, value)| word == LOADED && value == entry))
}

/// Remember that the auto-start entry `entry` is loaded (or enabled).
pub(crate) fn remember_loaded(place: &Place<'_>, entry: &str) -> io::Result<()> {
    update(place, |entries| {
        let loaded = (LOADED.to_string(), entry.to_string());
        if !entries.contains(&loaded) {
            entries.push(loaded);
        }
    })
}

/// Forget that: the entry is unloaded, or gone.
pub(crate) fn forget_loaded(place: &Place<'_>, entry: &str) {
    let _ = update(place, |entries| entries.retain(|(word, value)| !(word == LOADED && value == entry)));
}

/// Windows: the texts of the `Run` value that the record names as setup's.
pub(crate) fn run_values(place: &Place<'_>) -> Result<Vec<String>, Unreadable> {
    Ok(read(place)?.into_iter().filter(|(word, _)| word == RUN_VALUE).map(|(_, text)| text).collect())
}

/// Remember a text setup is about to write into the `Run` value, next to
/// what it wrote before. (`text` is one line.)
pub(crate) fn remember_run_value(place: &Place<'_>, text: &str) -> io::Result<()> {
    update(place, |entries| {
        let entry = (RUN_VALUE.to_string(), text.to_string());
        if !entries.contains(&entry) {
            entries.push(entry);
        }
    })
}

/// The value holds `text` now: the older texts are of no value any more.
pub(crate) fn keep_only_run_value(place: &Place<'_>, text: &str) -> io::Result<()> {
    update(place, |entries| entries.retain(|(word, value)| word != RUN_VALUE || value == text))
}

/// Forget every text of the `Run` value: there is no value any more.
pub(crate) fn forget_run_values(place: &Place<'_>) -> io::Result<()> {
    update(place, |entries| entries.retain(|(word, _)| word != RUN_VALUE))
}

/// One thing a run of setup created when it installed the engine.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlacedEntry {
    pub path: PathBuf,
    pub was: PlacedAs,
}

/// What the thing was when it was created.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PlacedAs {
    /// A file, with the SHA-256 of what it held.
    File {
        sha256: String,
    },
    /// A link: where it leads, as it is written in it, and the SHA-256 of what was there.
    Link {
        to: String,
        sha256: String,
    },
    Folder,
}

const FILE_KIND: &str = "file";
const LINK_KIND: &str = "link";
const FOLDER_KIND: &str = "folder";

/// The entry of an `engine-placed` line. The path is the last value: it may hold a tab.
fn placed_line(values: &str) -> Option<PlacedEntry> {
    let is_sha256 = |text: &str| text.len() == 64 && text.bytes().all(|byte| byte.is_ascii_hexdigit());
    let (kind, rest) = values.split_once('\t')?;
    let (was, path) = match kind {
        FOLDER_KIND => (PlacedAs::Folder, rest),
        FILE_KIND => {
            let (sha256, path) = rest.split_once('\t')?;
            if !is_sha256(sha256) {
                return None;
            }
            (PlacedAs::File { sha256: sha256.to_string() }, path)
        }
        LINK_KIND => {
            let (sha256, rest) = rest.split_once('\t')?;
            let (to, path) = rest.split_once('\t')?;
            if !is_sha256(sha256) || to.is_empty() {
                return None;
            }
            (PlacedAs::Link { to: to.to_string(), sha256: sha256.to_string() }, path)
        }
        _ => return None,
    };
    (!path.is_empty()).then(|| PlacedEntry { path: PathBuf::from(path), was })
}

/// The values of the line for `entry`. `None` for one that cannot be a line of the record.
fn placed_values(entry: &PlacedEntry) -> Option<String> {
    let path = line(&entry.path)?;
    Some(match &entry.was {
        PlacedAs::Folder => format!("{FOLDER_KIND}\t{path}"),
        PlacedAs::File { sha256 } => format!("{FILE_KIND}\t{sha256}\t{path}"),
        PlacedAs::Link { to, sha256 } => {
            if to.contains(['\t', '\n', '\r']) {
                return None;
            }
            format!("{LINK_KIND}\t{sha256}\t{to}\t{path}")
        }
    })
}

/// Whether an `engine-placed` line names one of `paths`.
fn places_one_of(word: &str, values: &str, paths: &[PathBuf]) -> bool {
    word == ENGINE_PLACED && placed_line(values).is_some_and(|entry| paths.contains(&entry.path))
}

/// Remember what a run of setup created when it installed the engine. A line for a path replaces the
/// one there was. Never forgotten by a command for its own sake: `uninstall` reads it, `--purge` reads it
/// before the record goes with the folder.
pub fn remember_engine_placed(place: &Place<'_>, placed: &[PlacedEntry]) -> io::Result<()> {
    let paths: Vec<PathBuf> = placed.iter().map(|entry| entry.path.clone()).collect();
    let lines: Vec<String> = placed.iter().filter_map(placed_values).collect();
    if lines.is_empty() {
        return Ok(());
    }
    update(place, |entries| {
        entries.retain(|(word, values)| !places_one_of(word, values, &paths));
        entries.extend(lines.iter().map(|values| (ENGINE_PLACED.to_string(), values.clone())));
    })
}

/// What setup created when it installed the engine. (None when the record cannot be read: this only
/// helps to say something, nothing is decided by it.)
pub fn engine_placed(place: &Place<'_>) -> Vec<PlacedEntry> {
    let entries = read(place).unwrap_or_default();
    let placed = entries.iter().filter(|(word, _)| word == ENGINE_PLACED);
    placed.filter_map(|(_, values)| placed_line(values)).collect()
}

/// Forget the lines for these paths.
pub fn forget_engine_placed(place: &Place<'_>, paths: &[PathBuf]) -> io::Result<()> {
    update(place, |entries| entries.retain(|(word, values)| !places_one_of(word, values, paths)))
}

/// Remember that lingering was seen off before setup registered the service
/// and on after it waited for it. Never forgotten by a command: `uninstall`
/// says it, `--purge` says it before the record goes with the folder.
pub fn remember_linger_turned_on(place: &Place<'_>) -> io::Result<()> {
    update(place, |entries| {
        let seen = (LINGER.to_string(), TURNED_ON.to_string());
        if !entries.contains(&seen) {
            entries.push(seen);
        }
    })
}

/// Whether the record says that lingering was seen turned on while setup
/// ran. (`false` when the record cannot be read: this only helps to say
/// something, nothing is decided by it.)
pub fn linger_turned_on(place: &Place<'_>) -> bool {
    read(place).unwrap_or_default().iter().any(|(word, value)| word == LINGER && value == TURNED_ON)
}

/// Whether "no outside address" was the answer given to setup, and none
/// was made since: a later run that is given no answer keeps it. (`false`
/// when the record cannot be read: the answer is then asked for again.)
pub fn no_address_chosen(place: &Place<'_>) -> bool {
    read(place).unwrap_or_default().iter().any(|(word, value)| word == ADDRESS && value == NONE)
}

/// Remember that "no outside address" was the answer given to setup.
pub fn remember_no_address(place: &Place<'_>) -> io::Result<()> {
    update(place, |entries| {
        entries.retain(|(word, _)| word != ADDRESS);
        entries.push((ADDRESS.to_string(), NONE.to_string()));
    })
}

/// Forget that answer: there is an outside address now.
pub fn forget_no_address(place: &Place<'_>) {
    let _ = update(place, |entries| entries.retain(|(word, _)| word != ADDRESS));
}

/// Create `folder` and the folders above it that are not there, and
/// remember each one that was created.
pub(crate) fn create_folders(place: &Place<'_>, folder: &Path) -> io::Result<()> {
    let missing = missing_folders(folder);
    if missing.is_empty() {
        return Ok(());
    }
    fs::create_dir_all(folder)?;
    remember(place, &missing)
}

/// Create tenawa's own two folders (owner-only) and the folders above them
/// that are not there yet, and remember each one that was created: what
/// setup made for tenawa's files is taken away again by `uninstall --purge`,
/// a folder that was there before (`~/.config`, `~/.local/share`) never.
/// (The data folder first: the record is kept in it.)
pub fn create_own_folders(place: &Place<'_>) -> io::Result<()> {
    // A folder made and not remembered would be nobody's to take away.
    check(place)?;
    for folder in [&place.dirs.data, &place.dirs.config] {
        let missing = missing_folders(folder);
        if missing.is_empty() {
            continue;
        }
        if let Some(above) = folder.parent() {
            fs::create_dir_all(above)?;
        }
        create_own_folder(folder)?;
        remember(place, &missing)?;
    }
    Ok(())
}

/// Remove `folder` and the folders above it, for as long as setup created
/// them and they are empty.
///
/// `Err` when the record cannot be read: no folder is removed then.
pub(crate) fn remove_folders(place: &Place<'_>, folder: &Path) -> Result<(), Unreadable> {
    let mut at = Some(folder);
    while let Some(here) = at {
        if !is_made(place, here)? || fs::remove_dir(here).is_err() {
            return Ok(());
        }
        forget(place, here);
        at = here.parent();
    }
    Ok(())
}

#[cfg(test)]
#[cfg(unix)]
mod tests {
    use super::*;
    use std::ffi::OsStr;
    use std::os::unix::ffi::OsStrExt;

    #[test]
    fn only_a_full_path_that_is_one_line_of_text_is_ever_remembered() {
        assert_eq!(line(Path::new("/home/me/.config")), Some("/home/me/.config".to_string()));
        // Not a full path: where it leads depends on the folder a later run is started in,
        // and what is remembered is deleted when it is empty.
        for relative in ["made/here", ".config", "./x", "~/.config"] {
            assert_eq!(line(Path::new(relative)), None, "{relative}");
        }
        // More than one line: it would add entries of its own to the record.
        assert_eq!(line(Path::new("/home/me/x\nmade\t/home/me/keep")), None);
        assert_eq!(line(Path::new("/home/me/x\r")), None);
        // Not text.
        assert_eq!(line(Path::new(OsStr::from_bytes(b"/home/\xff"))), None);
    }

    /// A person may be told to delete lines of the record by hand, and an editor may save the
    /// file with a byte order mark and CRLF line ends: every entry is still read, whichever
    /// stands in the first line.
    #[test]
    fn a_record_saved_with_a_byte_order_mark_and_crlf_is_read_in_full() {
        let root = std::env::temp_dir().join(format!("tenawa-made-mark-{}", std::process::id()));
        // An earlier run with this process number may have left the folder and its record.
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(root.join("data")).unwrap();
        let env = |_: &str| None;
        let place = Place {
            home: root.join("home"),
            env: &env,
            dirs: tenawa_core::names::Dirs { config: root.join("config"), data: root.join("data") },
            program: root.join("tenawa"),
            platform: crate::Platform { os: crate::Os::Linux, arch: crate::Arch::X86_64 },
            uid: 0,
            apps_root: root.join("apps"),
            boundary: &crate::System,
        };
        let lines = [
            "made\t/h/.config",
            "line\t/h/.zshrc",
            "loaded\tservice",
            "funnel\t443\t/",
            "funnel-to\t443\t/\t8362",
        ];
        for first in 0..lines.len() {
            let mut saved = lines;
            saved.rotate_left(first);
            let text: String = saved.iter().map(|line| format!("{line}\r\n")).collect();
            fs::write(record(&place), format!("\u{feff}{text}")).unwrap();
            let expected: Vec<(String, String)> = saved
                .iter()
                .filter_map(|line| line.split_once('\t'))
                .map(|(word, values)| (word.to_string(), values.to_string()))
                .collect();
            assert_eq!(read(&place).unwrap(), expected, "first: {}", saved[0]);
        }
        fs::remove_dir_all(&root).unwrap();
    }

    /// A place whose record is in a scratch folder of this test.
    fn with_record(name: &str, work: impl FnOnce(&Place<'_>)) {
        let root = std::env::temp_dir().join(format!("tenawa-made-{name}-{}", std::process::id()));
        // An earlier run with this process number may have left the folder and its record.
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(root.join("data")).unwrap();
        let env = |_: &str| None;
        work(&Place {
            home: root.join("home"),
            env: &env,
            dirs: tenawa_core::names::Dirs { config: root.join("config"), data: root.join("data") },
            program: root.join("tenawa"),
            platform: crate::Platform { os: crate::Os::Linux, arch: crate::Arch::X86_64 },
            uid: 0,
            apps_root: root.join("apps"),
            boundary: &crate::System,
        });
        fs::remove_dir_all(&root).unwrap();
    }

    /// Every form of a line that any version has written (read in the history of this file): a
    /// record that holds them must stay readable.
    #[test]
    fn every_form_of_a_line_that_was_ever_written_is_still_read() {
        let forms = [
            "made\t/h/.config",
            "made\t/h/a folder\twith a tab",
            "line\t/h/.zshrc",
            "engine-start\tpicked",
            "engine-start\tpicked\tself",
            "engine-start\tpicked\texternal",
            "engine-start\tchosen",
            // Without the local port: what versions before the `funnel-to` line wrote.
            "funnel\t443\t/",
            "funnel\t8443\t/a path",
            "funnel-to\t443\t/\t8362",
            "tunnel\thttps://tenawa.example",
            "address\tnone",
            "loaded\tservice",
            "loaded\ttunnel",
            "linger\tturned-on",
            "engine-placed\tfile\t0000000000000000000000000000000000000000000000000000000000000000\t/h/bin/herdr-core",
            "engine-placed\tfile\tabcdefabcdefabcdefabcdefabcdefabcdefabcdefabcdefabcdefabcdefabcd\tC:\\a b\\with\ta tab",
            "engine-placed\tlink\t0000000000000000000000000000000000000000000000000000000000000000\therdr-core\t/h/bin/hc",
            "engine-placed\tfolder\t/h/bin",
            "run-value\t\"C:\\Program Files\\tenawa\\tenawa.exe\" serve --detach",
        ];
        with_record("forms", |place| {
            for form in forms {
                fs::write(record(place), format!("{form}\n")).unwrap();
                let (word, values) = form.split_once('\t').unwrap();
                assert_eq!(read(place).unwrap(), [(word.to_string(), values.to_string())], "{form:?}");
            }
            fs::write(record(place), forms.join("\r\n")).unwrap();
            assert_eq!(read(place).unwrap().len(), forms.len());
            // The first versions wrote a bare path to a line: passed over, as before.
            fs::write(record(place), "/h/.config\n/h/.zshrc\nfunnel\t443\t/\n").unwrap();
            assert_eq!(read(place).unwrap(), [("funnel".to_string(), "443\t/".to_string())]);
        });
    }

    #[test]
    fn a_line_of_a_known_word_that_cannot_be_understood_makes_the_record_unreadable() {
        let broken = [
            // The tab is gone.
            "funnel 443 /",
            "funnel",
            "made /h/.config",
            "tunnel https://tenawa.example",
            "  funnel\t443\t/",
            "funnel \t443\t/",
            // The value is.
            "made\t",
            "line\t",
            "run-value\t",
            "engine-start\tpicke",
            "engine-start\tpicked\tbananas",
            "funnel\tabc",
            "funnel\t443",
            "funnel\t443\t",
            "funnel\t44x\t/",
            "funnel\t443\t/ ",
            "funnel-to\t443\t/",
            "funnel-to\t443\t/\tx",
            "tunnel\t",
            "tunnel\ttenawa.example",
            "tunnel\thttps://tenawa.example ",
            "address\tnon",
            "loaded\tservic",
            "linger\toff",
            "engine-placed\t",
            "engine-placed",
            "engine-placed /h/.local/bin",
            "engine-placed\t/h/.local/bin",
            "engine-placed\tfolder\t",
            "engine-placed\tdir\t/h/bin",
            "engine-placed\tfile\t00\t/h/bin/herdr-core",
            "engine-placed\tfile\tzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzz\t/h/bin/herdr-core",
            "engine-placed\tfile\t0000000000000000000000000000000000000000000000000000000000000000\t",
            "engine-placed\tlink\t0000000000000000000000000000000000000000000000000000000000000000\t\t/h/bin/hc",
            "engine-placed\tlink\t0000000000000000000000000000000000000000000000000000000000000000\t/h/bin/hc",
            // Line ends an editor of another time writes: all of it is one line.
            "made\t/h/a\rline\t/h/b",
        ];
        with_record("broken", |place| {
            for line in broken {
                let text = format!("made\t/h/.config\n{line}\n");
                fs::write(record(place), &text).unwrap();
                assert_eq!(read(place), Err(Unreadable(UnreadableWhy::Line(2))), "{line:?}");
                // Nothing is written over it.
                assert!(remember_no_address(place).is_err(), "{line:?}");
                assert_eq!(fs::read_to_string(record(place)).unwrap(), text);
            }
        });
    }

    #[test]
    fn what_setup_placed_is_remembered_one_line_each_and_only_as_it_can_be_written() {
        let file = |path: &str, byte: char| PlacedEntry {
            path: PathBuf::from(path),
            was: PlacedAs::File { sha256: byte.to_string().repeat(64) },
        };
        let link = |path: &str, to: &str| PlacedEntry {
            path: PathBuf::from(path),
            was: PlacedAs::Link { to: to.to_string(), sha256: "1".repeat(64) },
        };
        let folder = PlacedEntry { path: PathBuf::from("/h/bin"), was: PlacedAs::Folder };
        with_record("placed", |place| {
            assert!(engine_placed(place).is_empty());
            let first = [file("/h/bin/herdr-core", '0'), link("/h/bin/hc", "herdr-core"), folder.clone()];
            remember_engine_placed(place, &first).unwrap();
            assert_eq!(engine_placed(place), first);
            // A later run's entry for a path replaces the earlier one.
            remember_engine_placed(place, &[file("/h/bin/herdr-core", '2')]).unwrap();
            assert_eq!(
                engine_placed(place),
                [first[1].clone(), first[2].clone(), file("/h/bin/herdr-core", '2')]
            );
            forget_engine_placed(place, &[PathBuf::from("/h/bin/hc"), PathBuf::from("/h/bin")]).unwrap();
            assert_eq!(engine_placed(place), [file("/h/bin/herdr-core", '2')]);
            // What cannot be one line of the record is not written.
            fs::remove_file(record(place)).unwrap();
            remember_engine_placed(
                place,
                &[
                    file("relative/herdr-core", '0'),
                    file("/h/a\nb", '0'),
                    link("/h/hc", "a\tb"),
                    link("/h/hc", "a\nb"),
                ],
            )
            .unwrap();
            assert!(engine_placed(place).is_empty() && !record(place).exists());
            // A record that cannot be read says nothing, and nothing is written over it.
            fs::write(record(place), "engine-placed\t\n").unwrap();
            assert!(engine_placed(place).is_empty());
            assert!(remember_engine_placed(place, std::slice::from_ref(&folder)).is_err());
        });
    }

    /// The `engine-placed` line must survive a build that does not know the word: this test was run on the
    /// code before the word was added, and passed there.
    #[test]
    fn an_engine_placed_line_is_read_and_kept_through_a_write() {
        with_record("placed-kept", |place| {
            fs::write(record(place), "engine-placed\tfolder\t/h/bin\n").unwrap();
            assert_eq!(read(place).unwrap(), [("engine-placed".to_string(), "folder\t/h/bin".to_string())]);
            remember_no_address(place).unwrap();
            let written = fs::read_to_string(record(place)).unwrap();
            assert!(written.starts_with("engine-placed\tfolder\t/h/bin\n"), "{written}");
        });
    }

    #[test]
    fn empty_lines_are_passed_over_and_a_word_this_version_does_not_know_is_kept() {
        with_record("unknown", |place| {
            fs::write(record(place), "\n   \nfunnel-serve\t443\n\nmade\t/h/.config\nnot an entry\n").unwrap();
            assert_eq!(
                read(place).unwrap(),
                [
                    ("funnel-serve".to_string(), "443".to_string()),
                    ("made".to_string(), "/h/.config".to_string())
                ]
            );
            remember_no_address(place).unwrap();
            assert!(fs::read_to_string(record(place)).unwrap().starts_with("funnel-serve\t443\n"));
        });
    }
}
