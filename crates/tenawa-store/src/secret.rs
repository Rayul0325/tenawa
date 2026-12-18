//! Secrets: the value type that never prints itself, key generation from the
//! operating system's random source, the non-reversible form of a connection
//! key, the join key file of a joined computer, and the secret this
//! computer keys its screen tokens with.

use crate::Store;
use crate::error::{Result, StoreError};
use crate::fsio::{self, io_error};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::fmt;
use std::fs;
#[cfg(unix)]
use std::fs::File;
use std::io;
#[cfg(unix)]
use std::io::Read;
use std::path::Path;
#[cfg(windows)]
use windows_sys::Win32::Security::Cryptography::{BCRYPT_USE_SYSTEM_PREFERRED_RNG, BCryptGenRandom};

/// Every key tenawa hands out starts with this, so it is recognizable.
pub const KEY_PREFIX: &str = "tnw_";

#[cfg(unix)]
const RANDOM_SOURCE: &str = "/dev/urandom";
pub(crate) const JOIN_KEY_FILE: &str = "join-key";
/// The file in the data folder that holds the secret this computer's
/// screen tokens are keyed with ([`Store::screen_key`]).
pub const SCREEN_KEY_FILE: &str = "screen-key";
/// How many hex digits follow [`KEY_PREFIX`] in a key (256 random bits).
const KEY_DIGITS: usize = 64;

/// A secret value (a connection key, a webhook key, a join key).
///
/// It cannot be printed by accident: `Debug` shows a placeholder, and there is
/// no `Display` and no `Serialize`. Call [`Secret::expose`] at the one place
/// that really needs the value.
#[derive(Clone, PartialEq, Eq)]
pub struct Secret(String);

impl Secret {
    pub fn new(value: impl Into<String>) -> Secret {
        Secret(value.into())
    }

    /// The secret itself. Never log, store or return what this gives you.
    pub fn expose(&self) -> &str {
        &self.0
    }
}

impl fmt::Debug for Secret {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Secret([redacted])")
    }
}

/// Bytes from the operating system's random source.
#[cfg(unix)]
pub(crate) fn random_bytes<const N: usize>() -> Result<[u8; N]> {
    let source = Path::new(RANDOM_SOURCE);
    let mut bytes = [0u8; N];
    File::open(source)
        .and_then(|mut file| file.read_exact(&mut bytes))
        .map_err(|error| io_error(source, error))?;
    Ok(bytes)
}

/// Bytes from the operating system's random source: on Windows the system's preferred generator
/// (`BCryptGenRandom` with no algorithm handle), which is what Microsoft names for keys.
#[cfg(windows)]
pub(crate) fn random_bytes<const N: usize>() -> Result<[u8; N]> {
    let mut bytes = [0u8; N];
    let wanted = u32::try_from(N).map_err(|_| {
        io_error(Path::new("BCryptGenRandom"), io::Error::other("more random bytes than one call gives"))
    })?;
    // SAFETY: `bytes` has `wanted` writable bytes, which is the length that is given; no algorithm
    // handle (null) and the flag that says to use the system's preferred generator go together.
    #[allow(unsafe_code)]
    let status = unsafe {
        BCryptGenRandom(std::ptr::null_mut(), bytes.as_mut_ptr(), wanted, BCRYPT_USE_SYSTEM_PREFERRED_RNG)
    };
    if status < 0 {
        return Err(io_error(
            Path::new("BCryptGenRandom"),
            io::Error::other(format!("the system's random generator answered {status:#010x}")),
        ));
    }
    Ok(bytes)
}

pub(crate) fn hex(bytes: &[u8]) -> String {
    const DIGITS: &[u8; 16] = b"0123456789abcdef";
    let mut text = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        text.push(char::from(DIGITS[usize::from(byte >> 4)]));
        text.push(char::from(DIGITS[usize::from(byte & 0x0f)]));
    }
    text
}

/// A new key: 256 random bits, long enough that it cannot be guessed.
pub(crate) fn new_key() -> Result<Secret> {
    Ok(Secret(format!("{KEY_PREFIX}{}", hex(&random_bytes::<32>()?))))
}

/// A new token of a login: 256 random bits behind a prefix that says what
/// it is (`tnw_at_` an access token, `tnw_rt_` a refresh token).
pub(crate) fn new_token(kind: &str) -> Result<Secret> {
    Ok(Secret(format!("{KEY_PREFIX}{kind}_{}", hex(&random_bytes::<32>()?))))
}

/// A new long id (`<prefix><32 hex digits>`): too long to be guessed.
pub(crate) fn new_long_id(prefix: &str) -> Result<String> {
    Ok(format!("{prefix}{}", hex(&random_bytes::<16>()?)))
}

/// A new short id (`<prefix><8 hex digits>`) that `taken` does not hold yet.
pub(crate) fn new_id(prefix: &str, taken: impl Fn(&str) -> bool) -> Result<String> {
    loop {
        let id = format!("{prefix}{}", hex(&random_bytes::<4>()?));
        if !taken(&id) {
            return Ok(id);
        }
    }
}

