//! Deleting tenawa's own files (`tenawa uninstall --purge`), and never
//! anything else: not the engine, not the person's files.
//!
//! What is deleted inside tenawa's two folders is decided by the store
//! ([`Store::purge`]): only the entries tenawa knows, and nothing at all in
//! a folder that holds anything else, or whose settings file is not
//! tenawa's. This module adds what the store cannot know:
//!
//! - **Nothing at all is deleted** when one of the folders is `/`, is the
//!   home folder or holds it, is a symbolic link, is named with `..`, or
//!   holds anything of the engine (its program, its socket, its own
//!   folders). A folder is looked at by its plain path: `link/`, `link//`
//!   and `link/.` are the link `link`, and are refused as that. (Only the
//!   last part counts: a folder below a linked folder is a folder.) A
//!   junction of Windows is a link here.
//! - On Windows nothing is deleted either when one of the folders lies, by
//!   the way it really takes, inside a folder of the engine: a junction
//!   above it could lead there.
//! - **Nothing at all is deleted** either when the setup record cannot be
//!   read ([`PurgeError::RecordUnreadable`]): it says which folders above
//!   tenawa's setup created, and it is what a later run needs to finish.
//! - setup's own files in the data folder are tenawa's too, and its own
//!   folders there when they hold only what setup puts into them.
//! - The setup record is deleted after everything else in both folders:
//!   when deleting stops midway ([`PurgeError::Stopped`]), purging again
//!   finishes, and still knows what setup created.
//! - A folder above them that is empty afterwards is removed only when
//!   setup created it (see [`crate::made`]): a `~/.config` or a
//!   `~/.local/share` that was there before stays. Neither does one that is
//!   a link by now: Windows would remove a junction with something behind it.

use crate::address::{TUNNEL_DIR, TUNNEL_FILES};
use crate::autostart::SERVICE_LOG;
use crate::engine::{STAGE_DIR, STAGE_FILES, STAGE_FOLDERS, engine_there, install_dir};
use crate::made::{self, RECORD_FILE, RECORD_LOCK, Unreadable};
use crate::place::{Os, Place};
use std::fs;
use std::io;
use std::path::{Component, Path, PathBuf};
use tenawa_core::engine::{PROGRAM as ENGINE_PROGRAM, windows_install_dir};
use tenawa_core::names::Dirs;
use tenawa_store::{Others, OwnFolder, Purged, Store, StoreError};

/// What a link is called: on Windows it may be a junction, which is not told apart from a symbolic link.
const LINK: &str = if cfg!(windows) { "a link to another folder" } else { "a symbolic link" };

/// The engine's folder name under the config, state, data and cache roots.
const ENGINE_DIR: &str = "herdr-core";

/// Why nothing was deleted, or what stopped the deleting.
#[derive(Debug, thiserror::Error)]
pub enum PurgeError {
    #[error(
        "{} holds the engine ({}), so it is not deleted. Nothing was deleted.",
        .folder.display(), .engine.display()
    )]
    HoldsEngine { folder: PathBuf, engine: PathBuf },
    #[error("{} is the home folder or holds it, so it is not deleted. Nothing was deleted.", .0.display())]
    HoldsHome(PathBuf),
    #[error("{} is `/`, so it is not deleted. Nothing was deleted.", .0.display())]
    IsRoot(PathBuf),
    #[error(
        "{} is {LINK}: what it leads to is not tenawa's to delete. Nothing was deleted.",
        .0.display()
    )]
    IsLink(PathBuf),
    /// Windows: the folder lies, by the way it really takes, inside a folder of the engine.
    #[error(
        "{} lies inside the engine's folder ({}), where tenawa deletes nothing. Nothing was deleted.",
        .folder.display(), .engines.display()
    )]
    InsideEngine { folder: PathBuf, engines: PathBuf },
    #[error(
        "{} is named with `..`: tenawa does not delete a folder named that way. Nothing was deleted.",
        .0.display()
    )]
    HasParentParts(PathBuf),
    #[error("{} is not a folder. Nothing was deleted.", .0.display())]
    NotAFolder(PathBuf),
    /// The setup record cannot be read: which folders above tenawa's setup
    /// created is not known, and the record is what a later run needs to
    /// finish. Nothing was deleted.
    #[error("{0}. Nothing was deleted.")]
    RecordUnreadable(Unreadable),
    #[error("{}: {source}", .path.display())]
    Io { path: PathBuf, source: io::Error },
    /// Deleting stopped midway. `done` is what was deleted until then (the
    /// folders above tenawa's that went are in `done.removed` too); the
    /// setup record is still there, and purging again deletes the rest.
    #[error("{source}")]
    Stopped { done: Box<Purged>, source: StoreError },
}

