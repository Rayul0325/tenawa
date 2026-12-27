//! tenawa file store: settings, connections, alert targets, ledgers and marks on local disk
//!
//! Everything tenawa keeps is a file on this computer, in two folders only
//! the owner's account can enter:
//!
//! | File | Folder | Holds |
//! |---|---|---|
//! | `settings.toml` | config | the settings, for a person to read and edit |
//! | `connections.json` | data | connections; their keys and tokens only in a non-reversible form |
//! | `login-clients.json` | data | the outside apps that registered to start logins (no secrets) |
//! | `alert-targets.json` | data | alert targets and their webhook keys |
//! | `alerts.jsonl` | data | the alert ledger (append-only, numbered) |
//! | `history.jsonl` | data | the call history (append-only) |
//! | `marks.json` | data | hidden and muted sessions of this computer |
//! | `ended-hidden.json` | data | the sessions of this computer that ended hidden, and when |
//! | `removed-computers.json` | data | the joined computers that were removed, and where their entries in the ledger and the history end |
//! | `join-key` | data | the join key of a joined computer |
//! | `screen-key` | data | the secret this computer's screen tokens are keyed with |
//! | `service-pipe` | data | the random value that names the service's pipe on Windows (made on every system) |
//!
//! How it behaves:
//!
//! - **Synchronous.** Plain `std` file calls, no async runtime. The capture
//!   path reads the settings with [`load_settings`] without opening a store.
//! - **No hidden inputs.** The folders are parameters, and "now" is a
//!   parameter wherever time matters. The store never reads the clock or the
//!   environment.
//! - **A crash never leaves a broken file.** Whole files are replaced
//!   atomically (temporary file in the same folder, flushed, renamed). The
//!   two append-only files skip a torn last line when read and cut it off
//!   before the next append.
//! - **Safe to share.** Every change holds one lock file in the data folder,
//!   so the service and a command line (or two threads) never lose each
//!   other's changes. Reads take no lock: they see the old file or the new.
//! - **A file with a mistake is reported, never replaced** by defaults or by
//!   an empty list.

mod alerts;
mod clients;
mod connections;
mod ended;
mod error;
mod fsio;
mod history;
mod marks;
#[cfg(any(windows, test))]
mod ownership;
mod removed;
mod secret;
mod service_pipe;
mod settings;
mod targets;
#[cfg(windows)]
mod winfs;
#[cfg(windows)]
pub use winfs::with_the_accounts_alone_attributes;

/// Windows: whether an account other than this one, the system (SYSTEM and the installer service
/// `TrustedInstaller`) and the Administrators group may write, replace or take over the file or
/// folder at `path` (a link and what it leads to are both looked
/// at). Nothing is changed. `Err` when that cannot be told.
#[cfg(windows)]
pub fn others_can_write(path: &Path) -> io::Result<bool> {
    winfs::others_can_write(path)
}

/// The time types of the store's API (`chrono::DateTime<chrono::Utc>`).
pub use chrono;

pub use alerts::{Alert, AlertKind, NewAlert, RecentAlerts};
pub use clients::{LoginClient, NewLoginClient};
pub use connections::{Connection, ConnectionKind, LoginTokens, NewConnection, Renewal, TokenLifetimes};
pub use ended::{EndedHidden, HiddenNow};
pub use error::{Result, StoreError};
pub use history::{HistoryEntry, HistoryQuery, MAX_KIND_CHARS, kind_word};
pub use marks::Mark;
pub use removed::RemovedComputer;
pub use secret::{KEY_PREFIX, SCREEN_KEY_FILE, Secret};
pub use service_pipe::{SERVICE_PIPE_FILE, ServicePipe, ServicePipeError, read_service_pipe};
pub use settings::{
    AddressSource, AlertSettings, CaptureSettings, EngineStart, HistorySettings, Language, LimitSettings,
    LoginSettings, OutsideAddress, RedactionSettings, RemoteSettings, Role, SETTINGS_FILE, Settings,
    StartMode, load_settings,
};
pub use targets::{AlertTarget, DeliveryError, NewTarget, TargetKind};

/// Make (or open) the lock file at `path` for writing, without cutting it, so that only this
/// account can use it (mode 0600 on Unix; on Windows an owner and a protected list of SYSTEM and
/// the account, made with the file). The caller takes the lock on it.
pub fn open_private_lock_file(path: &Path) -> io::Result<fs::File> {
    fsio::open_lock_file(path)
}

/// Replace a whole file so that only this account can use it (mode 0600 on Unix; on Windows an
/// owner and a protected list of SYSTEM and the account), the way the store writes its own files:
/// a crash leaves the old content or the new. The folder must be there. For the files in tenawa's
/// folders that the store does not know.
pub fn write_private_file(path: &Path, bytes: &[u8]) -> io::Result<()> {
    fsio::write_atomic(path, bytes).map_err(io::Error::other)
}

/// Make sure the folder at `path` is this account's alone, the way the store makes its own two
/// folders: made that way (with what is missing above it) when it is not there, looked at and
/// narrowed, or refused, when it is.
pub fn ensure_private_folder(path: &Path) -> io::Result<()> {
    fsio::ensure_private_dir(path).map_err(io::Error::other)
}

/// Open the log file at `path` to add lines at its end, so that only this account (and SYSTEM) can use
/// it (decision 0119): made with that owner and list when it is not there; one that is there is looked at
/// and put right as every file of tenawa is, or refused. Windows only: on Unix the log of the service is
/// made by what starts it.
#[cfg(windows)]
pub fn open_private_log(path: &Path) -> io::Result<fs::File> {
    winfs::create_file_if_missing(path)?;
    winfs::protect(path, false)?;
    fs::OpenOptions::new().append(true).open(path)
}

use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use tenawa_core::names::Dirs;

/// The files the store keeps in the data folder.
const DATA_FILES: [&str; 11] = [
    connections::CONNECTIONS_FILE,
    clients::CLIENTS_FILE,
    targets::TARGETS_FILE,
    alerts::ALERTS_FILE,
    history::HISTORY_FILE,
    marks::MARKS_FILE,
    ended::ENDED_HIDDEN_FILE,
    removed::REMOVED_FILE,
    secret::JOIN_KEY_FILE,
    secret::SCREEN_KEY_FILE,
    service_pipe::SERVICE_PIPE_FILE,
];

