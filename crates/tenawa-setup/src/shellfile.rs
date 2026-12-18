//! Capture on and off: the one capture line in the shell's start-up file.
//!
//! The line itself comes from `tenawa_capture` ([`capture_line`]); this
//! module decides which files get it and rewrites them.
//!
//! What always holds:
//!
//! - A file holds the line **at most once**; switching on twice changes
//!   nothing. A line is tenawa's when it holds the line's marker, wherever
//!   (a note added after it does not make it a second line).
//! - **Every other byte of the file stays as it is**, and the file keeps
//!   its permissions.
//! - The file is replaced in one step (a crash leaves the old file or the
//!   new one). A file that is a **symbolic link** (a dotfile manager's) is
//!   written through to the file it points at; the link stays.
//! - **What another program writes meanwhile is not written over.** A file
//!   is looked at again just before it is replaced; when it is no longer
//!   what was read, its edit starts again from what it holds now, once, and
//!   a file that keeps changing is left alone
//!   ([`ShellFileError::KeepsChanging`]).
//! - **A file is taken back only while it holds what this run wrote.** When
//!   switching on fails and the files it changed are made what they were
//!   ([`CaptureOn::take_back`], and the failure of a later write), a file is
//!   written back (or, when this run created it, deleted) only when it
//!   still holds exactly the bytes this run wrote. What another program
//!   wrote there meanwhile is left as it is: the file is named
//!   ([`ShellFileError::NotTakenBack`]), and the record still names it as a
//!   file that holds the line.
//! - A file a rewrite would harm is **never rewritten**: one that belongs
//!   to another user, one with more than one hard link (the rewrite would
//!   split them), one that is read-only. The person gets the exact line to
//!   add or remove by hand.
//!
//! # Switching on
//!
//! A record that is there and cannot be read stops switching on before any
//! file is written ([`ShellFileError::RecordUnreadable`]).
//!
//! Switching on is all or nothing across the files the line goes into.
//! Every file is looked at first; when one of them cannot be written (it
//! is one of the above, a link to nothing, not a file, not text, or in a
//! folder of the person's that is read-only), nothing at all is changed.
//! When a write fails all the same, the line is taken out again of the
//! files this run had put it into, and each of them is what it was
//! ([`ShellFileError::TakenBack`]); a file that could not be put back is
//! named ([`ShellFileError::NotTakenBack`]). Every file that holds the
//! line is remembered by its full path ([`crate::made`]).
//!
//! # Switching off
//!
//! When the setup record cannot be read, which files setup put the line into
//! is not known, and nothing is taken out of any file
//! ([`ShellFileError::RecordUnreadable`]). Otherwise every file that can
//! hold the line, for any shell, where the environment says now **and**
//! where setup put it before, is handled on its own: one that is not there,
//! a link to nothing, or something that is not a file holds no line; one that is not text is searched and edited as bytes (the
//! line is plain ASCII). One that still holds the line afterwards (it could
//! not be rewritten, or not read) is reported with why, and stops nothing
//! else.
//!
//! # Which files
//!
//! - zsh: `.zshrc` in `$ZDOTDIR`, else in the home.
//! - fish: `fish/config.fish` in `$XDG_CONFIG_HOME`, else in `~/.config`.
//! - bash: `.bashrc` (what an interactive bash that is not a login shell
//!   reads) **and** the file a login bash reads, because a login bash
//!   reads only that one: `.bash_profile` if it exists, else `.bash_login`
//!   if it exists. When neither exists and there is no `.profile` either,
//!   `.bash_profile` is created (and the person is told that a `.profile`
//!   made later would then not be read by a login bash). A `.profile` is
//!   never written (other shells read it too, and the bash line is not for
//!   them), and no `.bash_profile` is created next to it (bash would stop
//!   reading the `.profile`); a login bash then gets the line through
//!   `.bashrc` when the `.profile` loads it. A shell that meets the line in
//!   two files runs it once: the line remembers that it tried.
//!
//! A file that switching on had created, and that holds nothing but the
//! line, is deleted again when switching off (an empty `.bash_profile`
//! would keep bash from reading a `.profile` made later), and so are the
//! folders made for it. A file that was there before stays, also when it
//! is empty now (see [`crate::made`]).

