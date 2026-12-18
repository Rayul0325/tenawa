//! The value that names the pipe of the service on Windows (decision 0102), kept in the data
//! folder as the file `service-pipe`.
//!
//! The name of a pipe is public to every account of the computer, so a name built from public
//! facts (the account number, the folder) could be taken first by another account, and the
//! service would then not start. A random value that only this account can read cannot be guessed
//! and so cannot be taken first. That is the only thing it buys: another account that learns the
//! value still cannot open the pipe (its access list and the client's check keep that), and a
//! name that is taken anyway is recovered by deleting the file while no service runs (the next
//! service makes a new value).
//!
//! Two ways in, and they differ on purpose:
//!
//! - [`Store::service_pipe`] is for the service: it makes the value when there is none, exactly
//!   the way [`Store::screen_key`] is made (read, lock, read again, random bytes, atomic write).
//! - [`read_service_pipe`] is for a client: it reads the value and **makes and repairs nothing**.
//!   No folder is made, no owner is taken back, no list is narrowed. Folder and file are judged
//!   first and the value is read only from what is this account's alone; it says apart "no
//!   folder", "no value file" and "not this account's alone".
//!
//! The value is treated like a secret (rule 3): it is in no error text, no `Debug` output and no
//! log line; its type prints that a value is there and nothing else. It is made on every
//! operating system; a Unix service does not use it.

use crate::Store;
use crate::error::{Result, StoreError};
use crate::fsio::{self, io_error};
use crate::secret::{hex, random_bytes};
use std::fmt;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

/// The file in the data folder that holds the value ([`Store::service_pipe`]).
pub const SERVICE_PIPE_FILE: &str = "service-pipe";
/// What every value starts with.
const PREFIX: &str = "tnw_pipe_";
/// How many hex digits follow the prefix (128 random bits).
const DIGITS: usize = 32;

/// The random value that names the service's pipe.
///
/// `Debug` says that a value is there and nothing else, there is no `Display` and no `Serialize`;
/// [`ServicePipe::expose`] is for the one place that builds the pipe's name.
#[derive(Clone, PartialEq, Eq)]
pub struct ServicePipe(String);

impl ServicePipe {
    /// The value itself. Never log, store or return what this gives you.
    pub fn expose(&self) -> &str {
        &self.0
    }

    fn made() -> Result<ServicePipe> {
        Ok(ServicePipe(format!("{PREFIX}{}", hex(&random_bytes::<16>()?))))
    }
}

impl fmt::Debug for ServicePipe {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("ServicePipe([present])")
    }
}

/// Whether `text` is a value as [`ServicePipe::made`] makes one: the prefix and 128 random bits
/// in hex, nothing else.
fn is_value(text: &str) -> bool {
    text.strip_prefix(PREFIX)
        .is_some_and(|random| random.len() == DIGITS && random.bytes().all(|byte| byte.is_ascii_hexdigit()))
}

/// The value the file at `path` holds; `None` when there is no such file. A file that does not
/// hold a value is reported (it says where, never what it holds) and its content is never used.
fn kept_value(path: &Path) -> Result<Option<ServicePipe>> {
    let not_a_value = || StoreError::Damaged {
        path: path.to_path_buf(),
        problem: "it does not hold the name value of the service's pipe".to_string(),
    };
    match fs::read(path) {
        Ok(bytes) => match String::from_utf8(bytes) {
            Ok(text) if is_value(&text) => Ok(Some(ServicePipe(text))),
            _ => Err(not_a_value()),
        },
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(io_error(path, error)),
    }
}

impl Store {
    /// The value that names the service's pipe: the one in the data folder, made now when there is
    /// none yet. For the service only; a client uses [`read_service_pipe`]. A file that does not
    /// hold a value is reported and left as it is.
    pub fn service_pipe(&self) -> Result<ServicePipe> {
        let path = self.data_file(SERVICE_PIPE_FILE);
        if let Some(value) = kept_value(&path)? {
            return Ok(value);
        }
        let _lock = self.lock()?;
        // Another process may have made it while this one waited.
        if let Some(value) = kept_value(&path)? {
            return Ok(value);
        }
        let value = ServicePipe::made()?;
        fsio::write_atomic(&path, value.expose().as_bytes())?;
        Ok(value)
    }
}