/// What [`Store::open`] makes sure of, one thing at a time.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Look {
    /// A folder: made owner-only when it is not there.
    Folder(PathBuf),
    /// A file that is there: tightened.
    File(PathBuf),
    /// The folder of the person's agent definitions and the definition files in it.
    Definitions(PathBuf),
}

/// The order in which `open` looks: **both folders first, then the files in them**. A file in a
/// folder that is somebody else's is never looked at, let alone repaired (on Windows a file is
/// repaired when it is looked at, and a folder that is refused must come before that).
fn looks(config: &Path, data: &Path) -> Vec<Look> {
    let mut looks = vec![Look::Folder(config.to_path_buf()), Look::Folder(data.to_path_buf())];
    looks.extend(DATA_FILES.iter().chain(&[fsio::LOCK_FILE]).map(|name| Look::File(data.join(name))));
    looks.push(Look::File(config.join(SETTINGS_FILE)));
    looks.push(Look::Definitions(config.join(tenawa_core::names::AGENTS_DIR)));
    looks
}

/// The store of one computer. Cheap to clone and safe to use from several
/// threads and processes at once.
#[derive(Debug, Clone)]
pub struct Store {
    config: PathBuf,
    data: PathBuf,
}

impl Store {
    /// Open the store in these folders (from `tenawa_core::names::dirs_from`).
    ///
    /// Both folders are created owner-only when missing and tightened when
    /// they exist with wider permissions, as are the store's files. Temporary
    /// files a crash left behind are deleted.
    ///
    /// On Windows "owner-only" is an owner and an access list (decision 0101): the folders and
    /// the files in them are looked at, the folder first. What is the account's own is repaired
    /// when its list is wider than SYSTEM and the account, what the Administrators group owns
    /// with exactly that list is taken back, and anything else (another owner, no access list at
    /// all, a link) is refused. That goes for the folder of the person's agent definitions in the
    /// config folder and the `*.toml` files in it too.
    pub fn open(dirs: &Dirs) -> Result<Store> {
        for look in looks(&dirs.config, &dirs.data) {
            match look {
                Look::Folder(path) => fsio::ensure_private_dir(&path)?,
                Look::File(path) => fsio::tighten_file(&path)?,
                Look::Definitions(path) => fsio::protect_definitions(&path)?,
            }
        }
        let store = Store { config: dirs.config.clone(), data: dirs.data.clone() };
        let _lock = store.lock()?;
        fsio::remove_stale_temps(&store.data, &DATA_FILES)?;
        fsio::remove_stale_temps(&store.config, &[SETTINGS_FILE])?;
        Ok(store)
    }

    /// The config folder (settings).
    pub fn config_dir(&self) -> &Path {
        &self.config
    }

    /// The data folder (everything else).
    pub fn data_dir(&self) -> &Path {
        &self.data
    }

    /// Delete what tenawa keeps in its two folders, and nothing else
    /// (`tenawa uninstall --purge`). Nothing is opened or created for it.
    ///
    /// In each folder that is there, every entry is looked at first: the
    /// store's own files (and the temporary files a crash left next to
    /// them), what `others` names, and in the config folder the folder of
    /// the person's own agent definition files (`*.toml` in it). A name is
    /// not enough: a file tenawa keeps is no folder, and a folder tenawa
    /// keeps holds only what tenawa puts there. When a folder holds
    /// anything else, **nothing in it is deleted**, and what is unknown is
    /// named in [`Purged::kept`], with the entries there that are
    /// tenawa's. The same when the config folder's settings file cannot be
    /// read as tenawa's settings: then the folder is not tenawa's.
    ///
    /// Both folders are looked at before anything is deleted in either:
    /// when one of them has to be kept, **nothing is deleted in the other
    /// either** (what lets a later run finish, and remove what was made
    /// above the folders, is in the data folder).
    ///
    /// Otherwise each entry is deleted on its own (a link is deleted, never
    /// what it leads to), the agent definition files are named in
    /// [`Purged::agent_files`], and the folder is removed once it is empty.
    /// The config folder goes first, then the data folder, and in it
    /// `others.last` after everything else: what lets a later run finish
    /// is there until nothing is left to finish.
    ///
    /// When deleting stops midway, the error carries what was deleted
    /// until then ([`PurgeStopped`]); purging again deletes the rest.
    pub fn purge(dirs: &Dirs, others: &Others<'_>) -> std::result::Result<Purged, PurgeStopped> {
        let mut purged = Purged::default();
        let data_files: Vec<&str> = DATA_FILES
            .iter()
            .copied()
            .chain([fsio::LOCK_FILE])
            .chain(others.data_files.iter().copied())
            .chain(others.last)
            .collect();
        let config_files: Vec<&str> =
            [SETTINGS_FILE].into_iter().chain(others.config_files.iter().copied()).collect();
        let agents = [OwnFolder { name: others.agents, files: &[], folders: &[] }];
        // A settings file that is not tenawa's makes the folder not tenawa's.
        let not_settings = load_settings(&dirs.config).err().map(|problem| problem.to_string());
        let config =
            Known { files: &config_files, folders: &agents, agents: Some(others.agents), last: None };
        let data =
            Known { files: &data_files, folders: others.data_folders, agents: None, last: others.last };
        let stopped = |source| PurgeStopped { done: Box::default(), source };
        let looked = [
            look_at(&dirs.config, &config, not_settings).map_err(stopped)?,
            look_at(&dirs.data, &data, None).map_err(stopped)?,
        ];
        // One folder that has to be kept keeps the other one too.
        purged.kept = looked.iter().flatten().filter_map(|looked| looked.kept.clone()).collect();
        if !purged.kept.is_empty() {
            return Ok(purged);
        }
        for (looked, known) in looked.into_iter().zip([&config, &data]) {
            if let Some(looked) = looked
                && let Err(source) = delete_looked(looked, known, &mut purged)
            {
                return Err(PurgeStopped { done: Box::new(purged), source });
            }
        }
        Ok(purged)
    }

    pub(crate) fn lock(&self) -> Result<fsio::DirLock> {
        fsio::lock_dir(&self.data)
    }

    pub(crate) fn data_file(&self, name: &str) -> PathBuf {
        self.data.join(name)
    }
}