use crate::files::write_atomic;
use crate::made::{self, Unreadable};
use crate::place::Place;
use std::fs::{self, Metadata};
use std::io;
#[cfg(unix)]
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};
use tenawa_capture::{
    Shell, capture_line, has_capture_line_bytes, with_capture_line_bytes, without_capture_line_bytes,
};

/// The permissions of a start-up file this module creates.
const NEW_FILE_MODE: u32 = 0o644;
/// How often one file is looked at for an edit: once, and once more when
/// another program changed it between the look and the write.
const LOOKS: usize = 2;

/// Why a start-up file was not changed.
#[derive(Debug, thiserror::Error)]
pub enum ShellFileError {
    #[error("the path of the tenawa program ({}) cannot be written into a shell line", .0.display())]
    NoLine(PathBuf),
    #[error("{} is not a text file", .0.display())]
    NotText(PathBuf),
    #[error("{} is a link to a file that is not there", .0.display())]
    BrokenLink(PathBuf),
    #[error("{} is not a file", .0.display())]
    NotAFile(PathBuf),
    /// A rewrite would harm the file: it is another user's, it has more
    /// than one hard link, or it is read-only.
    #[error("{} {why}, so tenawa does not rewrite it", .file.display())]
    NotRewritten { file: PathBuf, why: Harm },
    /// The file has to be written into a folder of the person's own that
    /// takes no new file.
    #[error("{} cannot be written: its folder {} is read-only", .file.display(), .folder.display())]
    ReadOnlyFolder { file: PathBuf, folder: PathBuf },
    /// Another program changed the file each time between the look at it
    /// and the write.
    #[error(
        "{} keeps changing while tenawa rewrites it (another program writes it too), so it was left as it is",
        .0.display()
    )]
    KeepsChanging(PathBuf),
    #[error("{} could not be read or written: {source}", .path.display())]
    Io { path: PathBuf, source: io::Error },
    #[error("the setup record could not be written: {0}")]
    Record(io::Error),
    /// The setup record cannot be read: which files hold the line, and
    /// which setup created, is not known. Nothing was changed.
    #[error("{0}")]
    RecordUnreadable(Unreadable),
    /// Switching on: a write failed after other start-up files had been
    /// changed, and each of those is what it was before again.
    #[error("{0}")]
    TakenBack(Box<ShellFileError>),
    /// Switching on: a write failed after other start-up files had been
    /// changed, and `left` could not be put back: they still hold the line.
    #[error("{problem}")]
    NotTakenBack { problem: Box<ShellFileError>, left: Vec<PathBuf> },
}

/// Why rewriting a start-up file would harm it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum Harm {
    /// It belongs to another user (this user id).
    #[error("belongs to another user (user id {0})")]
    OtherOwner(u32),
    /// It has this many hard links: a rewrite gives it a new identity and
    /// splits it from its other names.
    #[error("has {0} hard links, which a rewrite would split")]
    HardLinks(u64),
    /// A rewrite would write into it all the same.
    #[error("is read-only")]
    ReadOnly,
}

impl ShellFileError {
    /// The start-up file this is about.
    pub fn file(&self) -> Option<&Path> {
        match self {
            ShellFileError::NoLine(_) | ShellFileError::Record(_) | ShellFileError::RecordUnreadable(_) => {
                None
            }
            ShellFileError::NotText(file)
            | ShellFileError::BrokenLink(file)
            | ShellFileError::NotAFile(file)
            | ShellFileError::NotRewritten { file, .. }
            | ShellFileError::ReadOnlyFolder { file, .. }
            | ShellFileError::KeepsChanging(file)
            | ShellFileError::Io { path: file, .. } => Some(file),
            ShellFileError::TakenBack(problem) | ShellFileError::NotTakenBack { problem, .. } => {
                problem.file()
            }
        }
    }
}

/// What happened to one start-up file.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Change {
    /// The file was not there and now holds the line.
    Created,
    /// The line was put in, updated or taken out.
    Changed,
    /// Nothing had to change.
    Unchanged,
    /// The file was created for the line, held nothing else, and was deleted.
    Deleted,
}

