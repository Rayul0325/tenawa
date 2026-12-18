//! File primitives: owner-only folders and files, atomic whole-file replace,
//! append-only line files that survive a torn last line, and the lock that
//! serializes every change across threads and processes.
//!
//! "Owner-only" is permission bits on Unix and an owner plus an access list on Windows
//! (decision 0101): everything the store makes there is made with a descriptor of its own, and
//! what exists is looked at and repaired or refused each time the store is opened (`winfs.rs`).

use crate::error::{Result, StoreError};
#[cfg(windows)]
use crate::winfs;
use chrono::{DateTime, TimeDelta, Utc};
use serde::Serialize;
use serde::de::DeserializeOwned;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Seek, SeekFrom, Write};
#[cfg(unix)]
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
#[cfg(any(windows, test))]
use std::time::Duration;

/// Folders of the store: the owner may enter, nobody else.
#[cfg(unix)]
pub(crate) const DIR_MODE: u32 = 0o700;
/// Files of the store: the owner may read and write, nobody else.
#[cfg(unix)]
pub(crate) const FILE_MODE: u32 = 0o600;
/// Any permission bit of the group or of everybody else.
#[cfg(unix)]
const NOT_OWNER: u32 = 0o077;
/// Marks the temporary file of an atomic replace: `.<name>.tmp-<pid>-<n>`.
const TEMP_MARK: &str = ".tmp-";
pub(crate) const LOCK_FILE: &str = ".lock";

static TEMP_COUNTER: AtomicU64 = AtomicU64::new(0);

#[cfg(test)]
thread_local! {
    /// Test failpoint: the next atomic replace on this thread stops after the
    /// temporary file is on disk and before the rename, like a crash would.
    pub(crate) static CRASH_BEFORE_RENAME: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    /// Test failpoint: the same crash at a later atomic replace on this
    /// thread. 1 is the next one, 2 the one after it; 0 is none.
    pub(crate) static CRASH_AT_WRITE: std::cell::Cell<u32> = const { std::cell::Cell::new(0) };
}

pub(crate) fn io_error(path: &Path, source: io::Error) -> StoreError {
    StoreError::Io { path: path.to_path_buf(), source }
}

/// Options that create a file only the owner can use.
#[cfg(unix)]
fn private_file_options() -> io::Result<OpenOptions> {
    let mut options = OpenOptions::new();
    options.mode(FILE_MODE);
    Ok(options)
}

/// Make sure `path` is a folder only the owner can enter: created that way
/// when missing, tightened when it exists with wider permissions.
#[cfg(windows)]
pub(crate) fn ensure_private_dir(path: &Path) -> Result<()> {
    winfs::ensure_folder(path).map_err(|error| io_error(path, error))
}

/// Make sure `path` is a folder only the owner can enter: created that way
/// when missing, tightened when it exists with wider permissions.
#[cfg(unix)]
pub(crate) fn ensure_private_dir(path: &Path) -> Result<()> {
    match fs::metadata(path) {
        Ok(meta) if meta.is_dir() => {
            if meta.permissions().mode() & NOT_OWNER != 0 {
                fs::set_permissions(path, fs::Permissions::from_mode(DIR_MODE))
                    .map_err(|error| io_error(path, error))?;
            }
            Ok(())
        }
        _ => fs::DirBuilder::new()
            .recursive(true)
            .mode(DIR_MODE)
            .create(path)
            .map_err(|error| io_error(path, error)),
    }
}

/// Make sure an existing file is the account's alone: on Windows it is looked at and repaired
/// when it is the account's own, taken back when the Administrators group owns it with exactly
/// the right list, and refused otherwise. A file that is not there is left alone.
#[cfg(windows)]
pub(crate) fn tighten_file(path: &Path) -> Result<()> {
    winfs::protect(path, false).map_err(|error| io_error(path, error))
}

/// Tighten an existing file that the group or others can reach.
#[cfg(unix)]
pub(crate) fn tighten_file(path: &Path) -> Result<()> {
    match fs::metadata(path) {
        Ok(meta) if meta.is_file() && meta.permissions().mode() & NOT_OWNER != 0 => {
            fs::set_permissions(path, fs::Permissions::from_mode(FILE_MODE))
                .map_err(|error| io_error(path, error))
        }
        _ => Ok(()),
    }
}