/// What other parts of tenawa keep in its two folders besides the store's
/// own files, by name: what [`Store::purge`] also deletes as tenawa's.
#[derive(Debug, Clone, Copy)]
pub struct Others<'a> {
    /// Files in the data folder.
    pub data_files: &'a [&'a str],
    /// Folders in the data folder, each with what tenawa puts into it.
    pub data_folders: &'a [OwnFolder<'a>],
    /// Files in the config folder.
    pub config_files: &'a [&'a str],
    /// The folder in the config folder that holds the person's own agent
    /// definition files.
    pub agents: &'a str,
    /// A file in the data folder that is deleted after everything else in
    /// both folders (the record that lets a later run finish what this one
    /// could not).
    pub last: Option<&'a str>,
}

/// A folder tenawa keeps inside its data folder, and what tenawa puts into
/// it. It is deleted, whole, only when it holds nothing else.
#[derive(Debug, Clone, Copy)]
pub struct OwnFolder<'a> {
    pub name: &'a str,
    /// The files in it (and the temporary files a crash left next to them).
    pub files: &'a [&'a str],
    /// The folders in it: deleted whole, whatever they hold.
    pub folders: &'a [&'a str],
}

/// What [`Store::purge`] did.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Purged {
    /// The person's own agent definition files that were deleted.
    pub agent_files: Vec<PathBuf>,
    /// The folders that were deleted.
    pub removed: Vec<PathBuf>,
    /// The folders nothing was deleted in, and why.
    pub kept: Vec<Kept>,
    /// Every entry of the two folders that was deleted, in the order it
    /// went (a folder that went whole is in `removed` as well).
    pub deleted: Vec<PathBuf>,
}

/// A folder [`Store::purge`] deleted nothing in.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Kept {
    pub folder: PathBuf,
    /// The entries there that tenawa does not know (an entry inside a
    /// folder tenawa keeps is named `<folder>/<entry>`).
    pub unknown: Vec<String>,
    /// The entries there that are what tenawa keeps: the ones to delete by
    /// hand when they are to go.
    pub own: Vec<String>,
    /// Why the settings file there cannot be read as tenawa's settings,
    /// when it cannot.
    pub not_settings: Option<String>,
}

/// A purge that stopped midway: what was deleted until then, and why it
/// stopped. Purging again deletes the rest.
#[derive(Debug, thiserror::Error)]
#[error("{source}")]
pub struct PurgeStopped {
    pub done: Box<Purged>,
    #[source]
    pub source: StoreError,
}

/// The names in `folder`, sorted; `None` when it is not there.
fn entry_names(folder: &Path) -> Result<Option<Vec<String>>> {
    let entries = match fs::read_dir(folder) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        entries => entries.map_err(|error| fsio::io_error(folder, error))?,
    };
    let mut names = Vec::new();
    for entry in entries {
        names.push(
            entry.map_err(|error| fsio::io_error(folder, error))?.file_name().to_string_lossy().into_owned(),
        );
    }
    names.sort();
    Ok(Some(names))
}

/// Delete one entry: a file or a link (never what a link leads to), or a
/// folder, whole.
fn delete_entry(path: &Path) -> Result<()> {
    let failed = |error| fsio::io_error(path, error);
    let meta = match fs::symlink_metadata(path) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
        meta => meta.map_err(failed)?,
    };
    // Windows removes a junction, or a link to a folder, as a folder: `remove_dir` takes the link alone,
    // and `remove_file` is refused.
    #[cfg(windows)]
    if std::os::windows::fs::FileTypeExt::is_symlink_dir(&meta.file_type()) {
        return fs::remove_dir(path).map_err(failed);
    }
    if meta.is_dir() { fs::remove_dir_all(path) } else { fs::remove_file(path) }.map_err(failed)
}

/// What tenawa keeps in one of its folders.
struct Known<'a> {
    files: &'a [&'a str],
    folders: &'a [OwnFolder<'a>],
    /// The folder of the person's own agent definition files (one of
    /// `folders`): what it holds is looked at as agent definitions.
    agents: Option<&'a str>,
    /// The file that is deleted after everything else.
    last: Option<&'a str>,
}

/// Whether `name` in `folder` is one of `files` (or a temporary file a
/// crash left next to one), and is no folder: a folder under the name of a
/// file is not what tenawa put there.
fn is_own_file(folder: &Path, name: &str, files: &[&str]) -> bool {
    let named = files.contains(&name) || files.iter().any(|file| name.starts_with(&format!(".{file}.tmp-")));
    named && fs::symlink_metadata(folder.join(name)).is_ok_and(|meta| !meta.is_dir())
}

/// One of tenawa's folders as it was found.
struct Looked {
    folder: PathBuf,
    /// The names in it, sorted.
    names: Vec<String>,
    /// The person's own agent definition files in it.
    definitions: Vec<PathBuf>,
    /// Why nothing is deleted in it, when nothing is.
    kept: Option<Kept>,
}

/// Look at one of tenawa's folders; see [`Store::purge`]. `not_settings` is
/// why the settings file in it is not tenawa's, when it is not. `None`
/// when the folder is not there.
fn look_at(folder: &Path, known: &Known<'_>, not_settings: Option<String>) -> Result<Option<Looked>> {
    let Some(names) = entry_names(folder)? else { return Ok(None) };
    let (mut unknown, mut own) = (Vec::new(), Vec::new());
    // The person's own agent definition files: named as they go.
    let mut definitions = Vec::new();
    for name in &names {
        let path = folder.join(name);
        let Some(kept) = known.folders.iter().find(|kept| kept.name == name) else {
            if is_own_file(folder, name, known.files) {
                own.push(name.clone())
            } else {
                unknown.push(name.clone())
            }
            continue;
        };
        let meta = fs::symlink_metadata(&path).map_err(|error| fsio::io_error(&path, error))?;
        if meta.file_type().is_symlink() {
            // A link in place of the folder is deleted as a link, with
            // nothing behind it.
            own.push(name.clone());
            continue;
        }
        if !meta.is_dir() {
            // A file under the name of a folder is not what tenawa put there.
            unknown.push(name.clone());
            continue;
        }
        // A folder tenawa keeps: only with nothing else in it.
        let before = unknown.len();
        for inside in entry_names(&path)?.unwrap_or_default() {
            let entry = path.join(&inside);
            if known.agents == Some(name.as_str()) {
                let definition = inside.ends_with(".toml")
                    && !inside.starts_with('.')
                    && fs::symlink_metadata(&entry).is_ok_and(|meta| !meta.is_dir());
                if definition {
                    definitions.push(entry);
                    continue;
                }
            } else if kept.folders.contains(&inside.as_str()) || is_own_file(&path, &inside, kept.files) {
                continue;
            }
            unknown.push(format!("{name}/{inside}"));
        }
        if unknown.len() == before {
            own.push(name.clone());
        }
    }
    let kept = (!unknown.is_empty() || not_settings.is_some()).then(|| Kept {
        folder: folder.to_path_buf(),
        unknown,
        own,
        not_settings,
    });
    Ok(Some(Looked { folder: folder.to_path_buf(), names, definitions, kept }))
}