/// One start-up file and what happened to it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileChange {
    pub file: PathBuf,
    pub change: Change,
}

/// What switching capture on did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CaptureOn {
    pub shell: Shell,
    /// The files that hold the line now.
    pub files: Vec<FileChange>,
    /// Each of those files as it was before, for [`CaptureOn::take_back`].
    before: Vec<Before>,
    /// For bash: a `.profile` that a login bash reads and that does not
    /// seem to load `.bashrc`. A login bash gets no capture until it does.
    pub login_bash_misses: Option<PathBuf>,
    /// For bash: the `.bash_profile` this created because there was none
    /// (nor a `.bash_login` or `.profile`). While it is there, a login bash
    /// does not read a `.profile` that something else makes later.
    pub created_bash_profile: Option<PathBuf>,
}

/// What switching capture off did.
#[derive(Debug, Default)]
pub struct CaptureOff {
    /// The files the line was taken out of (or that were deleted with it).
    pub files: Vec<FileChange>,
    /// The files that still hold the line, or could not be read, and why.
    pub left: Vec<ShellFileError>,
}

impl CaptureOn {
    /// Undo this switching on: make every file it touched what it was
    /// before (the step that comes after it, switching the setting on,
    /// failed). The answer is the files that could not be put back: they
    /// still hold the line.
    pub fn take_back(&self, place: &Place<'_>) -> Vec<PathBuf> {
        let mut left = Vec::new();
        for file in self.before.iter().rev() {
            if file.put_back(place).is_err() {
                left.push(file.file.clone());
            }
        }
        left
    }
}

/// The shell the environment names as the person's (`SHELL`), when it is
/// one capture knows.
pub fn default_shell(place: &Place<'_>) -> Option<Shell> {
    let shell = place.var("SHELL")?;
    Shell::parse(Path::new(&shell).file_name()?.to_str()?)
}

/// The capture line for `shell` on this computer: it calls the tenawa
/// program of the place by its full path. `None` when that path cannot
/// stand in a line.
pub fn line_for(place: &Place<'_>, shell: Shell) -> Option<String> {
    place.program.to_str().and_then(|program| capture_line(shell, program))
}

fn zsh_file(place: &Place<'_>) -> PathBuf {
    place.var("ZDOTDIR").map_or_else(|| place.home.clone(), PathBuf::from).join(".zshrc")
}

fn fish_file(place: &Place<'_>) -> PathBuf {
    place
        .var("XDG_CONFIG_HOME")
        .map_or_else(|| place.home.join(".config"), PathBuf::from)
        .join("fish")
        .join("config.fish")
}

fn exists(path: &Path) -> bool {
    fs::symlink_metadata(path).is_ok()
}

/// The files that get the line for `shell`, and for bash the `.profile`
/// a login bash would miss the line through.
fn files_for(place: &Place<'_>, shell: Shell) -> (Vec<PathBuf>, Option<PathBuf>) {
    match shell {
        Shell::Zsh => (vec![zsh_file(place)], None),
        Shell::Fish => (vec![fish_file(place)], None),
        Shell::Bash => {
            let home = |name: &str| place.home.join(name);
            let mut files = vec![home(".bashrc")];
            let mut misses = None;
            if exists(&home(".bash_profile")) {
                files.push(home(".bash_profile"));
            } else if exists(&home(".bash_login")) {
                files.push(home(".bash_login"));
            } else if exists(&home(".profile")) {
                let loads_bashrc = fs::read(home(".profile"))
                    .is_ok_and(|bytes| bytes.windows(b".bashrc".len()).any(|window| window == b".bashrc"));
                misses = (!loads_bashrc).then(|| home(".profile"));
            } else {
                files.push(home(".bash_profile"));
            }
            (files, misses)
        }
    }
}

/// Every file that can hold the line, for any shell, where the environment
/// says now.
pub fn every_startup_file(place: &Place<'_>) -> Vec<PathBuf> {
    let home = |name: &str| place.home.join(name);
    let mut files = vec![
        zsh_file(place),
        home(".zshrc"),
        home(".bashrc"),
        home(".bash_profile"),
        home(".bash_login"),
        home(".profile"),
        fish_file(place),
    ];
    files.dedup();
    files
}

