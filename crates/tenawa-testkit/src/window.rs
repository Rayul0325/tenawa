//! Terminals for tests, opened one at a time.
//!
//! On macOS `openpty()` called from several threads of one process at the
//! same moment fails now and then with errno -6 (`failed to openpty: Os {
//! code: -6 }`). A small C program did 12 threads x 300 `openpty()` calls in
//! one process: without a lock 5 of 53,995 calls failed over 15 runs, every
//! one with -6, and with one process-wide lock around the call 0 of 54,000
//! failed over 15 runs. `cargo test` runs the tests of one test file as
//! threads of one process, so every test that needs a terminal opens it
//! through [`open_window`], and nothing else calls `openpty`. (A scan in the
//! tests below keeps it so.)

use portable_pty::{PtyPair, PtySize, native_pty_system};
use std::sync::{Mutex, PoisonError};

/// The lock of the whole process: held only while a terminal is opened,
/// not for as long as it lives.
static OPENING: Mutex<()> = Mutex::new(());

/// A terminal of `rows` x `cols` for a test, or what the system said when
/// it could not be opened (a test unwraps it).
pub fn open_window(rows: u16, cols: u16) -> Result<PtyPair, String> {
    // (A test that panicked while it held the lock leaves nothing to repair.)
    let _opening = OPENING.lock().unwrap_or_else(PoisonError::into_inner);
    native_pty_system()
        .openpty(PtySize { rows, cols, pixel_width: 0, pixel_height: 0 })
        .map_err(|error| format!("failed to open a terminal for a test: {error}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;

    /// The text of the call this module is the one place for, in any form: a method call, a call
    /// through the trait (`PtySystem::openpty(`) or one by a path (`libc::openpty(`).
    fn call() -> String {
        ["open", "pty("].concat()
    }

    /// Every `.rs` file below `folder`. A folder that is not there is fine (a crate with no `tests`);
    /// one that is there and cannot be read is a problem, said in `problems`, not skipped.
    fn rust_files(folder: &Path, found: &mut Vec<std::path::PathBuf>, problems: &mut Vec<String>) {
        let entries = match std::fs::read_dir(folder) {
            Ok(entries) => entries,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return,
            Err(error) => return problems.push(format!("{}: {error}", folder.display())),
        };
        for entry in entries {
            let path = match entry {
                Ok(entry) => entry.path(),
                Err(error) => {
                    problems.push(format!("{}: {error}", folder.display()));
                    continue;
                }
            };
            if path.is_dir() {
                rust_files(&path, found, problems);
            } else if path.extension().is_some_and(|extension| extension == "rs") {
                found.push(path);
            }
        }
    }

    #[test]
    fn a_terminal_can_be_opened_and_by_several_threads_at_once() {
        let threads: Vec<_> =
            (0..8).map(|_| std::thread::spawn(|| drop(open_window(24, 80).unwrap()))).collect();
        for thread in threads {
            thread.join().unwrap();
        }
    }

    /// The roots the scan walks: the `src` and `tests` of every crate under `crates/`, and of `xtask`.
    fn roots() -> Vec<std::path::PathBuf> {
        let crates = Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap();
        let mut roots = Vec::new();
        for entry in std::fs::read_dir(crates).unwrap().flatten() {
            roots.extend(["src", "tests"].map(|folder| entry.path().join(folder)));
        }
        let xtask = crates.parent().unwrap().join("xtask");
        roots.extend(["src", "tests"].map(|folder| xtask.join(folder)));
        roots
    }

    #[test]
    fn nothing_but_this_module_opens_a_terminal_by_itself() {
        // Exactly one file is left out: this module, by its whole path (other files are called
        // `window.rs` too, and are read).
        let this = std::fs::canonicalize(Path::new(env!("CARGO_MANIFEST_DIR")).join("src").join("window.rs"))
            .unwrap();
        let (call, mut files, mut problems) = (call(), Vec::new(), Vec::new());
        for root in roots() {
            rust_files(&root, &mut files, &mut problems);
        }
        assert!(problems.is_empty(), "the scan could not read: {problems:?}");
        assert!(files.len() > 50, "the scan found only {} files: is the layout what it was?", files.len());
        let canonical = |path: &std::path::PathBuf| std::fs::canonicalize(path).unwrap();
        assert!(
            files.iter().any(|path| canonical(path) == this),
            "this module is not among the files scanned"
        );
        let mut direct = Vec::new();
        for path in files.iter().filter(|path| canonical(path) != this) {
            match std::fs::read_to_string(path) {
                Ok(text) if text.contains(&call) => direct.push(path.display().to_string()),
                Ok(_) => {}
                Err(error) => problems.push(format!("{}: {error}", path.display())),
            }
        }
        assert!(problems.is_empty(), "the scan could not read: {problems:?}");
        direct.sort();
        assert!(
            direct.is_empty(),
            "a terminal for a test is opened with `tenawa_testkit::window::open_window` (one at a time: macOS fails concurrent openpty now and then), not directly in: {direct:?}"
        );
    }
}