/// Delete what was found in one of tenawa's folders, and the folder.
fn delete_looked(looked: Looked, known: &Known<'_>, purged: &mut Purged) -> Result<()> {
    let Looked { folder, names, definitions, .. } = looked;
    let folder = folder.as_path();
    // The lock of a data folder is held while its files go.
    let lock =
        if names.iter().any(|name| name == fsio::LOCK_FILE) { Some(fsio::lock_dir(folder)?) } else { None };
    for definition in definitions {
        delete_entry(&definition)?;
        purged.agent_files.push(definition);
    }
    // The lock file and then `last` go after everything else.
    let is_late = |name: &str| name == fsio::LOCK_FILE || known.last == Some(name);
    let late = [Some(fsio::LOCK_FILE), known.last].into_iter().flatten();
    let in_order = names.iter().map(String::as_str).filter(|name| !is_late(name)).chain(late);
    // What `last` holds, kept while its folder is still there.
    let mut last_held = None;
    for name in in_order.filter(|name| names.iter().any(|there| there == name)) {
        let path = folder.join(name);
        if known.last == Some(name) {
            last_held = fs::read(&path).ok().map(|bytes| (path.clone(), bytes));
        }
        delete_entry(&path)?;
        purged.deleted.push(path);
    }
    drop(lock);
    if let Err(error) = fs::remove_dir(folder) {
        // `last` had to go before its folder could. The folder stays, so it goes back as it was: it is
        // what lets the next run finish.
        if let Some((path, bytes)) = last_held
            && fsio::write_atomic(&path, &bytes).is_ok()
        {
            purged.deleted.retain(|gone| *gone != path);
        }
        return Err(fsio::io_error(folder, error));
    }
    purged.removed.push(folder.to_path_buf());
    Ok(())
}

#[cfg(test)]
pub(crate) mod testutil {
    use super::*;
    use chrono::{DateTime, Utc};
    #[cfg(unix)]
    use std::os::unix::fs::PermissionsExt;
    use std::sync::atomic::{AtomicU64, Ordering};
    use tenawa_core::CallerKind;

    static COUNTER: AtomicU64 = AtomicU64::new(0);

    /// A scratch place for one test, deleted when the test ends. The config
    /// and data folders inside it do not exist until a store is opened.
    pub(crate) struct Scratch {
        root: PathBuf,
    }

    impl Scratch {
        pub(crate) fn new() -> Scratch {
            let unique = COUNTER.fetch_add(1, Ordering::Relaxed);
            let root =
                std::env::temp_dir().join(format!("tenawa-store-test-{}-{unique}", std::process::id()));
            let _ = fs::remove_dir_all(&root);
            fs::create_dir_all(&root).unwrap();
            Scratch { root }
        }

        pub(crate) fn dirs(&self) -> Dirs {
            Dirs {
                config: self.root.join("config").join("tenawa"),
                data: self.root.join("data").join("tenawa"),
            }
        }

        /// Open the store (again): every call is a fresh open, like a restart.
        pub(crate) fn store(&self) -> Store {
            Store::open(&self.dirs()).unwrap()
        }
    }

    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.root);
        }
    }

    pub(crate) fn at(time: &str) -> DateTime<Utc> {
        DateTime::parse_from_rfc3339(time).unwrap().with_timezone(&Utc)
    }

    /// The permission bits of a file or folder: only Unix has them.
    #[cfg(unix)]
    pub(crate) fn mode_of(path: &Path) -> u32 {
        fs::metadata(path).unwrap().permissions().mode() & 0o777
    }

    /// Every file below these folders.
    pub(crate) fn files_under(roots: &[&Path]) -> Vec<PathBuf> {
        let mut files = Vec::new();
        let mut pending: Vec<PathBuf> = roots.iter().map(|root| root.to_path_buf()).collect();
        while let Some(dir) = pending.pop() {
            for entry in fs::read_dir(&dir).unwrap() {
                let path = entry.unwrap().path();
                if path.is_dir() { pending.push(path) } else { files.push(path) }
            }
        }
        files
    }

    pub(crate) fn alert(time: &str, kind: AlertKind) -> NewAlert {
        NewAlert {
            at: at(time),
            kind,
            wait_kind: None,
            id: "s1".to_string(),
            host: "main".to_string(),
            name: None,
            title: None,
            msg: None,
            turn: None,
            reminder: false,
            after_restart: false,
        }
    }

    pub(crate) fn call(time: &str, caller: &str, tool: &str) -> HistoryEntry {
        HistoryEntry {
            at: at(time),
            caller: caller.to_string(),
            caller_kind: if caller == "cli" { CallerKind::Cli } else { CallerKind::Connection },
            tool: tool.to_string(),
            host: None,
            session: None,
            ok: true,
            error: None,
            ms: 3,
            kind: None,
        }
    }
}

#[cfg(test)]
mod tests {
    #[cfg(unix)]
    use super::testutil::mode_of;
    use super::testutil::{Scratch, alert, at, call, files_under};
    use super::*;
    use std::collections::BTreeSet;
    #[cfg(unix)]
    use std::os::unix::fs::PermissionsExt;
    use std::thread;
    use tenawa_core::Level;