/// A start-up file as it was found.
enum Found {
    /// Not there.
    Missing,
    /// There. `target` is where its bytes are (the file a link leads to).
    /// (The metadata is boxed: on Linux it is far larger than the rest.)
    File { target: PathBuf, is_link: bool, bytes: Vec<u8>, meta: Box<Metadata> },
}

/// Look at a start-up file: where it really is and what it holds.
fn find(file: &Path) -> Result<Found, ShellFileError> {
    let io_error = |path: &Path| {
        let path = path.to_path_buf();
        move |source: io::Error| ShellFileError::Io { path, source }
    };
    let (target, is_link) = match fs::symlink_metadata(file) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Found::Missing),
        Err(error) => return Err(io_error(file)(error)),
        // A link is written through: the file it points at changes, the
        // link stays what it is.
        Ok(meta) if meta.file_type().is_symlink() => {
            (fs::canonicalize(file).map_err(|_| ShellFileError::BrokenLink(file.to_path_buf()))?, true)
        }
        Ok(_) => (file.to_path_buf(), false),
    };
    let meta = fs::metadata(&target).map_err(io_error(&target))?;
    if !meta.is_file() {
        return Err(ShellFileError::NotAFile(file.to_path_buf()));
    }
    let bytes = fs::read(&target).map_err(io_error(&target))?;
    Ok(Found::File { target, is_link, bytes, meta: Box::new(meta) })
}

/// Why rewriting a file would harm it, when it would: it belongs to
/// another user than `uid`, it has more than one hard link (a rewrite gives
/// it a new identity and splits it from its other names), or it is
/// read-only (a rewrite would write into it all the same).
#[cfg(unix)]
fn harmed_by_rewrite(meta: &Metadata, uid: u32) -> Option<Harm> {
    if meta.uid() != uid {
        Some(Harm::OtherOwner(meta.uid()))
    } else if meta.nlink() > 1 {
        Some(Harm::HardLinks(meta.nlink()))
    } else if meta.permissions().mode() & 0o200 == 0 {
        Some(Harm::ReadOnly)
    } else {
        None
    }
}

/// Windows has no owner id, hard link count or permission bits to look at
/// through the standard library; only "read-only" is told. (Nothing is written
/// there yet: see `files::write_atomic`.)
#[cfg(windows)]
fn harmed_by_rewrite(meta: &Metadata, _uid: u32) -> Option<Harm> {
    meta.permissions().readonly().then_some(Harm::ReadOnly)
}

/// The folder a new file for `path` is created in (the nearest folder
/// above it that is there), when it takes none as far as its permissions
/// tell: it is the person's own (`uid`) and lacks the permission to write
/// or to enter. (What the permissions do not tell shows when the file is
/// written; see [`capture_on`].)
#[cfg(unix)]
fn read_only_folder(path: &Path, uid: u32) -> Option<PathBuf> {
    let mut above = path.parent();
    while let Some(folder) = above {
        if let Ok(meta) = fs::metadata(folder) {
            let refuses = uid != 0 && meta.uid() == uid && meta.permissions().mode() & 0o300 != 0o300;
            return refuses.then(|| folder.to_path_buf());
        }
        above = folder.parent();
    }
    None
}

/// Windows: folders have no permission bits to look at; nothing is told.
#[cfg(windows)]
fn read_only_folder(_path: &Path, _uid: u32) -> Option<PathBuf> {
    None
}

/// The permission bits of a file, as `write_atomic` is given them.
#[cfg(unix)]
fn mode_of(meta: &Metadata) -> u32 {
    meta.permissions().mode() & 0o7777
}

/// Windows has no permission bits.
#[cfg(windows)]
fn mode_of(_meta: &Metadata) -> u32 {
    0
}