/// Why a client could not read the value.
#[derive(Debug, thiserror::Error)]
pub enum ServicePipeError {
    /// The data folder is not there: nothing of tenawa has been kept here by this account yet (or
    /// the folders are somewhere else than where this was looked).
    #[error("the data folder {} is not there", .0.display())]
    NoFolder(PathBuf),
    /// The data folder is there and the file is not: no service has made its value yet, or it was
    /// deleted.
    #[error("there is no `{SERVICE_PIPE_FILE}` file in {}", .0.display())]
    NoValueFile(PathBuf),
    /// The folder or the file is not this account's alone, so nothing is read from it. Nothing was
    /// changed.
    #[error("{} is not this account's alone, so it was not read and nothing was changed", .0.display())]
    NotTheAccountsAlone(PathBuf),
    /// The file is there, is this account's alone, and does not hold a value, or it could not be
    /// read.
    #[error(transparent)]
    Unreadable(#[from] StoreError),
}

/// What a client does to read the value: look at the folder, look at the file, read the file, in
/// this order, and stop at the first thing that is not right.
///
/// Nothing is made and nothing is repaired: that is the service's work ([`Store::service_pipe`],
/// [`Store::open`]). The judging is the store's own (the ownership verdict on Windows; on Unix
/// that the user `unix_uid` owns it and nobody else has a permission bit on it; a link reads as
/// wide). `unix_uid` is the user id of the caller, which the caller gives (the store reads no
/// process fact itself; `tenawa` has it in `Process`); Windows ignores it. The folder and the file
/// are looked at, then the file is read: a file swapped in between is read as what it is then, and
/// is still checked to hold a value.
pub fn read_service_pipe(
    data_dir: &Path,
    unix_uid: u32,
) -> std::result::Result<ServicePipe, ServicePipeError> {
    match fsio::is_the_accounts_alone(data_dir, unix_uid) {
        Ok(true) => {}
        Ok(false) => return Err(ServicePipeError::NotTheAccountsAlone(data_dir.to_path_buf())),
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            return Err(ServicePipeError::NoFolder(data_dir.to_path_buf()));
        }
        Err(error) => return Err(io_error(data_dir, error).into()),
    }
    let file = data_dir.join(SERVICE_PIPE_FILE);
    match fsio::is_the_accounts_alone(&file, unix_uid) {
        Ok(true) => {}
        Ok(false) => return Err(ServicePipeError::NotTheAccountsAlone(file)),
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            return Err(ServicePipeError::NoValueFile(file));
        }
        Err(error) => return Err(io_error(&file, error).into()),
    }
    match kept_value(&file)? {
        Some(value) => Ok(value),
        None => Err(ServicePipeError::NoValueFile(file)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::Scratch;

    /// The user id that owns `path` on Unix, which is the caller's for a folder the test made;
    /// Windows ignores the number.
    fn uid_of(path: &Path) -> u32 {
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            fs::metadata(path).unwrap().uid()
        }
        #[cfg(windows)]
        {
            let _ = path;
            u32::MAX
        }
    }

    #[test]
    fn the_value_has_the_shape_of_a_prefix_and_32_hex_digits_and_is_new_each_time() {
        let (a, b) = (ServicePipe::made().unwrap(), ServicePipe::made().unwrap());
        assert_ne!(a, b);
        assert!(is_value(a.expose()));
        assert!(a.expose().starts_with("tnw_pipe_"));
        assert_eq!(a.expose().len(), "tnw_pipe_".len() + 32);
        assert!(a.expose()["tnw_pipe_".len()..].bytes().all(|byte| byte.is_ascii_hexdigit()));
    }

    #[test]
    fn only_what_is_a_value_is_one() {
        let good = format!("tnw_pipe_{}", "a".repeat(32));
        assert!(is_value(&good));
        for bad in [
            String::new(),
            "tnw_pipe_".to_string(),
            format!("tnw_pipe_{}", "a".repeat(31)),
            format!("tnw_pipe_{}", "a".repeat(33)),
            format!("tnw_pipe_{}", "g".repeat(32)),
            format!("tnw_key_{}", "a".repeat(32)),
            format!("{good}\n"),
            format!(" {good}"),
        ] {
            assert!(!is_value(&bad), "{bad:?}");
        }
    }

    #[test]
    fn the_value_is_made_once_and_is_the_same_from_then_on() {
        let scratch = Scratch::new();
        let store = scratch.store();
        let file = store.data_dir().join(SERVICE_PIPE_FILE);
        assert!(!file.exists(), "nothing is made before somebody asks");
        let value = store.service_pipe().unwrap();
        assert_eq!(fs::read_to_string(&file).unwrap(), value.expose(), "kept as given");
        assert_eq!(store.service_pipe().unwrap(), value);
        assert_eq!(scratch.store().service_pipe().unwrap(), value, "also after a reopen");
        assert_ne!(Scratch::new().store().service_pipe().unwrap(), value, "another computer has another");
    }

    #[test]
    fn two_stores_that_ask_at_once_get_one_value() {
        let scratch = Scratch::new();
        let stores: Vec<Store> = (0..8).map(|_| scratch.store()).collect();
        let together = std::sync::Barrier::new(stores.len());
        let values: Vec<ServicePipe> = std::thread::scope(|scope| {
            let asking: Vec<_> = stores
                .iter()
                .map(|store| {
                    scope.spawn(|| {
                        together.wait();
                        store.service_pipe().unwrap()
                    })
                })
                .collect();
            asking.into_iter().map(|thread| thread.join().unwrap()).collect()
        });
        assert!(values.iter().all(|value| *value == values[0]), "every asker got the same value");
    }

    #[test]
    fn a_file_that_holds_no_value_is_reported_and_never_used() {
        let scratch = Scratch::new();
        let store = scratch.store();
        let file = store.data_dir().join(SERVICE_PIPE_FILE);
        let with_a_line_break = format!("tnw_pipe_{}\n", "a".repeat(32));
        for content in [&b""[..], b"tnw_pipe_", b"\xff\xfe", with_a_line_break.as_bytes()] {
            fs::write(&file, content).unwrap();
            let refused = store.service_pipe().unwrap_err();
            assert!(matches!(&refused, StoreError::Damaged { path, .. } if *path == file), "{refused}");
            assert_eq!(fs::read(&file).unwrap(), content, "the file is left as it is");
        }
    }

    #[test]
    fn the_value_is_in_no_debug_output_and_no_error_text() {
        let scratch = Scratch::new();
        let store = scratch.store();
        let value = store.service_pipe().unwrap();
        let text = value.expose().to_string();
        let digits = &text["tnw_pipe_".len()..];
        let shown = format!("{value:?} {:?} {:#?}", Some(&value), value);
        assert!(!shown.contains(digits) && !shown.contains("tnw_pipe_"), "{shown}");
        assert!(shown.contains("present"), "it says that a value is there: {shown}");
        // A file that holds the value plus something else is reported without quoting either.
        let file = store.data_dir().join(SERVICE_PIPE_FILE);
        fs::write(&file, format!("{text}-and-more")).unwrap();
        let damaged = store.service_pipe().unwrap_err();
        let client = read_service_pipe(store.data_dir(), uid_of(store.data_dir())).unwrap_err();
        for shown in [damaged.to_string(), format!("{damaged:?}"), client.to_string(), format!("{client:?}")]
        {
            assert!(!shown.contains(digits) && !shown.contains("tnw_pipe_"), "{shown}");
        }
        // Every refusal of the client, and the value it hands over.
        fs::write(&file, &text).unwrap();
        let read = read_service_pipe(store.data_dir(), uid_of(store.data_dir())).unwrap();
        assert_eq!(read, value);
        assert!(!format!("{read:?}").contains(digits));
    }
}
