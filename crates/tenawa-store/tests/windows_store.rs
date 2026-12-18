#![cfg(windows)]
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::print_stderr, clippy::print_stdout)]
//! The store on Windows (decision 0101): its folders and files are the account's alone. The rule
//! itself (`ownership::judge`) is tested on every platform; here the facts come from real
//! folders and files, made and read through Windows, on a runner whose account is elevated (the
//! GitHub Windows runner), where an object made without an explicit owner belongs to the
//! Administrators group. That is how the take-back tests get their fixtures; the account being
//! elevated is printed with each test, and a test that needs it says so when it is not.
//!
//! Every test makes a folder of its own under the temporary folder. The `unsafe` calls are single
//! calls, each with a comment, each allowed on its own statement; they only make and read
//! descriptors of the objects the tests make.

mod common;

use common::*;
use std::fs::{self, OpenOptions};
use std::os::windows::fs::OpenOptionsExt;
use std::path::Path;
use std::sync::mpsc;
use std::time::{Duration, Instant};
use tenawa_core::descriptor::Who;
use tenawa_core::names::dirs_from;
use tenawa_store::{Mark, ServicePipeError, Store, read_service_pipe};
use windows_sys::Win32::Storage::FileSystem::FILE_SHARE_READ;

// ---- the tests

#[test]
fn the_data_folder_is_made_protected() {
    let place = Place::new("made");
    let store = place.open();
    for (label, path) in [("data folder", &place.dirs.data), ("config folder", &place.dirs.config)] {
        assert_the_accounts_alone(path, label);
    }
    // The folders that were missing above them were made the same way.
    assert_the_accounts_alone(place.dirs.data.parent().unwrap(), "folder above the data folder");
    // And it stays so across a second opening, and the store works in it.
    store.set_mark(Mark::Hidden, "s1").unwrap();
    let again = place.open();
    assert_eq!(again.marked(Mark::Hidden).unwrap().len(), 1);
    assert_the_accounts_alone(&place.data("marks.json"), "marks.json");
    assert_the_accounts_alone(&place.dirs.data, "data folder after the second opening");
}

#[test]
fn a_widened_folder_is_repaired() {
    let place = Place::new("widened");
    place.parents();
    // Both folders exist, with the account as owner, a list that inherits and an entry for
    // everyone.
    let wide_list = format!("O:{}D:{}", me(), list("(A;OICI;GR;;;WD)", true));
    make_folder(&place.dirs.data, &wide_list);
    make_folder(&place.dirs.config, &wide_list);
    let before = seen(&place.dirs.data);
    say("data folder before", &before);
    assert!(!before.is_the_accounts_alone(), "the fixture is not wide: {before:?}");
    assert!(
        before.descriptor.entries.iter().any(|ace| ace.who == Who::Other),
        "the fixture has no entry for somebody else: {before:?}"
    );
    place.open();
    assert_the_accounts_alone(&place.dirs.data, "data folder after");
    assert_the_accounts_alone(&place.dirs.config, "config folder after");
}

#[test]
fn a_file_with_an_entry_for_everyone_is_repaired() {
    let place = Place::new("everyone");
    place.open();
    for name in ["connections.json", "screen-key"] {
        let path = place.data(name);
        make_file(&path, &format!("O:{}D:P{}", me(), list("(A;;FR;;;WD)", false)));
        let before = seen(&path);
        say(&format!("{name} before"), &before);
        assert!(
            before.descriptor.entries.iter().any(|ace| ace.who == Who::Other)
                && !before.is_the_accounts_alone(),
            "the fixture is not wide: {before:?}"
        );
    }
    place.open();
    for name in ["connections.json", "screen-key"] {
        assert_the_accounts_alone(&place.data(name), &format!("{name} after"));
    }
}

/// What a rename over a file that something holds open without the right to replace it comes to
/// on this computer: the system's error code, or `None` when it went through.
fn rename_over_a_held_file(place: &Place) -> Option<i32> {
    let target = place.root.join("probe-target");
    let source = place.root.join("probe-source");
    fs::write(&target, b"old").unwrap();
    fs::write(&source, b"new").unwrap();
    let held = OpenOptions::new().read(true).share_mode(FILE_SHARE_READ).open(&target).unwrap();
    let result = fs::rename(&source, &target);
    drop(held);
    result.err().map(|error| error.raw_os_error().unwrap_or(-1))
}

