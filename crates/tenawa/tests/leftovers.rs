#![cfg(unix)]
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
//! What uninstall and setup leave on, or delete wrongly (bundle B of the review of 2026-11-29),
//! with the real program in a scratch home.
//!
//! The program runs with a clean environment whose `HOME` is a scratch folder and whose `PATH` is
//! one scratch folder that holds **only stand-ins** for `launchctl` and `systemctl`. No real
//! start-up file, auto-start entry, tunnel or engine is read, written, asked or started, and the
//! engine is not started at all.

mod common;

use common::TENAWA;
use std::collections::BTreeMap;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use tenawa_testkit::EngineSpace;

/// A scratch computer with stand-ins on its `PATH`.
struct Computer {
    space: EngineSpace,
}

impl Computer {
    fn new() -> Computer {
        let computer = Computer { space: EngineSpace::new().unwrap() };
        fs::create_dir_all(computer.bin()).unwrap();
        // An entry that is not there is "not found" (exit code 113 / not active); nothing else is asked.
        computer.stand_in("launchctl", "echo 'Could not find service' >&2; exit 113\n");
        computer.stand_in("systemctl", "case \"$*\" in\n  *is-active*) exit 3 ;;\nesac\nexit 0\n");
        computer
    }

    fn bin(&self) -> PathBuf {
        self.space.root().join("stand-ins")
    }

    /// Put a stand-in on the scratch `PATH`: it notes its call, then does `body`.
    fn stand_in(&self, name: &str, body: &str) {
        let path = self.bin().join(name);
        let note = format!("echo \"{name} $*\" >> '{}'\n", self.log().display());
        fs::write(&path, format!("#!/bin/sh\n{note}{body}")).unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
    }

    fn log(&self) -> PathBuf {
        self.space.root().join("calls.log")
    }

    /// How the stand-ins were called, one call per line.
    fn calls(&self) -> Vec<String> {
        fs::read_to_string(self.log()).unwrap_or_default().lines().map(str::to_string).collect()
    }

    /// Where the auto-start entry of this kind of computer is (and the tunnel's).
    fn entries(&self) -> [PathBuf; 2] {
        let (folder, names) = if cfg!(target_os = "macos") {
            (
                self.space.home().join("Library").join("LaunchAgents"),
                ["tenawa.service.plist", "tenawa.tunnel.plist"],
            )
        } else {
            (
                self.space.home().join(".config").join("systemd").join("user"),
                ["tenawa.service", "tenawa-tunnel.service"],
            )
        };
        names.map(|name| folder.join(name))
    }

    fn data(&self) -> PathBuf {
        self.space.data_dir()
    }

    fn config(&self) -> PathBuf {
        self.space.config_dir()
    }

    /// Run `tenawa <words>` with nobody at the keyboard: exit code, standard output, standard error.
    fn tenawa(&self, words: &[&str]) -> (i32, String, String) {
        let output = self
            .space
            .command(TENAWA)
            .args(words)
            // Only the stand-ins: nothing of this computer's own programs.
            .env("PATH", self.bin())
            .env("SHELL", "/bin/zsh")
            // No service starts here, so setup is not to wait for one.
            .env("TENAWA_SETUP_SERVICE_WAIT_MS", "0")
            .current_dir(self.space.home())
            .stdin(Stdio::null())
            .output()
            .unwrap();
        (
            output.status.code().unwrap_or(-1),
            String::from_utf8(output.stdout).unwrap(),
            String::from_utf8(output.stderr).unwrap(),
        )
    }
}

/// Every file, link and folder below `root` with what a file holds.
fn tree(root: &Path) -> BTreeMap<String, Vec<u8>> {
    let mut found = BTreeMap::new();
    let mut pending = vec![root.to_path_buf()];
    while let Some(folder) = pending.pop() {
        for entry in fs::read_dir(&folder).unwrap() {
            let path = entry.unwrap().path();
            let name = path.strip_prefix(root).unwrap().display().to_string();
            if fs::symlink_metadata(&path).unwrap().is_dir() {
                found.insert(format!("{name}/"), Vec::new());
                pending.push(path);
            } else {
                found.insert(name, fs::read(&path).unwrap());
            }
        }
    }
    found
}

/// Bytes that are no text: a setup record that is there and cannot be read.
const NOT_TEXT: &[u8] = b"funnel\t443\t/\n\xff\xfe\n";