/// Whether the folder or file at `path` is the account's alone, judged and nothing else: nothing
/// is made, repaired or narrowed. `NotFound` when it is not there. On Windows this is the
/// ownership verdict (`Mine`; a repairable or refused object is not alone); on Unix it is that the
/// given user owns it and no permission bit of the group or of others is set (a link reads as wide).
#[cfg(windows)]
pub(crate) fn is_the_accounts_alone(path: &Path, _unix_uid: u32) -> io::Result<bool> {
    match winfs::is_the_accounts_alone(path) {
        // Windows says "no" to a look at what is another account's.
        Err(error) if error.kind() == io::ErrorKind::PermissionDenied => Ok(false),
        other => other,
    }
}

/// See the Windows version. On Unix the object must be owned by `unix_uid` (the user id of the
/// caller, which the caller gives: the store reads no process fact itself) and no permission bit
/// of the group or of others may be set on it. The object itself is looked at, never what a link
/// leads to (`symlink_metadata`): a link has the permission bits of a link (`0777`, or `0755` on a
/// Mac), so it reads as wide and is refused without a check of its own.
#[cfg(unix)]
pub(crate) fn is_the_accounts_alone(path: &Path, unix_uid: u32) -> io::Result<bool> {
    let meta = fs::symlink_metadata(path)?;
    Ok(meta.uid() == unix_uid && meta.permissions().mode() & NOT_OWNER == 0)
}

/// Look at the folder of the person's agent definition files and the definition files in it
/// (`*.toml`), as the store's own files are looked at: what is in there is run, so whoever can
/// write there can run anything. A folder that is not there is not made. Folder first, then each
/// file. Only Windows has anything to do: on Unix the person's folder is the person's.
#[cfg(windows)]
pub(crate) fn protect_definitions(folder: &Path) -> Result<()> {
    // The folder is looked at before it is listed: a link in its place is refused, not followed.
    winfs::protect(folder, true).map_err(|error| io_error(folder, error))?;
    let entries = match fs::read_dir(folder) {
        Ok(entries) => entries,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(io_error(folder, error)),
    };
    let mut files = Vec::new();
    for entry in entries {
        let path = entry.map_err(|error| io_error(folder, error))?.path();
        if path.extension().is_some_and(|extension| extension.eq_ignore_ascii_case("toml")) {
            files.push(path);
        }
    }
    files.sort();
    for path in files {
        winfs::protect(&path, false).map_err(|error| io_error(&path, error))?;
    }
    Ok(())
}

/// See the Windows version: on Unix the person's folder is the person's.
#[cfg(unix)]
pub(crate) fn protect_definitions(_folder: &Path) -> Result<()> {
    Ok(())
}

/// Delete temporary files a crash left next to the files named `names`.
/// Only call this while holding the lock: a live writer owns such a file.
pub(crate) fn remove_stale_temps(dir: &Path, names: &[&str]) -> Result<()> {
    let entries = match fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(io_error(dir, error)),
    };
    for entry in entries {
        let entry = entry.map_err(|error| io_error(dir, error))?;
        let file_name = entry.file_name();
        let file_name = file_name.to_string_lossy();
        if names.iter().any(|name| file_name.starts_with(&format!(".{name}{TEMP_MARK}"))) {
            remove_file_if_present(&entry.path())?;
        }
    }
    Ok(())
}

/// Delete a file. Returns whether it existed.
pub(crate) fn remove_file_if_present(path: &Path) -> Result<bool> {
    match fs::remove_file(path) {
        Ok(()) => Ok(true),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(io_error(path, error)),
    }
}

/// The exclusive lock of a data folder. Every change to any stored file is
/// made while holding it, so two threads or two processes (the service and a
/// command line) never interleave a read-change-write. Released on drop.
#[derive(Debug)]
pub(crate) struct DirLock {
    _file: File,
}

/// The lock file, made owner-only when it is not there, open for writing.
pub(crate) fn open_lock_file(path: &Path) -> io::Result<File> {
    #[cfg(unix)]
    {
        private_file_options()
            .and_then(|mut options| options.write(true).create(true).truncate(false).open(path))
    }
    #[cfg(windows)]
    {
        winfs::create_file_if_missing(path)?;
        OpenOptions::new().write(true).open(path)
    }
}