#[test]
fn a_file_held_open_is_replaced_after_a_retry() {
    let place = Place::new("held");
    // First what this computer does at all: the retry can only be seen where the rename is refused.
    let probe = rename_over_a_held_file(&place);
    eprintln!(
        "a rename over a file held open without the right to replace it: {probe:?} (None: it went through)"
    );
    if probe.is_none() {
        eprintln!(
            "RETRY=unknown a rename over a file held open was not refused here, so the retry could not be seen"
        );
        return;
    }
    let store = place.open();
    store.set_mark(Mark::Hidden, "first").unwrap();
    let marks = place.data("marks.json");
    let (opened, wait_for_open) = mpsc::channel();
    let (let_go, hold) = mpsc::channel::<()>();
    // Something holds the file open until the test says so (not for a time that could pass first).
    let holder = std::thread::spawn(move || {
        let file = OpenOptions::new().read(true).share_mode(FILE_SHARE_READ).open(&marks).unwrap();
        opened.send(()).unwrap();
        let _ = hold.recv_timeout(Duration::from_secs(30));
        drop(file);
    });
    wait_for_open.recv_timeout(Duration::from_secs(10)).unwrap();
    let writer = {
        let store = store.clone();
        std::thread::spawn(move || store.set_mark(Mark::Hidden, "second"))
    };
    // The change is held up for as long as the file is held: if it is still not done after 150 ms
    // (three pauses of the retry), it is waiting, and only then is the file let go.
    let started = Instant::now();
    while !writer.is_finished() && started.elapsed() < Duration::from_millis(150) {
        std::thread::sleep(Duration::from_millis(5));
    }
    let waited = !writer.is_finished();
    let _ = let_go.send(());
    let result = writer.join().unwrap();
    holder.join().unwrap();
    assert!(
        result.is_ok(),
        "the change failed (a rename over a held file was refused with {probe:?} on its own): {result:?}"
    );
    assert!(waited, "the change was done before the file was let go ({probe:?} on its own)");
    let marked = store.marked(Mark::Hidden).unwrap();
    assert!(marked.contains("first") && marked.contains("second"), "{marked:?}");
    eprintln!(
        "RETRY=seen a rename over a file held open was refused with code {} and the store's change was replaced after waiting",
        probe.unwrap_or(-1)
    );
}

#[test]
fn the_folders_are_under_local_app_data_and_home_is_not_read() {
    let local = std::env::var("LOCALAPPDATA").expect("the runner has a LOCALAPPDATA");
    let lookup = |home: Option<&str>, local: Option<&str>| {
        let home = home.map(str::to_string);
        let local = local.map(str::to_string);
        move |key: &str| match key {
            "HOME" => home.clone(),
            "LOCALAPPDATA" => local.clone(),
            _ => None,
        }
    };
    let dirs = dirs_from(lookup(Some(r"C:\no\home"), Some(&local))).unwrap();
    assert_eq!(dirs.config, Path::new(&local).join("tenawa").join("config"));
    assert_eq!(dirs.data, Path::new(&local).join("tenawa").join("data"));
    assert_eq!(dirs_from(lookup(Some(r"C:\no\home"), None)), None, "HOME alone names no folder on Windows");
    assert_eq!(dirs_from(lookup(Some(r"C:\no\home"), Some(""))), None);
}

#[test]
fn what_the_store_makes_is_owned_by_the_account_even_when_elevated() {
    let place = Place::new("owned");
    let who = caller();
    let store = place.open();
    store.set_mark(Mark::Hidden, "s1").unwrap();
    store.screen_key().unwrap();
    // A control: what a process makes without saying who owns it. For an elevated one that is the
    // Administrators group, which is why the store says it.
    let control = place.data("control-made-the-ordinary-way");
    fs::write(&control, b"x").unwrap();
    let ordinary = seen(&control);
    say("control, made the ordinary way", &ordinary);
    let expected = if who.elevated { Who::Administrators } else { Who::Me };
    assert_eq!(ordinary.descriptor.owner, expected, "{ordinary:?}");
    // Every file the store made is the account's alone: the lock file, the files it replaces, a
    // key it made.
    assert_the_accounts_alone(&place.data(".lock"), ".lock");
    assert_the_accounts_alone(&place.data("marks.json"), "marks.json");
    assert_the_accounts_alone(&place.data("screen-key"), "screen-key");
    // The temporary file of a replace is looked at in `fsio::tests` (the file is left by a failpoint
    // that only the crate's own tests have).
}