/// The non-reversible form of a key: a random salt and the SHA-256 of salt
/// and key. The key cannot be computed back from it; a presented key is
/// checked by recomputing.
#[derive(Clone, Serialize, Deserialize)]
pub(crate) struct KeyHash {
    salt: String,
    sha256: String,
}

impl KeyHash {
    pub(crate) fn of(secret: &Secret) -> Result<KeyHash> {
        let salt = hex(&random_bytes::<16>()?);
        let sha256 = digest(&salt, secret.expose());
        Ok(KeyHash { salt, sha256 })
    }

    pub(crate) fn matches(&self, presented: &str) -> bool {
        let computed = digest(&self.salt, presented);
        // Compare without stopping at the first difference.
        computed.len() == self.sha256.len()
            && computed.bytes().zip(self.sha256.bytes()).fold(0u8, |acc, (a, b)| acc | (a ^ b)) == 0
    }
}

fn digest(salt: &str, secret: &str) -> String {
    let mut hasher = Sha256::new();
    hasher.update(salt.as_bytes());
    hasher.update(b":");
    hasher.update(secret.as_bytes());
    hex(hasher.finalize().as_slice())
}

/// The join key of a joined computer: the key this computer presents to the
/// main computer. It must be sent later, so this computer keeps it as given,
/// in an owner-only file. (The main computer keeps only the non-reversible
/// form, as a `member` connection.)
impl Store {
    /// Keep the join key this computer received when it was approved.
    pub fn save_join_key(&self, key: &Secret) -> Result<()> {
        let _lock = self.lock()?;
        fsio::write_atomic(&self.data_file(JOIN_KEY_FILE), key.expose().as_bytes())
    }

    /// The join key of this computer, if it has joined a main computer.
    pub fn join_key(&self) -> Result<Option<Secret>> {
        let path = self.data_file(JOIN_KEY_FILE);
        match fs::read_to_string(&path) {
            Ok(key) => Ok(Some(Secret(key))),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(error) => Err(io_error(&path, error)),
        }
    }

    /// Forget the join key (leaving the main computer). Returns whether there was one.
    pub fn delete_join_key(&self) -> Result<bool> {
        let _lock = self.lock()?;
        fsio::remove_file_if_present(&self.data_file(JOIN_KEY_FILE))
    }
}

/// The secret this computer keys its screen tokens with.
///
/// A screen token names a screen as it is, also the parts an outside caller
/// gets redacted. Keyed with a secret no caller is given, it cannot be
/// computed from a guess at those parts. The secret is made the first time
/// it is asked for and kept as given in an owner-only file, so that the
/// same screen has the same token across calls, entries and restarts of the
/// service on this computer. It never leaves this computer and is nobody's
/// to present: deleting the file only makes the tokens handed out before
/// stale.
impl Store {
    /// This computer's screen key: the one in the data folder, made now
    /// when there is none yet. A file that does not hold a key is reported
    /// and left as it is: its content is never used as a key.
    pub fn screen_key(&self) -> Result<Secret> {
        let path = self.data_file(SCREEN_KEY_FILE);
        if let Some(key) = kept_key(&path)? {
            return Ok(key);
        }
        let _lock = self.lock()?;
        // Another process may have made it while this one waited.
        if let Some(key) = kept_key(&path)? {
            return Ok(key);
        }
        let key = new_key()?;
        fsio::write_atomic(&path, key.expose().as_bytes())?;
        Ok(key)
    }
}

/// The key the file at `path` holds; `None` when there is no such file.
fn kept_key(path: &Path) -> Result<Option<Secret>> {
    let not_a_key =
        || StoreError::Damaged { path: path.to_path_buf(), problem: "it does not hold a key".to_string() };
    match fs::read(path) {
        Ok(bytes) => match String::from_utf8(bytes) {
            Ok(text) if is_key(&text) => Ok(Some(Secret(text))),
            _ => Err(not_a_key()),
        },
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(io_error(path, error)),
    }
}