pub(crate) fn lock_dir(data_dir: &Path) -> Result<DirLock> {
    let path = data_dir.join(LOCK_FILE);
    let file = open_lock_file(&path).map_err(|error| io_error(&path, error))?;
    file.lock().map_err(|error| io_error(&path, error))?;
    Ok(DirLock { _file: file })
}

/// Replace a whole file so that a crash or power loss at any moment leaves
/// either the old content or the new content, never a mix: write a temporary
/// file in the same folder, flush it to disk, rename it over the target.
pub(crate) fn write_atomic(target: &Path, bytes: &[u8]) -> Result<()> {
    let temp = write_temp(target, bytes)?;
    #[cfg(test)]
    {
        let countdown = CRASH_AT_WRITE.replace(CRASH_AT_WRITE.get().saturating_sub(1));
        if CRASH_BEFORE_RENAME.replace(false) || countdown == 1 {
            return Err(io_error(target, io::Error::other("simulated crash before rename")));
        }
    }
    rename_over(&temp, target).map_err(|error| io_error(target, error))?;
    // Make the rename itself durable. Not every file system allows flushing a
    // folder; the content is already safe, so a refusal here is not an error.
    if let Some(dir) = target.parent()
        && let Ok(handle) = File::open(dir)
    {
        let _ = handle.sync_all();
    }
    Ok(())
}

/// A new owner-only file for the content of an atomic replace; it must not exist.
fn create_temp_file(path: &Path) -> io::Result<File> {
    #[cfg(unix)]
    {
        private_file_options().and_then(|mut options| options.write(true).create_new(true).open(path))
    }
    #[cfg(windows)]
    {
        winfs::create_new_file(path)
    }
}

/// How many more times a rename that was refused because something holds the target (or the
/// temporary file) open is tried: a virus scanner or an indexer on Windows lets go in a moment.
#[cfg(any(windows, test))]
pub(crate) const RENAME_RETRIES: u32 = 10;
/// How long to wait before each of those tries.
#[cfg(any(windows, test))]
pub(crate) const RENAME_PAUSE: Duration = Duration::from_millis(50);

/// Whether a rename was refused for the reason that goes away by itself: Windows `ERROR_ACCESS_DENIED`
/// (5) and `ERROR_SHARING_VIOLATION` (32). Anything else is a real failure and is not tried again.
#[cfg(any(windows, test))]
fn rename_is_held_up(error: &io::Error) -> bool {
    matches!(error.raw_os_error(), Some(5 | 32))
}

/// Try `rename`, and again after `pause` while it is held up, at most [`RENAME_RETRIES`] more
/// times: a limit that does not exist would never end. Both are parameters so that the loop is
/// tested wherever the tests run.
#[cfg(any(windows, test))]
pub(crate) fn rename_with_retry(
    mut rename: impl FnMut() -> io::Result<()>,
    mut pause: impl FnMut(),
) -> io::Result<()> {
    let mut retried = 0;
    loop {
        match rename() {
            Err(error) if retried < RENAME_RETRIES && rename_is_held_up(&error) => {
                retried += 1;
                pause();
            }
            result => return result,
        }
    }
}

/// Rename `temp` over `target`.
fn rename_over(temp: &Path, target: &Path) -> io::Result<()> {
    #[cfg(windows)]
    {
        rename_with_retry(|| fs::rename(temp, target), || std::thread::sleep(RENAME_PAUSE))
    }
    #[cfg(unix)]
    {
        fs::rename(temp, target)
    }
}

fn write_temp(target: &Path, bytes: &[u8]) -> Result<PathBuf> {
    let name = target.file_name().map(|name| name.to_string_lossy().into_owned()).unwrap_or_default();
    let unique = TEMP_COUNTER.fetch_add(1, Ordering::Relaxed);
    let temp = target.with_file_name(format!(".{name}{TEMP_MARK}{}-{unique}", std::process::id()));
    let written =
        create_temp_file(&temp).and_then(|mut file| file.write_all(bytes).and_then(|()| file.sync_all()));
    match written {
        Ok(()) => Ok(temp),
        Err(error) => {
            let _ = fs::remove_file(&temp);
            Err(io_error(&temp, error))
        }
    }
}