    fn fill(store: &Store) {
        let now = at("2026-03-01T10:00:00Z");
        store.update_settings(|settings| settings.start_mode = Some(StartMode::Ask)).unwrap();
        store
            .create_connection(NewConnection::Key { name: "bot".to_string(), level: Level::View }, now)
            .unwrap();
        store
            .add_alert_target(
                NewTarget {
                    kind: TargetKind::Webhook,
                    value: "https://hooks.example.com/in".to_string(),
                    kinds: BTreeSet::from([AlertKind::NeedsYou]),
                    key: Some(Secret::new("whk_1")),
                    added_by: "cli".to_string(),
                },
                now,
            )
            .unwrap();
        store.append_alert(alert("2026-03-01T10:00:00Z", AlertKind::NeedsYou)).unwrap();
        store.append_history(&call("2026-03-01T10:00:00Z", "bot", "overview")).unwrap();
        store.set_mark(Mark::Hidden, "s1").unwrap();
        store.set_mark(Mark::Muted, "s2").unwrap();
        store.set_mark(Mark::Hidden, "s3").unwrap();
        store.forget_ended_mark(Mark::Hidden, "s3", now).unwrap();
        store.save_join_key(&Secret::new("tnw_join")).unwrap();
        store.screen_key().unwrap();
        store.service_pipe().unwrap();
        store.note_computer_removed("mb", now).unwrap();
        let app = NewLoginClient {
            name: "app".to_string(),
            redirect_uris: vec!["https://app.example/back".to_string()],
        };
        store.register_login_client(app, 5, now).unwrap();
    }

    #[test]
    #[cfg(unix)]
    fn new_folders_are_owner_only() {
        let scratch = Scratch::new();
        let store = scratch.store();
        assert_eq!(mode_of(store.data_dir()), 0o700);
        assert_eq!(mode_of(store.config_dir()), 0o700);
    }

    #[test]
    #[cfg(unix)]
    fn existing_folders_with_wider_permissions_are_tightened() {
        let scratch = Scratch::new();
        let dirs = scratch.dirs();
        for dir in [&dirs.config, &dirs.data] {
            fs::create_dir_all(dir).unwrap();
            fs::set_permissions(dir, fs::Permissions::from_mode(0o755)).unwrap();
        }
        let store = Store::open(&dirs).unwrap();
        assert_eq!(mode_of(store.data_dir()), 0o700);
        assert_eq!(mode_of(store.config_dir()), 0o700);
    }

    #[test]
    #[cfg(unix)]
    fn every_file_is_owner_only() {
        let scratch = Scratch::new();
        let store = scratch.store();
        fill(&store);
        let files = files_under(&[store.config_dir(), store.data_dir()]);
        let names: BTreeSet<String> =
            files.iter().map(|path| path.file_name().unwrap().to_string_lossy().into_owned()).collect();
        let expected: BTreeSet<String> = DATA_FILES
            .iter()
            .chain(&[SETTINGS_FILE, fsio::LOCK_FILE])
            .map(|name| (*name).to_string())
            .collect();
        assert_eq!(names, expected, "exactly the store's files, and no temporary file left");
        for path in files {
            assert_eq!(mode_of(&path), 0o600, "{}", path.display());
        }
    }

    #[test]
    #[cfg(unix)]
    fn existing_files_with_wider_permissions_are_tightened() {
        let scratch = Scratch::new();
        let store = scratch.store();
        fill(&store);
        let files = files_under(&[store.config_dir(), store.data_dir()]);
        for path in &files {
            fs::set_permissions(path, fs::Permissions::from_mode(0o644)).unwrap();
        }
        scratch.store();
        for path in &files {
            assert_eq!(mode_of(path), 0o600, "{}", path.display());
        }
    }

    #[test]
    fn the_folders_are_looked_at_before_any_file_in_them() {
        let (config, data) = (Path::new("c"), Path::new("d"));
        let looks = looks(config, data);
        assert_eq!(looks[..2], [Look::Folder(config.to_path_buf()), Look::Folder(data.to_path_buf())]);
        // Every file, and the definitions, come after the folder they are in.
        for (at, look) in looks.iter().enumerate() {
            let path = match look {
                Look::Folder(_) => continue,
                Look::File(path) | Look::Definitions(path) => path,
            };
            let folder = Look::Folder(path.parent().unwrap().to_path_buf());
            let first = looks.iter().position(|look| *look == folder);
            assert!(first.is_some_and(|folder_at| folder_at < at), "{path:?} is looked at before its folder");
        }
        // And what is looked at is what the store keeps: the data files, the lock, the settings and
        // the definitions.
        assert_eq!(looks.len(), 2 + DATA_FILES.len() + 1 + 1 + 1);
        assert!(looks.contains(&Look::File(data.join(fsio::LOCK_FILE))));
        assert!(looks.contains(&Look::File(config.join(SETTINGS_FILE))));
        assert!(looks.contains(&Look::Definitions(config.join("agents"))));
    }

    #[test]
    fn everything_survives_a_reopen() {
        let scratch = Scratch::new();
        fill(&scratch.store());

        let store = scratch.store();
        assert_eq!(store.settings().unwrap().start_mode, Some(StartMode::Ask));
        let connections = store.connections().unwrap();
        assert_eq!(connections.len(), 1);
        assert_eq!((connections[0].name.as_str(), connections[0].level), ("bot", Some(Level::View)));
        let targets = store.alert_targets().unwrap();
        assert_eq!(targets.len(), 1);
        assert_eq!(targets[0].value, "https://hooks.example.com/in");
        assert_eq!(store.alert_target_key(&targets[0].target_id).unwrap().unwrap().expose(), "whk_1");
        assert_eq!(store.alerts_after(0, 10).unwrap().len(), 1);
        assert_eq!(store.last_alert_seq().unwrap(), 1);
        assert_eq!(store.history(&HistoryQuery::newest(10)).unwrap().len(), 1);
        assert_eq!(store.marked(Mark::Hidden).unwrap(), BTreeSet::from(["s1".to_string()]));
        assert_eq!(store.marked(Mark::Muted).unwrap(), BTreeSet::from(["s2".to_string()]));
        let ended = EndedHidden::new("s3", at("2026-03-01T10:00:00Z"));
        assert_eq!(store.ended_hidden().unwrap(), [ended]);
        assert_eq!(store.join_key().unwrap().unwrap().expose(), "tnw_join");
    }