#[test]
fn an_administrators_owned_file_with_the_exact_list_is_taken_back() {
    /// Exactly SYSTEM and the account, both allowing, whatever flags the entries carry.
    fn is_exactly_system_and_the_account(seen: &Seen) -> bool {
        let entries = &seen.descriptor.entries;
        let one = |who: Who| entries.iter().filter(|ace| ace.allow && ace.who == who).count() == 1;
        entries.len() == 2 && one(Who::System) && one(Who::Me)
    }
    let place = Place::new("takeback");
    let who = caller();
    place.open();
    let needs_elevation =
        |seen: &Seen| format!("this test needs an elevated process (elevated: {}): {seen:?}", who.elevated);
    // 1. The list is given to the file when it is made, with the Administrators group as owner.
    let explicit = place.data("marks.json");
    make_file(&explicit, &format!("O:BAD:P{}", list("", false)));
    let before = seen(&explicit);
    say("explicit list, before", &before);
    assert_eq!(before.descriptor.owner, Who::Administrators, "{}", needs_elevation(&before));
    assert!(is_exactly_system_and_the_account(&before), "{before:?}");
    // 2. A file written the ordinary way into the store's folder (no descriptor given): the folder
    // gives it exactly SYSTEM and the account, and the owner is what an elevated process defaults
    // to. What the first Windows run showed (run 49984912743): its two entries are NOT flagged as
    // inherited and its list is not protected.
    let plain = place.data("history.jsonl");
    fs::write(&plain, b"{}\n").unwrap();
    let before_plain = seen(&plain);
    say("plain write into the folder, before", &before_plain);
    assert_eq!(before_plain.descriptor.owner, Who::Administrators, "{}", needs_elevation(&before_plain));
    assert!(is_exactly_system_and_the_account(&before_plain), "{before_plain:?}");
    assert!(!before_plain.descriptor.protected, "{before_plain:?}");
    // 3. A file whose entries are the folder's, derived by the system and flagged as inherited:
    // the list of the file is put back to what the folder gives (`icacls /reset`). Where that
    // cannot be built, the line says so and the case is left out.
    let reset = place.data("alerts.jsonl");
    fs::write(&reset, b"{}\n").unwrap();
    let made = std::process::Command::new("icacls").arg(&reset).arg("/reset").output();
    let reset_case = match made {
        Ok(output) if output.status.success() => {
            let before_reset = seen(&reset);
            say("after icacls /reset, before", &before_reset);
            assert_eq!(
                before_reset.descriptor.owner,
                Who::Administrators,
                "{}",
                needs_elevation(&before_reset)
            );
            if is_exactly_system_and_the_account(&before_reset) {
                let flagged = before_reset.descriptor.entries.iter().all(|ace| ace.inherited);
                eprintln!(
                    "INHERITED={} (entries flagged as inherited after icacls /reset; protected={})",
                    if flagged { "flagged" } else { "unflagged" },
                    before_reset.descriptor.protected
                );
                true
            } else {
                eprintln!(
                    "INHERITED=not built: the list after icacls /reset is not exactly SYSTEM and the account"
                );
                false
            }
        }
        other => {
            eprintln!("INHERITED=not built: icacls /reset did not run ({other:?})");
            false
        }
    };
    place.open();
    assert_the_accounts_alone(&explicit, "explicit list, after");
    assert_the_accounts_alone(&plain, "plain write, after");
    assert_eq!(fs::read(&plain).unwrap(), b"{}\n", "the content is untouched");
    if reset_case {
        assert_the_accounts_alone(&reset, "after icacls /reset, after");
    }
}