/// Read a JSON file the store wrote. A missing file is the empty default; an
/// unreadable one is an error and is never replaced by the default.
pub(crate) fn read_json<T: DeserializeOwned + Default>(path: &Path) -> Result<T> {
    read_json_with(path, |bytes| serde_json::from_slice(bytes))
}

/// [`read_json`] for a file whose bytes the caller reads itself.
pub(crate) fn read_json_with<T: Default>(
    path: &Path,
    parse: impl FnOnce(&[u8]) -> serde_json::Result<T>,
) -> Result<T> {
    match fs::read(path) {
        Ok(bytes) => parse(&bytes).map_err(|error| damaged(path, &error)),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(T::default()),
        Err(error) => Err(io_error(path, error)),
    }
}

/// Describe a parse failure by kind and position only. The parser's own
/// message can quote a value from the file, and some files hold secrets.
fn damaged(path: &Path, error: &serde_json::Error) -> StoreError {
    use serde_json::error::Category;
    let what = match error.classify() {
        Category::Eof => "the file ends too early",
        Category::Syntax => "not valid JSON",
        Category::Data => "a value has the wrong shape",
        Category::Io => "could not be read",
    };
    StoreError::Damaged {
        path: path.to_path_buf(),
        problem: format!("{what} at line {}, column {}", error.line(), error.column()),
    }
}

pub(crate) fn write_json<T: Serialize>(path: &Path, value: &T) -> Result<()> {
    let mut bytes = serde_json::to_vec_pretty(value).map_err(|error| io_error(path, error.into()))?;
    bytes.push(b'\n');
    write_atomic(path, &bytes)
}

pub(crate) fn json_line<T: Serialize>(path: &Path, value: &T) -> Result<String> {
    serde_json::to_string(value).map_err(|error| io_error(path, error.into()))
}

/// The complete lines of an append-only file: only lines that end with a
/// newline count. Whatever follows the last newline is a write a crash cut
/// short and is skipped. A missing file has no lines.
pub(crate) fn read_lines(path: &Path) -> Result<Vec<String>> {
    match fs::read(path) {
        Ok(bytes) => Ok(complete_lines(&bytes)),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(Vec::new()),
        Err(error) => Err(io_error(path, error)),
    }
}

fn complete_lines(bytes: &[u8]) -> Vec<String> {
    let Some(end) = bytes.iter().rposition(|byte| *byte == b'\n') else { return Vec::new() };
    bytes[..end]
        .split(|byte| *byte == b'\n')
        .filter(|line| !line.is_empty())
        .map(|line| String::from_utf8_lossy(line).into_owned())
        .collect()
}

/// An append-only line file opened for adding a line. Opening it cuts off a
/// torn last line, so the next append always produces a valid file. Use only
/// while holding the lock.
pub(crate) struct Appender {
    file: File,
    path: PathBuf,
}

/// An append-only line file, made owner-only when it is not there, open for reading and adding.
fn open_append_file(path: &Path) -> io::Result<File> {
    #[cfg(unix)]
    {
        private_file_options().and_then(|mut options| options.read(true).append(true).create(true).open(path))
    }
    #[cfg(windows)]
    {
        // Not `append`: cutting a torn last line shortens the file, which needs the right to write
        // in it, and a handle with that right does not add at the end by itself (see `push`).
        winfs::create_file_if_missing(path)?;
        OpenOptions::new().read(true).write(true).open(path)
    }
}

impl Appender {
    pub(crate) fn open(path: &Path) -> Result<Appender> {
        let file = open_append_file(path).map_err(|error| io_error(path, error))?;
        let mut appender = Appender { file, path: path.to_path_buf() };
        appender.cut_torn_tail()?;
        Ok(appender)
    }

    fn cut_torn_tail(&mut self) -> Result<()> {
        if self.ends_with_newline_or_is_empty().map_err(|error| io_error(&self.path, error))? {
            return Ok(());
        }
        let bytes = self.bytes()?;
        let keep = bytes.iter().rposition(|byte| *byte == b'\n').map_or(0, |position| position + 1);
        self.file.set_len(keep as u64).map_err(|error| io_error(&self.path, error))
    }