    #[test]
    fn a_crash_before_the_rename_leaves_the_old_file_and_a_reopen_cleans_up() {
        let scratch = Scratch::new();
        let store = scratch.store();
        let now = at("2026-03-01T10:00:00Z");
        let (bot, bot_key) = store
            .create_connection(NewConnection::Key { name: "bot".to_string(), level: Level::View }, now)
            .unwrap();
        store.update_settings(|settings| settings.start_mode = Some(StartMode::Ask)).unwrap();
        let connections_before = fs::read(store.data_dir().join("connections.json")).unwrap();
        let settings_before = fs::read(store.settings_path()).unwrap();

        // The process dies after the temporary file is written, before the rename.
        fsio::CRASH_BEFORE_RENAME.set(true);
        let crashed =
            store.create_connection(NewConnection::Key { name: "lost".to_string(), level: Level::Full }, now);
        assert!(crashed.is_err());
        fsio::CRASH_BEFORE_RENAME.set(true);
        assert!(store.update_settings(|settings| settings.start_mode = Some(StartMode::Bypass)).is_err());

        let leftovers = |store: &Store| {
            files_under(&[store.config_dir(), store.data_dir()])
                .into_iter()
                .filter(|path| path.file_name().unwrap().to_string_lossy().contains(".tmp-"))
                .count()
        };
        assert_eq!(leftovers(&store), 2, "the crash left its temporary files behind");
        assert_eq!(fs::read(store.data_dir().join("connections.json")).unwrap(), connections_before);
        assert_eq!(fs::read(store.settings_path()).unwrap(), settings_before);

        let reopened = scratch.store();
        assert_eq!(leftovers(&reopened), 0, "a reopen deletes them");
        assert_eq!(reopened.connections().unwrap(), std::slice::from_ref(&bot));
        assert_eq!(reopened.find_connection(bot_key.expose()).unwrap(), Some(bot));
        assert_eq!(reopened.settings().unwrap().start_mode, Some(StartMode::Ask));
        // And the store keeps working.
        reopened
            .create_connection(NewConnection::Key { name: "next".to_string(), level: Level::Full }, now)
            .unwrap();
        assert_eq!(reopened.connections().unwrap().len(), 2);
    }

    #[test]
    fn a_torn_last_line_is_skipped_and_the_next_append_is_valid() {
        let scratch = Scratch::new();
        let store = scratch.store();
        store.append_alert(alert("2026-03-01T10:00:00Z", AlertKind::Done)).unwrap();
        store.append_alert(alert("2026-03-01T10:00:01Z", AlertKind::Done)).unwrap();
        store.append_history(&call("2026-03-01T10:00:00Z", "bot", "overview")).unwrap();

        // The power goes out in the middle of writing the next line of each ledger.
        let alerts_path = store.data_dir().join("alerts.jsonl");
        let history_path = store.data_dir().join("history.jsonl");
        let tear = |path: &Path, fragment: &[u8]| {
            let mut bytes = fs::read(path).unwrap();
            bytes.extend_from_slice(fragment);
            fs::write(path, bytes).unwrap();
        };
        tear(&alerts_path, b"{\"seq\":3,\"at\":\"2026-03-01T10:00:02Z\",\"kind\":\"do");
        tear(&history_path, b"{\"at\":\"2026-03-01T10:00:01Z\",\"caller\":\"bo");

        // Reading skips the torn line.
        let store = scratch.store();
        let seqs = |store: &Store| -> Vec<u64> {
            store.alerts_after(0, 10).unwrap().into_iter().map(|alert| alert.seq).collect()
        };
        let tools = |store: &Store| -> Vec<String> {
            store.history(&HistoryQuery::newest(10)).unwrap().into_iter().map(|entry| entry.tool).collect()
        };
        assert_eq!(seqs(&store), [1, 2]);
        assert_eq!(store.last_alert_seq().unwrap(), 2);
        assert_eq!(tools(&store), ["overview"]);

        // The next append gives a file in which every line is whole again.
        let next = store.append_alert(alert("2026-03-01T10:00:03Z", AlertKind::Error)).unwrap();
        assert_eq!(next.seq, 3);
        store.append_history(&call("2026-03-01T10:00:02Z", "bot", "look")).unwrap();
        assert_eq!(seqs(&store), [1, 2, 3]);
        assert_eq!(tools(&store), ["look", "overview"]);
        for (path, lines) in [(&alerts_path, 3), (&history_path, 2)] {
            let text = fs::read_to_string(path).unwrap();
            assert!(text.ends_with('\n'));
            assert_eq!(text.lines().count(), lines);
            for line in text.lines() {
                serde_json::from_str::<serde_json::Value>(line)
                    .unwrap_or_else(|error| panic!("bad line `{line}`: {error}"));
            }
        }
    }

    #[test]
    fn changes_from_several_threads_are_never_lost() {
        let scratch = Scratch::new();
        let store = scratch.store();
        let workers: Vec<_> = (0..6)
            .map(|worker| {
                let store = store.clone();
                thread::spawn(move || {
                    for round in 0..4 {
                        let name = format!("w{worker}-{round}");
                        store
                            .create_connection(
                                NewConnection::Key { name: name.clone(), level: Level::View },
                                at("2026-03-01T10:00:00Z"),
                            )
                            .unwrap();
                        store.set_mark(Mark::Muted, &name).unwrap();
                        store.append_alert(alert("2026-03-01T10:00:00Z", AlertKind::Done)).unwrap();
                    }
                })
            })
            .collect();
        for worker in workers {
            worker.join().unwrap();
        }
        assert_eq!(store.connections().unwrap().len(), 24);
        assert_eq!(store.marked(Mark::Muted).unwrap().len(), 24);
        let seqs: Vec<u64> = store.alerts_after(0, 100).unwrap().into_iter().map(|alert| alert.seq).collect();
        assert_eq!(seqs, (1..=24).collect::<Vec<u64>>(), "every number exactly once, in order");
    }

