//! File primitives for files that belong to the person (a shell start-up
//! file, an auto-start entry): replace a whole file so that a crash leaves
//! the old content or the new.

use std::fs;
#[cfg(unix)]
use std::fs::OpenOptions;
use std::io;
#[cfg(unix)]
use std::io::Write;
#[cfg(unix)]
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::Path;
#[cfg(unix)]
use std::sync::atomic::{AtomicU64, Ordering};

#[cfg(unix)]
static TEMP_COUNTER: AtomicU64 = AtomicU64::new(0);

/// Replace `target` with `bytes` and give it `mode`: a temporary file in
/// the same folder, flushed to disk, renamed over the target.
///
/// Windows has no permission bits: what such a file would be given there is
/// not decided, so nothing is written.
#[cfg(windows)]
pub(crate) fn write_atomic(_target: &Path, _bytes: &[u8], _mode: u32) -> io::Result<()> {
    Err(io::Error::new(io::ErrorKind::Unsupported, "writing these files is not supported on Windows yet"))
}

/// Replace `target` with `bytes` and give it `mode`: a temporary file in
/// the same folder, flushed to disk, renamed over the target.
#[cfg(unix)]
pub(crate) fn write_atomic(target: &Path, bytes: &[u8], mode: u32) -> io::Result<()> {
    let name = target.file_name().map(|name| name.to_string_lossy().into_owned()).unwrap_or_default();
    let unique = TEMP_COUNTER.fetch_add(1, Ordering::Relaxed);
    let temp = target.with_file_name(format!(".{name}.tmp-{}-{unique}", std::process::id()));
    let written = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(mode)
        .open(&temp)
        .and_then(|mut file| {
            file.write_all(bytes)?;
            // The mode asked for, whatever the process's mask took away.
            file.set_permissions(fs::Permissions::from_mode(mode))?;
            file.sync_all()
        })
        .and_then(|()| fs::rename(&temp, target));
    if written.is_err() {
        let _ = fs::remove_file(&temp);
    }
    written
}

/// The answer of what would make an owner-only folder for the engine's
/// installation on Windows: that is not built yet, so nothing is made. (tenawa's
/// own files are made by [`write_own_file`] and its neighbours.)
#[cfg(windows)]
fn owner_only_not_yet() -> io::Error {
    io::Error::new(
        io::ErrorKind::Unsupported,
        "owner-only files and folders are not supported on Windows yet",
    )
}

/// A builder for folders only the owner may enter (`recursive`: with the
/// folders above them).
pub(crate) fn private_dirs(recursive: bool) -> io::Result<fs::DirBuilder> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        let mut builder = fs::DirBuilder::new();
        builder.recursive(recursive).mode(0o700);
        Ok(builder)
    }
    #[cfg(windows)]
    {
        let _ = recursive;
        Err(owner_only_not_yet())
    }
}

/// Options for creating a file only the owner may use (the lock of the setup
/// record on Unix; on Windows that file is made as the store makes its own).
#[cfg(unix)]
pub(crate) fn private_file_options() -> io::Result<fs::OpenOptions> {
    let mut options = fs::OpenOptions::new();
    options.mode(0o600);
    Ok(options)
}

/// Delete a file. Whether it was there.
pub(crate) fn remove_file_if_present(path: &Path) -> io::Result<bool> {
    match fs::remove_file(path) {
        Ok(()) => Ok(true),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(error),
    }
}

// ---- tenawa's own files in this crate (the setup record and its lock)

/// Replace a file of tenawa's own, so that only this account can use it.
#[cfg(unix)]
pub(crate) fn write_own_file(target: &Path, bytes: &[u8]) -> io::Result<()> {
    write_atomic(target, bytes, 0o600)
}

/// Replace a file of tenawa's own, so that only this account can use it: by the store's writer
/// (an owner and a list of its own, decision 0101).
#[cfg(windows)]
pub(crate) fn write_own_file(target: &Path, bytes: &[u8]) -> io::Result<()> {
    tenawa_store::write_private_file(target, bytes)
}

/// Make one folder of tenawa's own (the one above it is there).
#[cfg(unix)]
pub(crate) fn create_own_folder(folder: &Path) -> io::Result<()> {
    private_dirs(false)?.create(folder)
}

/// Make one folder of tenawa's own, as the store makes its folders.
#[cfg(windows)]
pub(crate) fn create_own_folder(folder: &Path) -> io::Result<()> {
    tenawa_store::ensure_private_folder(folder)
}

/// Open (or make) a lock file of tenawa's own.
#[cfg(unix)]
pub(crate) fn own_lock_file(path: &Path) -> io::Result<std::fs::File> {
    private_file_options()?.write(true).create(true).truncate(false).open(path)
}

/// Open (or make) a lock file of tenawa's own.
#[cfg(windows)]
pub(crate) fn own_lock_file(path: &Path) -> io::Result<std::fs::File> {
    tenawa_store::open_private_lock_file(path)
}