#[test]
fn an_administrators_owned_file_with_a_wider_list_is_refused_and_says_what_to_do() {
    let place = Place::new("widerlist");
    let who = caller();
    place.open();
    let file = place.data("marks.json");
    make_file(&file, &format!("O:BAD:P{}", list("(A;;FR;;;WD)", false)));
    let before = seen(&file);
    say("before", &before);
    assert_eq!(
        before.descriptor.owner,
        Who::Administrators,
        "this test needs an elevated process (elevated: {}): {before:?}",
        who.elevated
    );
    let error = Store::open(&place.dirs).unwrap_err().to_string();
    eprintln!("refused with: {error}");
    assert!(error.contains("marks.json"), "{error}");
    assert!(error.contains("the Administrators group owns it"), "{error}");
    assert!(error.contains("take the owner back") && error.contains("narrow the list"), "{error}");
    assert!(error.contains("3 entries"), "{error}");
    // Nothing was changed.
    let after = seen(&file);
    assert_eq!(after.descriptor.owner, Who::Administrators, "{after:?}");
    assert_eq!(after.descriptor.entries.len(), 3, "{after:?}");
}

#[test]
fn a_definition_file_with_an_entry_for_everyone_is_repaired() {
    let place = Place::new("definition");
    place.open();
    let agents = place.dirs.config.join("agents");
    // The folder is made the ordinary way, as the person makes it: it inherits, and an elevated
    // person owns it as the Administrators group.
    fs::create_dir(&agents).unwrap();
    let definition = agents.join("mine.toml");
    make_file(&definition, &format!("O:{}D:P{}", me(), list("(A;;FR;;;WD)", false)));
    // A file of the person's that is no definition is none of the store's business.
    let notes = agents.join("notes.txt");
    make_file(&notes, &format!("O:{}D:P{}", me(), list("(A;;FR;;;WD)", false)));
    say("agents folder, before", &seen(&agents));
    say("definition file, before", &seen(&definition));
    assert!(!seen(&definition).is_the_accounts_alone());
    place.open();
    assert_the_accounts_alone(&agents, "agents folder, after");
    assert_the_accounts_alone(&definition, "definition file, after");
    let notes_after = seen(&notes);
    say("notes.txt, after", &notes_after);
    assert!(
        !notes_after.is_the_accounts_alone(),
        "a file that is no definition was changed: {notes_after:?}"
    );
}

#[test]
fn a_reparse_point_is_refused() {
    let place = Place::new("reparse");
    place.parents();
    // The data folder is a junction to a folder somewhere else.
    let elsewhere = place.root.join("elsewhere");
    fs::create_dir(&elsewhere).unwrap();
    let before = seen(&elsewhere);
    let made = std::process::Command::new("cmd")
        .arg("/C")
        .arg("mklink")
        .arg("/J")
        .arg(&place.dirs.data)
        .arg(&elsewhere)
        .output()
        .unwrap();
    assert!(
        made.status.success(),
        "the junction could not be made: {}",
        String::from_utf8_lossy(&made.stdout)
    );
    let junction = seen(&place.dirs.data);
    say("junction", &junction);
    assert!(junction.reparse, "{junction:?}");
    let error = Store::open(&place.dirs).unwrap_err().to_string();
    eprintln!("refused with: {error}");
    assert!(error.contains("link or junction"), "{error}");
    // What it leads to was neither followed nor changed.
    let after = seen(&elsewhere);
    assert_eq!(format!("{:?}", after.descriptor), format!("{:?}", before.descriptor));
    assert!(
        fs::read_dir(&elsewhere).unwrap().next().is_none(),
        "something was made in the folder it leads to"
    );

    // A file that is a link: only where this account may make links.
    let place = Place::new("reparse-file");
    place.open();
    let target = place.root.join("target.txt");
    fs::write(&target, b"theirs").unwrap();
    let link = place.data("connections.json");
    match std::os::windows::fs::symlink_file(&target, &link) {
        Ok(()) => {
            let error = Store::open(&place.dirs).unwrap_err().to_string();
            eprintln!("refused with: {error}");
            assert!(error.contains("link or junction"), "{error}");
            assert_eq!(fs::read(&target).unwrap(), b"theirs");
        }
        Err(error) => {
            eprintln!("a file link could not be made here ({error}): only the junction was looked at")
        }
    }
}