#[test]
fn a_purge_deletes_nothing_while_a_service_holds_the_service_lock_although_no_socket_answers() {
    let computer = Computer::new();
    fs::create_dir_all(computer.data()).unwrap();
    fs::create_dir_all(computer.config()).unwrap();
    fs::write(computer.config().join("settings.toml"), "").unwrap();
    fs::write(computer.data().join("connections.json"), "[]\n").unwrap();
    // A service that is starting has the lock (it takes it before its socket is there).
    let lock = fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(false)
        .open(computer.data().join("service.lock"))
        .unwrap();
    lock.lock().unwrap();
    let before = (tree(&computer.config()), tree(&computer.data()));

    let (code, out, err) = computer.tenawa(&["uninstall", "--purge"]);
    assert_eq!(code, 1, "{out}{err}");
    assert!(err.contains("holds the service lock of the data folder"), "{err}");
    assert!(err.contains("were not deleted"), "{err}");
    assert_eq!((tree(&computer.config()), tree(&computer.data())), before, "something was deleted");

    // The same in Korean.
    fs::write(computer.config().join("settings.toml"), "language = \"ko\"\n").unwrap();
    let before = (tree(&computer.config()), tree(&computer.data()));
    let (code, _, err) = computer.tenawa(&["uninstall", "--purge"]);
    assert_eq!(code, 1, "{err}");
    assert!(err.contains("서비스 잠금"), "{err}");
    assert_eq!((tree(&computer.config()), tree(&computer.data())), before, "something was deleted");

    // The service is gone: the lock is free, and the purge goes through.
    drop(lock);
    let (code, out, err) = computer.tenawa(&["uninstall", "--purge"]);
    assert_eq!((code, err.as_str()), (0, ""), "{out}");
    assert!(!computer.config().exists() && !computer.data().exists(), "{out}");
}

#[test]
fn uninstall_with_a_record_that_cannot_be_read_takes_nothing_away_and_says_which_file_and_the_way_out() {
    let computer = Computer::new();
    fs::create_dir_all(computer.data()).unwrap();
    fs::create_dir_all(computer.config()).unwrap();
    fs::write(computer.config().join("settings.toml"), "[capture]\nenabled = true\n").unwrap();
    fs::write(computer.data().join("setup-made"), NOT_TEXT).unwrap();
    // What uninstall would take away: both auto-start entries, and a start-up file with the
    // capture line. Nothing of it may change.
    for entry in computer.entries() {
        fs::create_dir_all(entry.parent().unwrap()).unwrap();
        fs::write(&entry, "an entry\n").unwrap();
    }
    fs::write(
        computer.space.home().join(".zshrc"),
        format!("export A=1\n# {}\n", tenawa_capture::line_marker()),
    )
    .unwrap();
    let before = tree(computer.space.root());

    let (code, out, err) = computer.tenawa(&["uninstall", "--purge"]);
    assert_eq!(code, 1, "{out}{err}");
    // Which file it is, what was not done, and the way out that does not hide what it costs.
    assert!(err.contains("setup-made") && err.contains("cannot be read: its bytes are not text"), "{err}");
    assert!(err.contains("nothing was turned off, forgotten or changed"), "{err}");
    assert!(
        err.contains(
            "Repair that file, or remove it by hand: removing it means that tenawa no longer knows what setup made"
        ),
        "{err}"
    );
    // Not one stand-in was asked anything, and every file is as it was.
    assert_eq!(computer.calls(), Vec::<String>::new());
    assert_eq!(tree(computer.space.root()), before, "something was changed");

    // The same in Korean: no sentence of tenawa's own in English. (The Korean reason for "not
    // text" is pinned by its unit test in `said.rs` alone: one guard, one test.)
    fs::write(computer.config().join("settings.toml"), "language = \"ko\"\n").unwrap();
    let before = tree(computer.space.root());
    let (code, _, err) = computer.tenawa(&["uninstall"]);
    assert_eq!(code, 1, "{err}");
    assert!(err.contains("setup-made") && err.contains("직접 지우세요"), "{err}");
    for english in ["cannot be read", "could not be written", "nothing was"] {
        assert!(!err.contains(english), "`{english}` in the Korean output: {err}");
    }
    assert_eq!(computer.calls(), Vec::<String>::new());
    assert_eq!(tree(computer.space.root()), before, "something was changed");
}

#[test]
fn an_address_written_by_hand_does_not_go_on_with_a_record_that_cannot_be_read() {
    let computer = Computer::new();
    fs::create_dir_all(computer.data()).unwrap();
    fs::write(computer.data().join("setup-made"), NOT_TEXT).unwrap();

    let (code, out, err) = computer.tenawa(&["address", "set", "https://me.example.com"]);
    assert_eq!(code, 1, "{out}{err}");
    assert!(
        err.contains("cannot be read") && err.contains("nothing was turned off, forgotten or changed"),
        "{err}"
    );
    // The settings were not written, and the record is what it was.
    assert!(!computer.config().join("settings.toml").exists(), "the address was kept all the same");
    assert_eq!(fs::read(computer.data().join("setup-made")).unwrap(), NOT_TEXT);
    assert_eq!(computer.calls(), Vec::<String>::new());
}

#[test]
fn setup_with_a_record_that_cannot_be_read_stops_before_it_changes_anything() {
    let computer = Computer::new();
    fs::create_dir_all(computer.data()).unwrap();
    fs::write(computer.data().join("setup-made"), NOT_TEXT).unwrap();
    let before = tree(computer.space.root());

    let words =
        ["setup", "--role", "main", "--capture", "off", "--address", "none", "--engine-start", "external"];
    let (code, out, err) = computer.tenawa(&words);
    assert_eq!(code, 1, "{out}{err}");
    assert!(
        err.contains("setup-made") && err.contains("nothing was turned off, forgotten or changed"),
        "{err}"
    );
    assert_eq!(computer.calls(), Vec::<String>::new());
    assert_eq!(tree(computer.space.root()), before, "something was changed");
}