    /// Looks at the last byte only, so an append does not read the whole file.
    fn ends_with_newline_or_is_empty(&mut self) -> io::Result<bool> {
        if self.file.metadata()?.len() == 0 {
            return Ok(true);
        }
        let mut last = [0u8; 1];
        self.file.seek(SeekFrom::End(-1))?;
        self.file.read_exact(&mut last)?;
        Ok(last[0] == b'\n')
    }

    fn bytes(&mut self) -> Result<Vec<u8>> {
        let mut bytes = Vec::new();
        self.file
            .seek(SeekFrom::Start(0))
            .and_then(|_| self.file.read_to_end(&mut bytes))
            .map_err(|error| io_error(&self.path, error))?;
        Ok(bytes)
    }

    /// The complete lines currently in the file.
    pub(crate) fn lines(&mut self) -> Result<Vec<String>> {
        Ok(complete_lines(&self.bytes()?))
    }

    /// Add one line. `durable` flushes it to disk before returning.
    pub(crate) fn push(&mut self, line: &str, durable: bool) -> Result<()> {
        let mut bytes = Vec::with_capacity(line.len() + 1);
        bytes.extend_from_slice(line.as_bytes());
        bytes.push(b'\n');
        // On Windows the handle is not an append handle: the line is added at the end, which
        // nobody else moves (every change is made while holding the lock).
        #[cfg(windows)]
        self.file.seek(SeekFrom::End(0)).map_err(|error| io_error(&self.path, error))?;
        self.file
            .write_all(&bytes)
            .and_then(|()| if durable { self.file.sync_data() } else { Ok(()) })
            .map_err(|error| io_error(&self.path, error))
    }
}