#[test]
fn a_file_where_a_folder_should_be_is_refused() {
    let place = Place::new("filefolder");
    place.parents();
    fs::write(&place.dirs.data, b"a file of the person's").unwrap();
    let error = Store::open(&place.dirs).unwrap_err().to_string();
    eprintln!("refused with: {error}");
    assert!(error.contains("it is a file, not a folder"), "{error}");
    assert_eq!(fs::read(&place.dirs.data).unwrap(), b"a file of the person's");
}

// ---- the value that names the service's pipe (decision 0102)

#[test]
fn the_service_pipe_value_is_made_once_and_is_the_accounts_alone() {
    let place = Place::new("pipevalue");
    let store = place.open();
    let file = place.data("service-pipe");
    assert!(!file.exists(), "opening the store makes no value");
    let value = store.service_pipe().unwrap();
    // The file is the account's alone, owner included, also when this process is elevated.
    assert_the_accounts_alone(&file, "service-pipe");
    assert_the_accounts_alone(&place.dirs.data, "data folder");
    assert_eq!(fs::read(&file).unwrap(), value.expose().as_bytes());
    // Made once: the same value again, from this store and from one opened anew, and the file is
    // not made again.
    assert_eq!(store.service_pipe().unwrap(), value);
    assert_eq!(place.open().service_pipe().unwrap(), value);
    assert_eq!(fs::read(&file).unwrap(), value.expose().as_bytes());
    assert_the_accounts_alone(&file, "service-pipe after the second opening");
    assert_eq!(read_service_pipe(&place.dirs.data, u32::MAX).unwrap(), value);
}

#[test]
fn a_client_reads_the_value_and_makes_nothing() {
    let place = Place::new("pipeclient");
    // No folder: it stays missing, and the answer says so.
    assert!(matches!(read_service_pipe(&place.dirs.data, u32::MAX), Err(ServicePipeError::NoFolder(_))));
    assert!(!place.dirs.data.exists(), "the reading made a folder");
    assert!(!place.dirs.config.exists(), "the reading made a folder");
    // A folder and no value file: the answer says so, and no file is made.
    let store = place.open();
    assert!(matches!(read_service_pipe(&place.dirs.data, u32::MAX), Err(ServicePipeError::NoValueFile(_))));
    assert!(!place.data("service-pipe").exists(), "the reading made the file");
    // A file widened to everyone: refused, and NOT repaired by the reading.
    let value = store.service_pipe().unwrap();
    let file = place.data("service-pipe");
    fs::remove_file(&file).unwrap();
    make_file(&file, &format!("O:{}D:P{}", me(), list("(A;;FR;;;WD)", false)));
    fs::write(&file, value.expose()).unwrap();
    let before = seen(&file);
    say("widened value file, before the reading", &before);
    assert!(!before.is_the_accounts_alone(), "the fixture is not wide: {before:?}");
    assert!(matches!(
        read_service_pipe(&place.dirs.data, u32::MAX),
        Err(ServicePipeError::NotTheAccountsAlone(_))
    ));
    let after = seen(&file);
    say("widened value file, after the reading", &after);
    assert_eq!(
        after.descriptor.entries.len(),
        before.descriptor.entries.len(),
        "the list was changed: {after:?}"
    );
    assert!(!after.is_the_accounts_alone(), "the reading repaired the file: {after:?}");
    // The opening of the store is what repairs it, and then the reading gives the value.
    place.open();
    assert_the_accounts_alone(&file, "value file after the store opened");
    assert_eq!(read_service_pipe(&place.dirs.data, u32::MAX).unwrap(), value);
    // A widened folder is refused, and not repaired by the reading either.
    let wide_list = format!("O:{}D:{}", me(), list("(A;OICI;GR;;;WD)", true));
    let wide = Place::new("pipeclientfolder");
    wide.parents();
    make_folder(&wide.dirs.data, &wide_list);
    assert!(matches!(
        read_service_pipe(&wide.dirs.data, u32::MAX),
        Err(ServicePipeError::NotTheAccountsAlone(_))
    ));
    assert!(!seen(&wide.dirs.data).is_the_accounts_alone(), "the reading repaired the folder");
}