/// One start-up file as it was before [`capture_on`] touched it: what is
/// needed to make it that again.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Before {
    file: PathBuf,
    /// Where its bytes are, the bytes and the permissions. `None`: the
    /// file was not there.
    held: Option<(PathBuf, Vec<u8>, u32)>,
    /// The folders above it that were not there, nearest first.
    missing: Vec<PathBuf>,
    /// Whether the record already named it as a file that holds the line.
    recorded: bool,
    /// Whether this run wrote the file (or began to create it). A file
    /// this run never wrote is never written back: what it holds now is
    /// somebody else's.
    touched: bool,
    /// What this run wrote into it. The file is put back only while it
    /// still holds exactly these bytes.
    wrote: Option<Vec<u8>>,
}

impl Before {
    fn of(place: &Place<'_>, file: &Path, found: &Found) -> Before {
        let held = match found {
            Found::Missing => None,
            Found::File { target, bytes, meta, .. } => Some((target.clone(), bytes.clone(), mode_of(meta))),
        };
        Before {
            file: file.to_path_buf(),
            held,
            missing: file.parent().map(made::missing_folders).unwrap_or_default(),
            // (A record that cannot be read: the file counts as recorded, and is not forgotten.)
            recorded: made::line_files(place)
                .map_or(true, |files| files.iter().any(|recorded| recorded == file)),
            touched: false,
            wrote: None,
        }
    }

    /// What the file holds now (`None`: it is gone), looked at through the
    /// hook that lets a test play "another program" just before.
    fn holds_now(&self, place: &Place<'_>, target: &Path) -> io::Result<Option<Vec<u8>>> {
        place.boundary.before_replace(target);
        match fs::read(target) {
            Ok(bytes) => Ok(Some(bytes)),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(error) => Err(error),
        }
    }

    /// Make the file what it was. Whether anything had to be put back. `Err`
    /// when it could not be, or when the file does not hold what this run
    /// wrote any more (another program changed it): then it is left as it
    /// is, and the record still names it.
    fn put_back(&self, place: &Place<'_>) -> io::Result<bool> {
        let mut changed = false;
        if !self.touched {
            return Ok(false);
        }
        let changed_meanwhile =
            || io::Error::other("it holds something else now: another program changed it");
        match &self.held {
            None => {
                // A file this run created: deleted only while it holds what this run wrote.
                match self.holds_now(place, &self.file)? {
                    Some(now) if self.wrote.as_deref() == Some(now.as_slice()) => {
                        fs::remove_file(&self.file)?;
                        changed = true;
                    }
                    Some(_) => return Err(changed_meanwhile()),
                    None => {}
                }
                made::forget(place, &self.file);
                for folder in &self.missing {
                    changed |= fs::remove_dir(folder).is_ok();
                    made::forget(place, folder);
                }
            }
            Some((target, bytes, mode)) => match self.holds_now(place, target)? {
                // Not written (or written back already).
                Some(now) if now == *bytes => {}
                Some(now) if self.wrote.as_deref() == Some(now.as_slice()) => {
                    write_atomic(target, bytes, *mode)?;
                    changed = true;
                }
                Some(_) => return Err(changed_meanwhile()),
                None => return Err(io::Error::from(io::ErrorKind::NotFound)),
            },
        }
        if !self.recorded {
            made::forget_line(place, &self.file);
        }
        Ok(changed)
    }
}

/// Put the capture line for `shell` into its start-up files, into all of
/// them or into none. Every file is looked at first: when one cannot be
/// written, nothing is changed. When a write fails all the same, the files
/// written before it are made what they were again.
pub fn capture_on(place: &Place<'_>, shell: Shell) -> Result<CaptureOn, ShellFileError> {
    let line = line_for(place, shell).ok_or_else(|| ShellFileError::NoLine(place.program.clone()))?;
    // Every file that holds the line is remembered: a record that is there
    // and cannot be read stops this before any file is written. (A folder in
    // the record's place is a record that cannot be written: that is left to
    // the write, which fails and is taken back.)
    made::check_before_writing(place).map_err(ShellFileError::RecordUnreadable)?;
    let (files, login_bash_misses) = files_for(place, shell);
    let mut planned = Vec::new();
    for file in files {
        let found = look_to_write(place, &file, &line)?;
        planned.push((file, found));
    }
    let mut before = Vec::new();
    let mut changes = Vec::new();
    let mut created_bash_profile = None;
    for (file, found) in planned {
        before.push(Before::of(place, &file, &found));
        let last = before.len() - 1;
        let change = match put_line(place, &file, found, &line, &mut before[last]) {
            Ok(change) => change,
            Err(problem) => return Err(taken_back(place, &before, problem)),
        };
        if change == Change::Created && file == place.home.join(".bash_profile") {
            created_bash_profile = Some(file.clone());
        }
        changes.push(FileChange { file, change });
    }
    Ok(CaptureOn { shell, files: changes, before, login_bash_misses, created_bash_profile })
}