/// `folder` by its plain path: without `.` parts and without a `/` at its
/// end, so that its last part is the folder itself and not a way through
/// it (`link/` and `link/.` name what the link `link` leads to). A path
/// with a `..` part is refused: where it ends depends on what the parts
/// before it lead to.
fn plain(folder: &Path) -> Result<PathBuf, PurgeError> {
    let mut plain = PathBuf::new();
    for part in folder.components() {
        match part {
            Component::CurDir => {}
            Component::ParentDir => return Err(PurgeError::HasParentParts(folder.to_path_buf())),
            part => plain.push(part),
        }
    }
    Ok(if plain.as_os_str().is_empty() { PathBuf::from(".") } else { plain })
}

/// The folders of the engine of a computer of Windows: the one its installer
/// puts the program into, and the ones it keeps its files in. tenawa deletes
/// neither a folder that holds one of them nor a folder that lies in one.
/// None on the other systems, where the engine's folders are among
/// [`engine_paths`].
fn windows_engine_folders(place: &Place<'_>) -> Vec<PathBuf> {
    if place.platform.os != Os::Windows {
        return Vec::new();
    }
    let mut folders = Vec::new();
    if let Some(local) = place.var("LOCALAPPDATA") {
        let local = PathBuf::from(local);
        folders.push(windows_install_dir(&local));
        folders.push(local.join(ENGINE_DIR));
    }
    if let Some(roaming) = place.var("APPDATA") {
        folders.push(PathBuf::from(roaming).join(ENGINE_DIR));
    }
    folders
}

/// Where the engine has its program and keeps its files, as far as the
/// environment tells: nothing here is ever deleted.
pub fn engine_paths(place: &Place<'_>) -> Vec<PathBuf> {
    let root = |key: &str, default: &[&str]| {
        place.var(key).map_or_else(
            || default.iter().fold(place.home.clone(), |path, part| path.join(part)),
            PathBuf::from,
        )
    };
    let mut paths = vec![
        install_dir(place).join(ENGINE_PROGRAM),
        install_dir(place).join(ENGINE_DIR),
        root("XDG_CONFIG_HOME", &[".config"]).join(ENGINE_DIR),
        root("XDG_STATE_HOME", &[".local", "state"]).join(ENGINE_DIR),
        root("XDG_DATA_HOME", &[".local", "share"]).join(ENGINE_DIR),
        root("XDG_CACHE_HOME", &[".cache"]).join(ENGINE_DIR),
    ];
    paths.extend(place.find(ENGINE_PROGRAM));
    if place.platform.os == Os::Windows {
        // (The program of `PATH` or of the installer's folder: the search of the service.)
        paths.extend(engine_there(place));
        paths.extend(windows_engine_folders(place));
    }
    paths.extend(tenawa_engine::socket_path_from(|key| place.var(key)));
    // Also where a link really leads.
    let real: Vec<PathBuf> = paths.iter().filter_map(|path| fs::canonicalize(path).ok()).collect();
    paths.extend(real);
    paths
}