    #[test]
    #[cfg(unix)]
    fn purge_deletes_what_tenawa_keeps_and_names_the_persons_agent_definitions() {
        let scratch = Scratch::new();
        let dirs = scratch.dirs();
        fill(&scratch.store());
        let agent = dirs.config.join("agents").join("mine.toml");
        fs::create_dir_all(agent.parent().unwrap()).unwrap();
        fs::write(&agent, "name = \"mine\"\n").unwrap();
        // What the service and setup keep there, and a temporary file a crash left.
        fs::write(dirs.data.join("service.lock"), "").unwrap();
        fs::write(dirs.data.join("setup-made"), "made\t/h/.config\n").unwrap();
        fs::create_dir_all(dirs.data.join("tunnel").join("old")).unwrap();
        fs::write(dirs.data.join("tunnel").join("config.yml"), "tunnel: x\n").unwrap();
        fs::write(dirs.data.join("tunnel").join(".config.yml.tmp-1-2"), "tun").unwrap();
        fs::write(dirs.data.join("tunnel").join("old").join("anything"), "x").unwrap();
        fs::write(dirs.data.join(".connections.json.tmp-1-2"), "{").unwrap();

        let purged = Store::purge(&dirs, &others()).unwrap();
        assert_eq!(purged.agent_files, [agent]);
        assert_eq!(purged.removed, [dirs.config.clone(), dirs.data.clone()]);
        assert_eq!(purged.kept, []);
        assert!(!dirs.data.exists() && !dirs.config.exists());
        assert!(purged.deleted.contains(&dirs.data.join("tunnel")), "{:?}", purged.deleted);

        // Purging again, or where nothing is, deletes and creates nothing.
        assert_eq!(Store::purge(&dirs, &others()).unwrap(), Purged::default());
        assert!(!dirs.data.exists() && !dirs.config.exists());
    }