/// Look at a start-up file the line is to go into: what it holds, and
/// whether it can be written (see the module documentation).
fn look_to_write(place: &Place<'_>, file: &Path, line: &str) -> Result<Found, ShellFileError> {
    let found = find(file)?;
    // Where the new bytes are written: a file that is there is replaced
    // by a new one next to it.
    let written_at = match &found {
        Found::Missing => Some(file),
        Found::File { target, bytes, meta, .. } if with_capture_line_bytes(bytes, line) != *bytes => {
            if std::str::from_utf8(bytes).is_err() {
                return Err(ShellFileError::NotText(file.to_path_buf()));
            }
            if let Some(why) = harmed_by_rewrite(meta, place.uid) {
                return Err(ShellFileError::NotRewritten { file: file.to_path_buf(), why });
            }
            Some(target.as_path())
        }
        Found::File { .. } => None,
    };
    if let Some(folder) = written_at.and_then(|path| read_only_folder(path, place.uid)) {
        return Err(ShellFileError::ReadOnlyFolder { file: file.to_path_buf(), folder });
    }
    Ok(found)
}

/// Whether `target` still holds `bytes`: looked at again just before it is
/// replaced, so that what another program wrote since the first look is
/// not written over.
fn still_holds(place: &Place<'_>, target: &Path, bytes: &[u8]) -> Result<bool, ShellFileError> {
    place.boundary.before_replace(target);
    match fs::read(target) {
        Ok(now) => Ok(now == bytes),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(source) => Err(ShellFileError::Io { path: target.to_path_buf(), source }),
    }
}

/// Put the line into one file and remember that it holds it. When another
/// program changed the file between the look and the write, the edit
/// starts again from what the file holds now (`before` is then what the
/// file was at that second look), once.
fn put_line(
    place: &Place<'_>,
    file: &Path,
    found: Found,
    line: &str,
    before: &mut Before,
) -> Result<Change, ShellFileError> {
    let mut found = found;
    let mut looks = 1;
    let change = loop {
        match found {
            Found::Missing => {
                place.boundary.before_replace(file);
                if !exists(file) {
                    before.touched = true;
                    before.wrote = Some(format!("{line}\n").into_bytes());
                    create(place, file, line)?;
                    break Change::Created;
                }
            }
            Found::File { target, bytes, meta, .. } => {
                let edited = with_capture_line_bytes(&bytes, line);
                if edited == bytes {
                    break Change::Unchanged;
                }
                if still_holds(place, &target, &bytes)? {
                    before.touched = true;
                    before.wrote = Some(edited.clone());
                    write_atomic(&target, &edited, mode_of(&meta))
                        .map_err(|source| ShellFileError::Io { path: target.clone(), source })?;
                    break Change::Changed;
                }
            }
        }
        // The file is no longer what was read: nothing was written.
        if looks == LOOKS {
            return Err(ShellFileError::KeepsChanging(file.to_path_buf()));
        }
        looks += 1;
        found = look_to_write(place, file, line)?;
        *before = Before::of(place, file, &found);
    };
    made::remember_line(place, file).map_err(ShellFileError::Record)?;
    Ok(change)
}

/// A write failed (`problem`): make every file this run touched what it
/// was before, the last one first. The answer is the error to give: the
/// problem itself when nothing had been changed yet.
fn taken_back(place: &Place<'_>, before: &[Before], problem: ShellFileError) -> ShellFileError {
    let (mut any, mut left) = (false, Vec::new());
    for file in before.iter().rev() {
        match file.put_back(place) {
            Ok(changed) => any |= changed,
            Err(_) => left.push(file.file.clone()),
        }
    }
    if !left.is_empty() {
        ShellFileError::NotTakenBack { problem: Box::new(problem), left }
    } else if any {
        ShellFileError::TakenBack(Box::new(problem))
    } else {
        problem
    }
}