/// The moment `days` days before `now`: entries older than it have outlived a
/// retention of that many days.
pub(crate) fn days_before(now: DateTime<Utc>, days: u32) -> DateTime<Utc> {
    TimeDelta::try_days(i64::from(days))
        .and_then(|delta| now.checked_sub_signed(delta))
        .unwrap_or(DateTime::<Utc>::MIN_UTC)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;

    fn held_up() -> io::Error {
        // `ERROR_ACCESS_DENIED`: a file held open, an indexer, a scanner.
        io::Error::from_raw_os_error(5)
    }

    /// Unix: who owns a file and what its permission bits say are both looked at, and a link
    /// reads as what it is.
    #[test]
    #[cfg(unix)]
    fn a_file_is_the_accounts_alone_when_the_user_owns_it_and_no_one_else_has_a_bit_on_it() {
        use std::os::unix::fs::MetadataExt;
        let folder = std::env::temp_dir().join(format!("tenawa-alone-{}", std::process::id()));
        let _ = fs::remove_dir_all(&folder);
        fs::create_dir_all(&folder).unwrap();
        let file = folder.join("value");
        fs::write(&file, b"x").unwrap();
        fs::set_permissions(&file, fs::Permissions::from_mode(0o600)).unwrap();
        let me = fs::metadata(&file).unwrap().uid();
        assert!(is_the_accounts_alone(&file, me).unwrap(), "mine, 0600");
        assert!(!is_the_accounts_alone(&file, me.wrapping_add(1)).unwrap(), "another user's, 0600");
        for mode in [0o640, 0o604, 0o660, 0o606, 0o644] {
            fs::set_permissions(&file, fs::Permissions::from_mode(mode)).unwrap();
            assert!(!is_the_accounts_alone(&file, me).unwrap(), "mine, {mode:o}");
        }
        fs::set_permissions(&file, fs::Permissions::from_mode(0o600)).unwrap();
        let link = folder.join("link");
        std::os::unix::fs::symlink(&file, &link).unwrap();
        assert!(!is_the_accounts_alone(&link, me).unwrap(), "a link to a file that is the account's alone");
        assert_eq!(
            is_the_accounts_alone(&folder.join("missing"), me).unwrap_err().kind(),
            io::ErrorKind::NotFound
        );
        let _ = fs::remove_dir_all(&folder);
    }

    #[test]
    fn a_rename_that_is_held_up_is_tried_again_after_a_pause_and_then_goes_through() {
        let calls = Cell::new(0);
        let pauses = Cell::new(0);
        let result = rename_with_retry(
            || {
                calls.set(calls.get() + 1);
                if calls.get() < 4 { Err(held_up()) } else { Ok(()) }
            },
            || pauses.set(pauses.get() + 1),
        );
        assert!(result.is_ok());
        assert_eq!((calls.get(), pauses.get()), (4, 3), "three failures, three pauses, then it went through");
    }

    #[test]
    fn a_sharing_violation_is_held_up_too() {
        let calls = Cell::new(0);
        let result = rename_with_retry(
            || {
                calls.set(calls.get() + 1);
                if calls.get() == 1 { Err(io::Error::from_raw_os_error(32)) } else { Ok(()) }
            },
            || {},
        );
        assert!(result.is_ok() && calls.get() == 2);
    }

    #[test]
    fn a_rename_that_stays_held_up_stops_after_the_tries_it_is_given_and_says_why() {
        let calls = Cell::new(0);
        let pauses = Cell::new(0);
        let result = rename_with_retry(
            || {
                calls.set(calls.get() + 1);
                assert!(calls.get() <= 100, "the retries do not end");
                Err(held_up())
            },
            || pauses.set(pauses.get() + 1),
        );
        let error = result.unwrap_err();
        assert_eq!(error.raw_os_error(), Some(5), "the last error is the one that is reported");
        // The first try and ten more, after ten pauses.
        assert_eq!((calls.get(), pauses.get()), (11, 10));
        assert_eq!(RENAME_PAUSE, Duration::from_millis(50));
    }

    #[test]
    fn a_rename_that_fails_for_another_reason_is_not_tried_again() {
        let calls = Cell::new(0);
        let pauses = Cell::new(0);
        let result = rename_with_retry(
            || {
                calls.set(calls.get() + 1);
                // An error with a system code that is not one of the two (2: no such file).
                Err(io::Error::from_raw_os_error(2))
            },
            || pauses.set(pauses.get() + 1),
        );
        assert_eq!(result.unwrap_err().raw_os_error(), Some(2));
        assert_eq!((calls.get(), pauses.get()), (1, 0));
    }

    /// The temporary file of an atomic replace is made like every other file of the store: the
    /// account owns it (not the Administrators group an elevated process would default to) and its
    /// list is SYSTEM and the account. The crash failpoint leaves it on disk to be looked at.
    #[cfg(windows)]
    #[test]
    fn the_temporary_file_of_a_replace_is_the_accounts_alone() {
        use crate::ownership::{Verdict, describe, judge};
        use crate::winfs::{ensure_folder, facts_at};
        let unique = TEMP_COUNTER.fetch_add(1, Ordering::Relaxed);
        let root = std::env::temp_dir().join(format!("tnw-fsio-{}-{unique}", std::process::id()));
        /// Removes the scratch folder when the test ends, whether it passes or not.
        struct Remove(PathBuf);
        impl Drop for Remove {
            fn drop(&mut self) {
                let _ = fs::remove_dir_all(&self.0);
            }
        }
        let _remove = Remove(root.clone());
        ensure_folder(&root).unwrap();
        let target = root.join("marks.json");
        CRASH_BEFORE_RENAME.set(true);
        assert!(write_atomic(&target, b"{}").is_err(), "the failpoint did not stop the replace");
        let temp = fs::read_dir(&root)
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .find(|path| path.file_name().unwrap().to_string_lossy().starts_with(".marks.json.tmp-"))
            .expect("the temporary file is on disk");
        let facts = facts_at(&temp).unwrap();
        assert_eq!(judge(&facts), Verdict::Mine, "the temporary file: {}", describe(&facts));
        // And what the replace puts in place is the account's alone as well.
        write_atomic(&target, b"{}").unwrap();
        let facts = facts_at(&target).unwrap();
        assert_eq!(judge(&facts), Verdict::Mine, "the file that replaced: {}", describe(&facts));
        let facts = facts_at(&root).unwrap();
        assert_eq!(judge(&facts), Verdict::Mine, "the folder: {}", describe(&facts));
    }
}