    /// What the service and setup keep in tenawa's folders, as the command line names it.
    #[cfg(unix)]
    fn others() -> Others<'static> {
        Others {
            data_files: &["service.lock"],
            data_folders: &[OwnFolder { name: "tunnel", files: &["config.yml"], folders: &["old"] }],
            config_files: &[],
            agents: "agents",
            last: Some("setup-made"),
        }
    }

    #[cfg(unix)]
    fn kept(folder: &Path, unknown: &[&str], own: &[&str]) -> Kept {
        let names = |names: &[&str]| names.iter().map(|name| (*name).to_string()).collect();
        Kept { folder: folder.to_path_buf(), unknown: names(unknown), own: names(own), not_settings: None }
    }

    #[test]
    #[cfg(unix)]
    fn a_folder_that_holds_anything_else_is_not_touched_and_what_is_there_is_named() {
        let scratch = Scratch::new();
        let dirs = scratch.dirs();
        fill(&scratch.store());
        // Something of the person's in the data folder (it was pointed at a folder of theirs).
        fs::write(dirs.data.join("thesis.odt"), "mine").unwrap();
        let data = files_under(&[&dirs.data]);
        let purged = Store::purge(&dirs, &others()).unwrap();
        // What is unknown is named, and next to it what is tenawa's there.
        let own: Vec<String> = purged.kept[0].own.clone();
        assert_eq!(
            purged.kept,
            [kept(&dirs.data, &["thesis.odt"], &[])].map(|kept| Kept { own: own.clone(), ..kept })
        );
        assert!(
            own.contains(&".lock".to_string()) && own.contains(&"connections.json".to_string()),
            "{own:?}"
        );
        assert!(!own.contains(&"thesis.odt".to_string()), "{own:?}");
        assert_eq!(files_under(&[&dirs.data]), data, "nothing in it was deleted");
        // The other folder holds only what tenawa keeps, and stays all the same: nothing is
        // deleted in either while one of them has to be kept.
        assert_eq!((purged.removed.len(), purged.deleted.len()), (0, 0));
        assert!(dirs.config.join(SETTINGS_FILE).is_file());
        // The person's file moved out: now both go.
        fs::remove_file(dirs.data.join("thesis.odt")).unwrap();
        let purged = Store::purge(&dirs, &others()).unwrap();
        assert_eq!(purged.removed, [dirs.config.clone(), dirs.data.clone()]);
    }

    #[test]
    #[cfg(unix)]
    fn what_is_in_the_agents_folder_and_is_no_agent_definition_keeps_the_config_folder() {
        let scratch = Scratch::new();
        let dirs = scratch.dirs();
        fill(&scratch.store());
        let agents = dirs.config.join("agents");
        fs::create_dir_all(agents.join("old")).unwrap();
        fs::write(agents.join("mine.toml"), "name = \"mine\"\n").unwrap();
        fs::write(agents.join("notes.txt"), "mine").unwrap();
        let purged = Store::purge(&dirs, &others()).unwrap();
        assert_eq!(
            purged.kept,
            [kept(&dirs.config, &["agents/notes.txt", "agents/old"], &["settings.toml"])]
        );
        assert!(agents.join("mine.toml").is_file() && dirs.config.join(SETTINGS_FILE).is_file());
        assert_eq!(purged.agent_files, Vec::<PathBuf>::new());
    }

    #[test]
    #[cfg(unix)]
    fn a_link_among_tenawas_files_is_deleted_and_never_what_it_leads_to() {
        let scratch = Scratch::new();
        let dirs = scratch.dirs();
        fill(&scratch.store());
        let elsewhere = scratch.dirs().data.parent().unwrap().join("elsewhere");
        fs::create_dir_all(&elsewhere).unwrap();
        fs::write(elsewhere.join("keep.txt"), "mine").unwrap();
        fs::remove_file(dirs.data.join("marks.json")).unwrap();
        std::os::unix::fs::symlink(elsewhere.join("keep.txt"), dirs.data.join("marks.json")).unwrap();
        std::os::unix::fs::symlink(&elsewhere, dirs.data.join("tunnel")).unwrap();
        // The agents folder is a link to a folder of the person's definitions elsewhere.
        let definitions = elsewhere.join("agents");
        fs::create_dir_all(&definitions).unwrap();
        fs::write(definitions.join("mine.toml"), "program = \"mine\"\n").unwrap();
        std::os::unix::fs::symlink(&definitions, dirs.config.join("agents")).unwrap();
        let purged = Store::purge(&dirs, &others()).unwrap();
        assert!(!dirs.data.exists() && !dirs.config.exists());
        assert_eq!(fs::read_to_string(elsewhere.join("keep.txt")).unwrap(), "mine");
        assert_eq!(fs::read_to_string(definitions.join("mine.toml")).unwrap(), "program = \"mine\"\n");
        assert_eq!(purged.agent_files, Vec::<PathBuf>::new());
    }

    #[test]
    #[cfg(unix)]
    fn a_name_tenawa_uses_is_not_enough_what_is_under_it_has_to_be_tenawas() {
        // Another program's folder was named as tenawa's data folder: it has a `tunnel`
        // folder of its own, and a folder where tenawa keeps a file.
        let cases: [(&str, &[&str], &[&str]); 4] = [
            ("tunnel/notes.txt", &["tunnel/notes.txt"], &[]),
            // A folder under the name of a file tenawa keeps in its `tunnel` folder.
            ("tunnel/config.yml/x", &["tunnel/config.yml"], &[]),
            // A folder under the name of one of tenawa's files.
            ("history.jsonl/2026/log", &["history.jsonl"], &[]),
            // What tenawa puts into its folder, and nothing else: the folder is tenawa's.
            ("tunnel/old/whatever", &[], &["tunnel"]),
        ];
        for (theirs, unknown, own) in cases {
            let scratch = Scratch::new();
            let dirs = scratch.dirs();
            fs::create_dir_all(dirs.data.join(theirs).parent().unwrap()).unwrap();
            fs::write(dirs.data.join(theirs), "theirs").unwrap();
            let before = files_under(&[&dirs.data]);
            let purged = Store::purge(&dirs, &others()).unwrap();
            if unknown.is_empty() {
                assert_eq!(purged.kept, [], "{theirs}");
                assert!(!dirs.data.exists(), "{theirs}");
                continue;
            }
            assert_eq!(purged.kept, [kept(&dirs.data, unknown, own)], "{theirs}");
            assert_eq!(files_under(&[&dirs.data]), before, "{theirs}: nothing in it was deleted");
        }
        // A file where tenawa keeps a folder.
        let scratch = Scratch::new();
        let dirs = scratch.dirs();
        fs::create_dir_all(&dirs.data).unwrap();
        fs::write(dirs.data.join("tunnel"), "a file of theirs").unwrap();
        let purged = Store::purge(&dirs, &others()).unwrap();
        assert_eq!(purged.kept, [kept(&dirs.data, &["tunnel"], &[])]);
        assert!(dirs.data.join("tunnel").is_file());
    }

    #[test]
    #[cfg(unix)]
    fn a_settings_file_that_is_not_tenawas_keeps_the_config_folder() {
        // Another program's folder was named as tenawa's config folder.
        let scratch = Scratch::new();
        let dirs = scratch.dirs();
        fill(&scratch.store());
        fs::write(dirs.config.join(SETTINGS_FILE), "[window]\nwidth = 80\n").unwrap();
        fs::create_dir_all(dirs.config.join("agents")).unwrap();
        let config = files_under(&[&dirs.config]);
        let purged = Store::purge(&dirs, &others()).unwrap();
        let [kept] = &purged.kept[..] else { panic!("{:?}", purged.kept) };
        assert_eq!((kept.folder.clone(), kept.unknown.len()), (dirs.config.clone(), 0));
        assert_eq!(kept.own, ["agents", "settings.toml"]);
        assert!(
            kept.not_settings
                .as_ref()
                .is_some_and(|why| why.contains("settings.toml") && why.contains("line 1")),
            "{kept:?}"
        );
        assert_eq!(files_under(&[&dirs.config]), config, "nothing in it was deleted");
        // The data folder holds only what tenawa keeps, and stays all the same.
        assert_eq!(purged.removed, Vec::<PathBuf>::new());
        assert!(dirs.data.is_dir());
    }

    #[test]
    #[cfg(unix)]
    fn a_purge_that_stops_midway_says_what_went_and_the_next_one_finishes() {
        let scratch = Scratch::new();
        let dirs = scratch.dirs();
        fill(&scratch.store());
        fs::write(dirs.data.join("setup-made"), "made\t/h/.config\n").unwrap();
        // A folder of tenawa's that cannot be emptied (it takes no changes).
        let stuck = dirs.data.join("tunnel");
        fs::create_dir_all(&stuck).unwrap();
        fs::write(stuck.join("config.yml"), "tunnel: x\n").unwrap();
        fs::set_permissions(&stuck, fs::Permissions::from_mode(0o500)).unwrap();
        if fs::write(stuck.join("probe"), "").is_ok() {
            fs::set_permissions(&stuck, fs::Permissions::from_mode(0o700)).unwrap();
            let _ = std::io::Write::write_all(
                &mut io::stderr(),
                b"SKIPPED: a folder that takes no changes (the tests run as root)\n",
            );
            return;
        }
        let stopped = Store::purge(&dirs, &others()).unwrap_err();
        fs::set_permissions(&stuck, fs::Permissions::from_mode(0o700)).unwrap();
        assert!(
            matches!(&stopped.source, StoreError::Io { path, .. } if path.starts_with(&stuck)),
            "{stopped:?}"
        );
        // The config folder went, and the entries of the data folder before the one that is stuck.
        assert_eq!(stopped.done.removed, std::slice::from_ref(&dirs.config));
        assert!(stopped.done.deleted.contains(&dirs.data.join("connections.json")), "{:?}", stopped.done);
        // What is deleted last is still there, with the lock file.
        assert!(dirs.data.join("setup-made").is_file() && dirs.data.join(fsio::LOCK_FILE).is_file());
        // Again: the rest goes.
        let purged = Store::purge(&dirs, &others()).unwrap();
        assert_eq!(purged.removed, std::slice::from_ref(&dirs.data));
        assert!(!dirs.data.exists());
    }

    #[test]
    fn the_documented_files_are_the_files_the_store_keeps() {
        // The rows of the table at the top of this file: `| `<file>` | <folder> | ... |`.
        let mut documented: Vec<(String, String)> = include_str!("lib.rs")
            .lines()
            .filter_map(|line| line.strip_prefix("//! | `"))
            .filter_map(|row| {
                let (file, rest) = row.split_once("` | ")?;
                let (folder, _) = rest.split_once(" | ")?;
                Some((folder.to_string(), file.to_string()))
            })
            .collect();
        documented.sort();
        let mut kept: Vec<(String, String)> = DATA_FILES
            .iter()
            .map(|file| ("data".to_string(), (*file).to_string()))
            .chain([("config".to_string(), SETTINGS_FILE.to_string())])
            .collect();
        kept.sort();
        assert_eq!(documented, kept);
    }

    #[test]
    fn the_store_never_reads_the_clock() {
        let source = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
        let now_call = ["::", "now", "("].concat();
        for path in files_under(&[&source]) {
            let text = fs::read_to_string(&path).unwrap();
            assert!(
                !text.contains(&now_call),
                "{} reads the clock; take `now` as a parameter",
                path.display()
            );
        }
    }
}