/// Create a start-up file that holds the line, and the folders it needs,
/// and remember that setup created them.
fn create(place: &Place<'_>, file: &Path, line: &str) -> Result<(), ShellFileError> {
    let io_error = |path: &Path| {
        let path = path.to_path_buf();
        move |source: io::Error| ShellFileError::Io { path, source }
    };
    if let Some(folder) = file.parent() {
        let missing = made::missing_folders(folder);
        if !missing.is_empty() {
            fs::create_dir_all(folder).map_err(io_error(folder))?;
            made::remember(place, &missing).map_err(ShellFileError::Record)?;
        }
    }
    write_atomic(file, format!("{line}\n").as_bytes(), NEW_FILE_MODE).map_err(io_error(file))?;
    made::remember(place, &[file.to_path_buf()]).map_err(ShellFileError::Record)
}

/// Take the capture line out of every start-up file that holds it: the
/// files the environment names now and the files setup put it into. Each
/// file is handled on its own; see the module documentation.
pub fn capture_off(place: &Place<'_>) -> CaptureOff {
    // Which files setup put the line into is in the record: when that cannot
    // be read, the files are not known, and none is changed.
    let recorded = match made::line_files(place) {
        Ok(recorded) => recorded,
        Err(unreadable) => {
            return CaptureOff {
                files: Vec::new(),
                left: vec![ShellFileError::RecordUnreadable(unreadable)],
            };
        }
    };
    let mut files = every_startup_file(place);
    for file in recorded {
        if !files.contains(&file) {
            files.push(file);
        }
    }
    let mut off = CaptureOff::default();
    for file in files {
        match line_out(place, &file) {
            Ok(Change::Unchanged) => {}
            Ok(change) => off.files.push(FileChange { file, change }),
            Err(problem) => off.left.push(problem),
        }
    }
    off
}

/// Take the line out of one file. `Err` when the file still holds it, or
/// could not be read. When another program changed the file between the
/// look and the write, the edit starts again from what the file holds
/// now, once.
fn line_out(place: &Place<'_>, file: &Path) -> Result<Change, ShellFileError> {
    for _ in 0..LOOKS {
        let found = match find(file) {
            Ok(found) => found,
            // A link to nothing, or something that is not a file, holds no line.
            Err(ShellFileError::BrokenLink(_) | ShellFileError::NotAFile(_)) => Found::Missing,
            Err(problem) => return Err(problem),
        };
        let Found::File { target, is_link, bytes, meta } = found else {
            made::forget_line(place, file);
            return Ok(Change::Unchanged);
        };
        if !has_capture_line_bytes(&bytes) {
            made::forget_line(place, file);
            return Ok(Change::Unchanged);
        }
        if let Some(why) = harmed_by_rewrite(&meta, place.uid) {
            return Err(ShellFileError::NotRewritten { file: file.to_path_buf(), why });
        }
        // The file is no longer what was read: nothing is written, and it
        // is looked at again.
        if !still_holds(place, &target, &bytes)? {
            continue;
        }
        let io_error = |source: io::Error| ShellFileError::Io { path: target.clone(), source };
        let edited = without_capture_line_bytes(&bytes);
        // (A record that cannot be read says nothing was made: the file stays.)
        let was_made = made::is_made(place, file).unwrap_or(false);
        let change = if edited.is_empty() && !is_link && was_made {
            fs::remove_file(&target).map_err(io_error)?;
            if let Some(folder) = file.parent() {
                let _ = made::remove_folders(place, folder);
            }
            Change::Deleted
        } else {
            write_atomic(&target, &edited, mode_of(&meta)).map_err(io_error)?;
            Change::Changed
        };
        // Gone, or holding what the person wrote: no longer setup's.
        made::forget(place, file);
        made::forget_line(place, file);
        return Ok(change);
    }
    Err(ShellFileError::KeepsChanging(file.to_path_buf()))
}
