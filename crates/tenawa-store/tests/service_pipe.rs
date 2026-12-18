#![cfg(unix)]
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
//! The value that names the service's pipe, from outside the crate and on Unix (the Windows
//! versions of the two main tests, `the_service_pipe_value_is_made_once_and_is_the_accounts_alone`
//! and `a_client_reads_the_value_and_makes_nothing`, are in `windows_store.rs`; a test name is
//! defined in one file only, so these two say `on_unix_`): made once, in
//! a file only the account can reach, and read by a client without making or repairing anything.

use std::fs;
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};
use tenawa_core::names::Dirs;
use tenawa_store::{SERVICE_PIPE_FILE, ServicePipeError, Store, read_service_pipe};

struct Place {
    root: PathBuf,
    dirs: Dirs,
}

impl Place {
    fn new(what: &str) -> Place {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |elapsed| elapsed.as_nanos());
        let root = std::env::temp_dir().join(format!("tnw-pipe-{what}-{}-{nanos}", std::process::id()));
        fs::create_dir_all(&root).unwrap();
        let dirs = Dirs { config: root.join("config"), data: root.join("data") };
        Place { root, dirs }
    }

    fn open(&self) -> Store {
        Store::open(&self.dirs).unwrap()
    }

    fn file(&self) -> PathBuf {
        self.dirs.data.join(SERVICE_PIPE_FILE)
    }
}

impl Drop for Place {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
    }
}

/// The user id of the caller: whoever owns the folder that the test just made.
fn my_uid(place: &Place) -> u32 {
    fs::metadata(&place.root).unwrap().uid()
}

fn mode_of(path: &Path) -> u32 {
    fs::metadata(path).unwrap().permissions().mode() & 0o777
}

#[test]
fn on_unix_the_service_pipe_value_is_made_once_and_is_owner_only() {
    let place = Place::new("once");
    let store = place.open();
    assert!(!place.file().exists(), "opening the store makes no value");
    let value = store.service_pipe().unwrap();
    assert_eq!(mode_of(&place.file()), 0o600, "the file is the account's alone");
    assert_eq!(mode_of(&place.dirs.data), 0o700, "so is the folder");
    let first = fs::read(place.file()).unwrap();
    assert_eq!(first, value.expose().as_bytes());
    // Asked again, by the same store and by one opened anew: the same value, the file untouched.
    assert_eq!(store.service_pipe().unwrap(), value);
    assert_eq!(place.open().service_pipe().unwrap(), value);
    assert_eq!(fs::read(place.file()).unwrap(), first);
    // The client reads the very same value.
    assert_eq!(read_service_pipe(&place.dirs.data, my_uid(&place)).unwrap(), value);
}

#[test]
fn on_unix_a_client_reads_the_value_and_makes_nothing() {
    let place = Place::new("client");
    // No folder: stays missing, and says so.
    let missing = place.dirs.data.clone();
    assert!(matches!(read_service_pipe(&missing, my_uid(&place)), Err(ServicePipeError::NoFolder(_))));
    assert!(!missing.exists(), "the reading made no folder");
    assert!(!place.dirs.config.exists());
    // A folder with no value file: says so, and makes no file.
    let store = place.open();
    assert!(matches!(
        read_service_pipe(&place.dirs.data, my_uid(&place)),
        Err(ServicePipeError::NoValueFile(_))
    ));
    assert!(!place.file().exists(), "the reading made no file");
    // A file wider than the account's alone is refused and NOT repaired.
    let value = store.service_pipe().unwrap();
    fs::set_permissions(place.file(), fs::Permissions::from_mode(0o644)).unwrap();
    assert!(matches!(
        read_service_pipe(&place.dirs.data, my_uid(&place)),
        Err(ServicePipeError::NotTheAccountsAlone(_))
    ));
    assert_eq!(mode_of(&place.file()), 0o644, "the file was not narrowed by the reading");
    // The same for the folder.
    fs::set_permissions(place.file(), fs::Permissions::from_mode(0o600)).unwrap();
    fs::set_permissions(&place.dirs.data, fs::Permissions::from_mode(0o755)).unwrap();
    assert!(matches!(
        read_service_pipe(&place.dirs.data, my_uid(&place)),
        Err(ServicePipeError::NotTheAccountsAlone(_))
    ));
    assert_eq!(mode_of(&place.dirs.data), 0o755, "the folder was not narrowed by the reading");
    // A link in the place of the file is refused, never followed.
    fs::set_permissions(&place.dirs.data, fs::Permissions::from_mode(0o700)).unwrap();
    let elsewhere = place.root.join("elsewhere");
    fs::write(&elsewhere, value.expose()).unwrap();
    fs::set_permissions(&elsewhere, fs::Permissions::from_mode(0o600)).unwrap();
    fs::remove_file(place.file()).unwrap();
    std::os::unix::fs::symlink(&elsewhere, place.file()).unwrap();
    assert!(matches!(
        read_service_pipe(&place.dirs.data, my_uid(&place)),
        Err(ServicePipeError::NotTheAccountsAlone(_))
    ));
    // When all is right the value comes back, and nothing changed.
    fs::remove_file(place.file()).unwrap();
    fs::write(place.file(), value.expose()).unwrap();
    fs::set_permissions(place.file(), fs::Permissions::from_mode(0o600)).unwrap();
    assert_eq!(read_service_pipe(&place.dirs.data, my_uid(&place)).unwrap(), value);
    assert_eq!(mode_of(&place.file()), 0o600);
}

#[test]
fn a_file_of_another_user_is_not_answered_as_the_accounts_own_and_nothing_is_changed() {
    let place = Place::new("otheruser");
    let value = place.open().service_pipe().unwrap();
    let me = my_uid(&place);
    // The mode bits are right (0600, 0700) and the reader is told another user id: the folder and
    // the file are not the caller's, and the answer says so before anything is read.
    assert_eq!(read_service_pipe(&place.dirs.data, me).unwrap(), value);
    let other = me.wrapping_add(1);
    assert!(matches!(
        read_service_pipe(&place.dirs.data, other),
        Err(ServicePipeError::NotTheAccountsAlone(_))
    ));
    // Nothing was changed by the refusal, and the right user still reads the value.
    assert_eq!(mode_of(&place.file()), 0o600);
    assert_eq!(mode_of(&place.dirs.data), 0o700);
    assert_eq!(read_service_pipe(&place.dirs.data, me).unwrap(), value);
}

#[test]
fn a_purge_deletes_the_value_file_with_the_store_s_other_files() {
    let place = Place::new("purge");
    place.open().service_pipe().unwrap();
    assert!(place.file().exists());
    let others = tenawa_store::Others {
        data_files: &[],
        data_folders: &[],
        config_files: &[],
        agents: "agents",
        last: None,
    };
    let purged = Store::purge(&place.dirs, &others).unwrap();
    assert!(purged.kept.is_empty(), "{purged:?}");
    assert!(!place.file().exists() && !place.dirs.data.exists());
}