/// Delete what tenawa keeps in its data folder and config folder; `others`
/// names what the service keeps there and the folder of agent definitions
/// (setup's own files are added here). See the module documentation.
pub fn purge(place: &Place<'_>, others: &Others<'_>) -> Result<Purged, PurgeError> {
    let home = fs::canonicalize(&place.home).unwrap_or_else(|_| place.home.clone());
    let engine = engine_paths(place);
    let engine_folders = windows_engine_folders(place);
    // Everything is checked before anything is deleted, each folder by its
    // plain path. (A folder that is not there has nothing to delete.)
    let dirs = Dirs { data: plain(&place.dirs.data)?, config: plain(&place.dirs.config)? };
    for (folder, named) in [(&dirs.data, &place.dirs.data), (&dirs.config, &place.dirs.config)] {
        let meta = match fs::symlink_metadata(folder) {
            Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
            meta => meta.map_err(|source| PurgeError::Io { path: named.clone(), source })?,
        };
        if meta.file_type().is_symlink() {
            return Err(PurgeError::IsLink(named.clone()));
        }
        if !meta.is_dir() {
            return Err(PurgeError::NotAFolder(named.clone()));
        }
        let real =
            fs::canonicalize(folder).map_err(|source| PurgeError::Io { path: named.clone(), source })?;
        if real.parent().is_none() {
            return Err(PurgeError::IsRoot(named.clone()));
        }
        if home.starts_with(&real) {
            return Err(PurgeError::HoldsHome(named.clone()));
        }
        if let Some(held) = engine.iter().find(|path| path.starts_with(&real) || path.starts_with(folder)) {
            return Err(PurgeError::HoldsEngine { folder: named.clone(), engine: held.clone() });
        }
        // (Compared by where each really is; the engine's folder is told as the variables name it.)
        let holds_it =
            |engines: &&PathBuf| fs::canonicalize(engines).is_ok_and(|engines| real.starts_with(engines));
        if let Some(engines) = engine_folders.iter().find(holds_it) {
            return Err(PurgeError::InsideEngine { folder: named.clone(), engines: engines.clone() });
        }
    }

    // What setup created, read before its record goes with the data folder.
    // (A record that cannot be read is not an empty one: nothing is deleted.)
    let made_by_setup = made::try_made_paths(place).map_err(PurgeError::RecordUnreadable)?;
    let data_files: Vec<&str> = others.data_files.iter().copied().chain([SERVICE_LOG, RECORD_LOCK]).collect();
    // setup's own folders, and what setup puts into them.
    let setups_folders = [
        OwnFolder { name: TUNNEL_DIR, files: &TUNNEL_FILES, folders: &[] },
        OwnFolder { name: STAGE_DIR, files: &STAGE_FILES, folders: &STAGE_FOLDERS },
    ];
    let data_folders: Vec<OwnFolder<'_>> =
        others.data_folders.iter().copied().chain(setups_folders).collect();
    // The record goes last: until then a later run can finish this one.
    let all =
        Others { data_files: &data_files, data_folders: &data_folders, last: Some(RECORD_FILE), ..*others };
    let (mut purged, stopped) = match Store::purge(&dirs, &all) {
        Ok(purged) => (purged, None),
        Err(stopped) => (*stopped.done, Some(stopped.source)),
    };

    // Above the folders that are gone (now, or since an earlier run that
    // stopped midway): what setup created and is empty now, never the home
    // folder.
    for folder in [&dirs.config, &dirs.data] {
        if fs::symlink_metadata(folder).is_ok() {
            continue;
        }
        let mut above = folder.parent();
        while let Some(parent) =
            above.filter(|parent| *parent != place.home && made_by_setup.iter().any(|made| made == parent))
        {
            let is_link = fs::symlink_metadata(parent).is_ok_and(|meta| meta.file_type().is_symlink());
            if is_link || fs::remove_dir(parent).is_err() {
                break;
            }
            purged.removed.push(parent.to_path_buf());
            above = parent.parent();
        }
    }
    match stopped {
        None => Ok(purged),
        Some(source) => Err(PurgeError::Stopped { done: Box::new(purged), source }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_folder_is_looked_at_by_its_plain_path() {
        let plain_of = |text: &str| plain(Path::new(text)).ok();
        // A `/` at the end and `.` parts are no parts of the name, wherever they stand.
        for (written, expected) in [
            ("/h/data", "/h/data"),
            ("/h/data/", "/h/data"),
            ("/h/data//", "/h/data"),
            ("/h/./data/.", "/h/data"),
            ("./data/tenawa", "data/tenawa"),
            ("./data/./tenawa/", "data/tenawa"),
            ("data", "data"),
            ("/", "/"),
            // Nothing but `.`: the folder a command is started in.
            (".", "."),
            ("./", "."),
        ] {
            assert_eq!(plain_of(written), Some(PathBuf::from(expected)), "{written}");
        }
        for written in ["..", "/h/../data", "data/..", "./../data"] {
            assert!(matches!(plain(Path::new(written)), Err(PurgeError::HasParentParts(_))), "{written}");
        }
    }
}