/// Whether `text` is a key as [`new_key`] makes one: the prefix and 256
/// random bits in hex, nothing else.
fn is_key(text: &str) -> bool {
    text.strip_prefix(KEY_PREFIX).is_some_and(|random| {
        random.len() == KEY_DIGITS && random.bytes().all(|byte| byte.is_ascii_hexdigit())
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::Scratch;

    #[test]
    fn keys_are_long_random_and_recognizable() {
        let (a, b) = (new_key().unwrap(), new_key().unwrap());
        assert_ne!(a, b);
        assert!(a.expose().starts_with(KEY_PREFIX));
        assert_eq!(a.expose().len(), KEY_PREFIX.len() + 64);
        assert!(a.expose()[KEY_PREFIX.len()..].chars().all(|c| c.is_ascii_hexdigit()));
        assert_eq!(hex(&[0x00, 0x0f, 0xa5, 0xff]), "000fa5ff");
    }

    #[test]
    fn secret_never_prints_itself() {
        let secret = Secret::new("tnw_hunter2hunter2");
        let shown = format!("{secret:?} {:?}", Some(&secret));
        assert!(!shown.contains("hunter2"), "{shown}");
        assert_eq!(secret.expose(), "tnw_hunter2hunter2");
    }

    #[test]
    fn key_hash_matches_only_the_same_key() {
        let key = Secret::new("tnw_abc");
        let hash = KeyHash::of(&key).unwrap();
        assert!(hash.matches("tnw_abc"));
        assert!(!hash.matches("tnw_abd"));
        assert!(!hash.matches(""));
    }

    #[test]
    fn key_hash_is_salted() {
        let key = Secret::new("tnw_abc");
        let (first, second) = (KeyHash::of(&key).unwrap(), KeyHash::of(&key).unwrap());
        assert_ne!(first.salt, second.salt);
        assert_ne!(first.sha256, second.sha256, "the same key must not give the same stored form twice");
    }

    #[test]
    fn new_id_avoids_taken_ids() {
        let first = new_id("c_", |_| false).unwrap();
        assert!(first.starts_with("c_") && first.len() == 10);
        let calls = std::cell::Cell::new(0);
        let second = new_id("c_", |_| {
            calls.set(calls.get() + 1);
            calls.get() == 1
        })
        .unwrap();
        assert_eq!(calls.get(), 2, "a taken id is drawn again");
        assert!(second.starts_with("c_"));
    }

    #[test]
    fn join_key_is_kept_as_given_and_can_be_deleted() {
        let scratch = Scratch::new();
        let store = scratch.store();
        assert_eq!(store.join_key().unwrap(), None);
        assert!(!store.delete_join_key().unwrap());

        let key = Secret::new("tnw_join-me");
        store.save_join_key(&key).unwrap();
        assert_eq!(scratch.store().join_key().unwrap(), Some(key), "survives a reopen, unchanged");

        assert!(store.delete_join_key().unwrap());
        assert_eq!(store.join_key().unwrap(), None);
    }

    #[test]
    fn the_screen_key_is_made_once_and_is_the_same_from_then_on() {
        let scratch = Scratch::new();
        let store = scratch.store();
        let file = store.data_dir().join(SCREEN_KEY_FILE);
        assert!(!file.exists(), "nothing is made before somebody asks");

        let key = store.screen_key().unwrap();
        assert!(is_key(key.expose()), "a key like every key tenawa makes");
        assert_eq!(fs::read_to_string(&file).unwrap(), key.expose(), "kept as given");
        // Asked again, by this store and by one opened anew (a restart): the same key.
        assert_eq!(store.screen_key().unwrap(), key);
        assert_eq!(scratch.store().screen_key().unwrap(), key);
        // Another computer (another data folder) has another one.
        assert_ne!(Scratch::new().store().screen_key().unwrap(), key);
    }

    #[test]
    fn a_screen_key_file_that_holds_no_key_is_reported_and_never_used() {
        let scratch = Scratch::new();
        let store = scratch.store();
        let file = store.data_dir().join(SCREEN_KEY_FILE);
        let long_enough = format!("{KEY_PREFIX}{}", "g".repeat(KEY_DIGITS));
        let too_short = format!("{KEY_PREFIX}{}", "a".repeat(KEY_DIGITS - 1));
        let with_a_line_break = format!("{KEY_PREFIX}{}\n", "a".repeat(KEY_DIGITS));
        for content in [
            &b""[..],
            b"tnw_",
            b"\xff\xfe",
            long_enough.as_bytes(),
            too_short.as_bytes(),
            with_a_line_break.as_bytes(),
        ] {
            fs::write(&file, content).unwrap();
            let refused = store.screen_key().unwrap_err();
            assert!(matches!(&refused, StoreError::Damaged { path, .. } if *path == file), "{refused}");
            assert_eq!(fs::read(&file).unwrap(), content, "the file is left as it is");
            // What the error says never quotes what the file holds.
            assert!(!refused.to_string().contains(&"a".repeat(8)), "{refused}");
        }
    }

    #[test]
    fn two_stores_that_ask_at_once_get_one_screen_key() {
        let scratch = Scratch::new();
        let stores: Vec<Store> = (0..8).map(|_| scratch.store()).collect();
        // All of them ask at the same moment, before any key is there.
        let together = std::sync::Barrier::new(stores.len());
        let keys: Vec<Secret> = std::thread::scope(|scope| {
            let asking: Vec<_> = stores
                .iter()
                .map(|store| {
                    scope.spawn(|| {
                        together.wait();
                        store.screen_key().unwrap()
                    })
                })
                .collect();
            asking.into_iter().map(|thread| thread.join().unwrap()).collect()
        });
        assert!(keys.iter().all(|key| *key == keys[0]), "every asker got the same key");
    }
}
