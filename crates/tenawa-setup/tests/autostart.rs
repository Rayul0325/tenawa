#![cfg(unix)]
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
//! The auto-start entry on both kinds of computer, in a scratch home, with
//! `launchctl` and `systemctl` as stand-ins that only record their calls.

mod support;

use std::cell::Cell;
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use support::{Fake, Scratch, UID, failed, mode_of, said};
use tenawa_setup::autostart::{
    enable_commands, entry_file, entry_name, entry_text, register, registered_service_program, service_entry,
    service_program_in, undo_commands, unregister,
};
use tenawa_setup::{AutoStartError, Entry, EntryKind, Load, LoaderProblem, Os};

fn entry(argv: &[&str], env: &[(&str, &str)], log: Option<&str>) -> Entry {
    Entry {
        kind: EntryKind::Service,
        argv: argv.iter().map(|word| (*word).to_string()).collect(),
        env: env.iter().map(|(key, value)| ((*key).to_string(), (*value).to_string())).collect(),
        log: log.map(PathBuf::from),
    }
}

/// A `launchctl` that knows whether the entry is loaded.
fn launchctl(loaded: &Cell<bool>) -> Fake<'_> {
    Fake::new(move |line, _| {
        let words: Vec<&str> = line.split(' ').collect();
        Ok(match words[1] {
            "print" if loaded.get() => said("gui/501/tenawa.service = {\n}\n"),
            "print" => failed(
                113,
                "Bad request.\nCould not find service \"tenawa.service\" in domain for user gui: 501\n",
            ),
            "bootstrap" => {
                loaded.set(true);
                said("")
            }
            "bootout" => {
                loaded.set(false);
                said("")
            }
            other => panic!("unexpected launchctl word `{other}`"),
        })
    })
}

#[test]
fn the_entry_of_macos_is_a_launchd_user_agent_that_runs_the_service() {
    let text = entry_text(
        Os::MacOs,
        &entry(
            &["/opt/tenawa/bin/tenawa", "serve"],
            &[("SHELL", "/bin/zsh")],
            Some("/h/.local/share/tenawa/service.log"),
        ),
    )
    .unwrap();
    assert_eq!(
        text,
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n\
         <!DOCTYPE plist PUBLIC \"-//Apple//DTD PLIST 1.0//EN\" \"http://www.apple.com/DTDs/PropertyList-1.0.dtd\">\n\
         <plist version=\"1.0\">\n\
         <dict>\n\
         \t<key>Label</key>\n\
         \t<string>tenawa.service</string>\n\
         \t<key>ProgramArguments</key>\n\
         \t<array>\n\
         \t\t<string>/opt/tenawa/bin/tenawa</string>\n\
         \t\t<string>serve</string>\n\
         \t</array>\n\
         \t<key>EnvironmentVariables</key>\n\
         \t<dict>\n\
         \t\t<key>SHELL</key>\n\
         \t\t<string>/bin/zsh</string>\n\
         \t</dict>\n\
         \t<key>RunAtLoad</key>\n\
         \t<true/>\n\
         \t<key>KeepAlive</key>\n\
         \t<dict>\n\
         \t\t<key>SuccessfulExit</key>\n\
         \t\t<false/>\n\
         \t</dict>\n\
         \t<key>StandardOutPath</key>\n\
         \t<string>/h/.local/share/tenawa/service.log</string>\n\
         \t<key>StandardErrorPath</key>\n\
         \t<string>/h/.local/share/tenawa/service.log</string>\n\
         </dict>\n\
         </plist>\n"
    );
    // What XML reads specially is written so that it is read as text.
    let odd = entry_text(Os::MacOs, &entry(&["/Users/a&b/<x>/tenawa", "serve"], &[], None)).unwrap();
    assert!(odd.contains("<string>/Users/a&amp;b/&lt;x&gt;/tenawa</string>"), "{odd}");
    assert!(!odd.contains("EnvironmentVariables") && !odd.contains("StandardErrorPath"), "{odd}");
}

#[test]
fn the_entry_of_linux_is_a_systemd_user_unit_that_runs_the_service() {
    let text = entry_text(
        Os::Linux,
        &entry(
            &["/opt/tenawa/bin/tenawa", "serve"],
            &[("SHELL", "/bin/bash"), ("TENAWA_DATA_DIR", "/d")],
            None,
        ),
    )
    .unwrap();
    assert_eq!(
        text,
        "[Unit]\n\
         Description=tenawa service (terminal and agent sessions over MCP)\n\
         \n\
         [Service]\n\
         Type=simple\n\
         ExecStart=\"/opt/tenawa/bin/tenawa\" \"serve\"\n\
         Environment=\"SHELL=/bin/bash\"\n\
         Environment=\"TENAWA_DATA_DIR=/d\"\n\
         Restart=on-failure\n\
         RestartSec=5\n\
         \n\
         [Install]\n\
         WantedBy=default.target\n"
    );
    // What systemd reads specially is written so that it is read as text.
    let odd = entry_text(
        Os::Linux,
        &entry(&["/home/a b/100%/$x/\"q\"\\/tenawa", "serve"], &[("K", "50% of $HOME")], None),
    )
    .unwrap();
    assert!(odd.contains("ExecStart=\"/home/a b/100%%/$$x/\\\"q\\\"\\\\/tenawa\" \"serve\"\n"), "{odd}");
    assert!(odd.contains("Environment=\"K=50%% of $HOME\"\n"), "{odd}");
}

#[test]
fn a_word_that_would_break_the_entry_apart_is_refused() {
    for os in [Os::MacOs, Os::Linux] {
        for broken in [
            entry(&["/opt/te\nnawa", "serve"], &[], None),
            entry(&["/opt/tenawa", "serve"], &[("SHELL", "/bin/zsh\nExecStartPre=/bin/evil")], None),
        ] {
            let refused = entry_text(os, &broken);
            assert!(matches!(refused, Err(AutoStartError::Unwritable(_))), "{refused:?}");
        }
    }
}

#[test]
fn the_service_entry_carries_the_program_and_where_things_are_kept() {
    let scratch = Scratch::new();
    let fake = Fake::untouched();
    let env = scratch.env(&[
        ("SHELL", "/bin/zsh"),
        ("TENAWA_DATA_DIR", "/elsewhere/data"),
        ("HC_SESSION", "work"),
        ("HC_TERMINAL_ID", "t7"),
        ("EDITOR", "vi"),
        ("XDG_STATE_HOME", ""),
    ]);
    let lookup = |key: &str| env.get(key).cloned();
    let place = scratch.place(&lookup, &fake, Os::MacOs);
    let entry = service_entry(&place);
    assert_eq!(entry.argv, [scratch.tenawa().display().to_string(), "serve".to_string()]);
    // The shell and what says where files are; nothing of the terminal setup ran in, no PATH.
    assert_eq!(
        entry.env,
        BTreeMap::from([
            ("SHELL".to_string(), "/bin/zsh".to_string()),
            ("TENAWA_DATA_DIR".to_string(), "/elsewhere/data".to_string()),
            ("HC_SESSION".to_string(), "work".to_string()),
        ])
    );
    assert_eq!(entry.log, Some(scratch.dirs().data.join("service.log")));
}

#[test]
fn on_macos_the_entry_is_written_once_and_loaded_once() {
    let scratch = Scratch::new();
    scratch.stand_in("launchctl");
    let loaded = Cell::new(false);
    let fake = launchctl(&loaded);
    let env = scratch.env(&[("SHELL", "/bin/zsh")]);
    let lookup = |key: &str| env.get(key).cloned();
    let place = scratch.place(&lookup, &fake, Os::MacOs);
    let file = scratch.home().join("Library").join("LaunchAgents").join("tenawa.service.plist");
    assert_eq!(entry_file(&place, EntryKind::Service), file);
    assert_eq!(entry_name(Os::MacOs, EntryKind::Service), tenawa_core::names::LAUNCHD_LABEL);

    let first = register(&place, &service_entry(&place)).unwrap();
    assert_eq!((first.file.clone(), first.wrote, first.load.clone()), (file.clone(), true, Load::Loaded));
    let text = fs::read_to_string(&file).unwrap();
    assert_eq!(text, entry_text(Os::MacOs, &service_entry(&place)).unwrap());
    assert!(
        text.contains(&format!(
            "<string>{}</string>\n\t\t<string>serve</string>",
            scratch.tenawa().display()
        )),
        "{text}"
    );
    assert_eq!(mode_of(&file), 0o644);
    assert_eq!(
        fake.runs(),
        [
            format!("launchctl print gui/{UID}/tenawa.service"),
            format!("launchctl bootstrap gui/{UID} {}", file.display())
        ]
    );
    // `launchctl` is the one of the scratch PATH, and it got the scratch home.
    for call in fake.calls.borrow().iter() {
        assert_eq!(call.program, scratch.bin().join("launchctl"));
        assert_eq!(call.env["HOME"], scratch.home().display().to_string());
    }
}

#[test]
fn registering_again_writes_nothing_and_loads_nothing_anew() {
    // macOS: the entry stays loaded and is not loaded a second time.
    let scratch = Scratch::new();
    scratch.stand_in("launchctl");
    let loaded = Cell::new(false);
    let fake = launchctl(&loaded);
    let env = scratch.env(&[("SHELL", "/bin/zsh")]);
    let lookup = |key: &str| env.get(key).cloned();
    let place = scratch.place(&lookup, &fake, Os::MacOs);
    let first = register(&place, &service_entry(&place)).unwrap();
    let text = fs::read_to_string(&first.file).unwrap();
    fake.clear();
    let again = register(&place, &service_entry(&place)).unwrap();
    assert_eq!((again.wrote, again.load), (false, Load::Loaded));
    assert_eq!(fake.runs(), [format!("launchctl print gui/{UID}/tenawa.service")]);
    assert_eq!(fs::read_to_string(&first.file).unwrap(), text);
    assert_eq!(fs::read_dir(first.file.parent().unwrap()).unwrap().count(), 1, "one entry, and no leftover");

    // Linux: nothing is written, and a running service is not started over. (That systemd is
    // asked to read and enable the unit all the same: the test of a unit it cannot take.)
    let scratch = Scratch::new();
    scratch.stand_in("systemctl");
    let fake = Fake::quiet();
    let env = scratch.env(&[("SHELL", "/bin/bash")]);
    let lookup = |key: &str| env.get(key).cloned();
    let place = scratch.place(&lookup, &fake, Os::Linux);
    let first = register(&place, &service_entry(&place)).unwrap();
    let text = fs::read_to_string(&first.file).unwrap();
    fake.clear();
    let again = register(&place, &service_entry(&place)).unwrap();
    assert_eq!((again.wrote, again.load), (false, Load::Loaded));
    let runs = fake.runs();
    assert!(runs.contains(&"systemctl --user start tenawa.service".to_string()), "{runs:?}");
    assert!(!runs.iter().any(|run| run.contains("restart")), "{runs:?}");
    assert_eq!(fs::read_to_string(&first.file).unwrap(), text);
}

#[test]
fn an_entry_that_changed_is_loaded_anew() {
    let scratch = Scratch::new();
    scratch.stand_in("launchctl");
    let loaded = Cell::new(false);
    let fake = launchctl(&loaded);
    let env = scratch.env(&[("SHELL", "/bin/zsh")]);
    let lookup = |key: &str| env.get(key).cloned();
    let place = scratch.place(&lookup, &fake, Os::MacOs);
    register(&place, &service_entry(&place)).unwrap();
    fake.clear();
    // The person's shell is another one now.
    let env = scratch.env(&[("SHELL", "/opt/homebrew/bin/fish")]);
    let lookup = |key: &str| env.get(key).cloned();
    let place = scratch.place(&lookup, &fake, Os::MacOs);
    let changed = register(&place, &service_entry(&place)).unwrap();
    assert_eq!((changed.wrote, changed.load), (true, Load::Loaded));
    let words: Vec<String> =
        fake.runs().iter().map(|run| run.split(' ').nth(1).unwrap().to_string()).collect();
    assert_eq!(words, ["print", "bootout", "bootstrap"]);
    assert!(fs::read_to_string(&changed.file).unwrap().contains("/opt/homebrew/bin/fish"));
}

#[test]
fn an_entry_that_cannot_be_loaded_now_is_still_in_place() {
    // No `launchctl` on PATH (the real one is at a place the scratch PATH does not name).
    let scratch = Scratch::new();
    let fake = Fake::untouched();
    let env = scratch.env(&[]);
    let lookup = |key: &str| env.get(key).cloned();
    let place = scratch.place(&lookup, &fake, Os::MacOs);
    let registered = register(&place, &service_entry(&place)).unwrap();
    assert!(registered.wrote && registered.file.is_file());
    // (That the program is not there is a reason of its own kind: the command says it in
    // the person's language.)
    assert_eq!(registered.load, Load::NotLoaded(LoaderProblem::NotFound("launchctl")));
    assert_eq!(LoaderProblem::NotFound("launchctl").to_string(), "`launchctl` was not found on PATH");

    // `launchctl` refuses.
    let scratch = Scratch::new();
    scratch.stand_in("launchctl");
    let fake = Fake::new(|line, _| {
        Ok(if line.contains(" print ") {
            failed(113, "Could not find service\n")
        } else {
            failed(5, "Bootstrap failed: 5: Input/output error\n")
        })
    });
    let env = scratch.env(&[]);
    let lookup = |key: &str| env.get(key).cloned();
    let place = scratch.place(&lookup, &fake, Os::MacOs);
    let registered = register(&place, &service_entry(&place)).unwrap();
    assert!(
        matches!(&registered.load, Load::NotLoaded(LoaderProblem::Said(why)) if why.contains("Input/output error")),
        "{:?}",
        registered.load
    );
    assert!(registered.file.is_file());
}

#[test]
fn on_linux_the_entry_is_a_unit_that_is_enabled_and_started() {
    let scratch = Scratch::new();
    scratch.stand_in("systemctl");
    let fake = Fake::quiet();
    let env = scratch.env(&[("SHELL", "/bin/bash"), ("XDG_RUNTIME_DIR", "/run/user/1000")]);
    let lookup = |key: &str| env.get(key).cloned();
    let place = scratch.place(&lookup, &fake, Os::Linux);
    let file = scratch.home().join(".config").join("systemd").join("user").join("tenawa.service");
    assert_eq!(entry_name(Os::Linux, EntryKind::Service), tenawa_core::names::SYSTEMD_UNIT);

    let first = register(&place, &service_entry(&place)).unwrap();
    assert_eq!((first.file.clone(), first.wrote, first.load.clone()), (file.clone(), true, Load::Loaded));
    let text = fs::read_to_string(&file).unwrap();
    assert!(text.contains(&format!("ExecStart=\"{}\" \"serve\"\n", scratch.tenawa().display())), "{text}");
    assert_eq!(
        fake.runs(),
        [
            "systemctl --user daemon-reload",
            "systemctl --user enable tenawa.service",
            "systemctl --user restart tenawa.service"
        ]
    );
    // `systemctl --user` finds the person's session through these.
    let calls = fake.calls.borrow();
    assert_eq!(calls[0].program, scratch.bin().join("systemctl"));
    assert_eq!(calls[0].env["XDG_RUNTIME_DIR"], "/run/user/1000");
    drop(calls);
}

#[test]
fn on_linux_a_unit_systemd_cannot_take_is_said_so_and_taken_again_next_time() {
    let scratch = Scratch::new();
    scratch.stand_in("systemctl");
    let env = scratch.env(&[("SHELL", "/bin/bash")]);
    let lookup = |key: &str| env.get(key).cloned();
    // Reading the units, or enabling this one, fails: the unit is in place, but it is not
    // enabled, and nothing more is tried.
    for failing_step in ["daemon-reload", "enable"] {
        let failing = Fake::new(|line, _| {
            Ok(if line.contains(failing_step) { failed(1, "Failed to connect to bus\n") } else { said("") })
        });
        let place = scratch.place(&lookup, &failing, Os::Linux);
        let registered = register(&place, &service_entry(&place)).unwrap();
        assert!(
            matches!(&registered.load, Load::NotEnabled(LoaderProblem::Said(why)) if why.contains("Failed to connect to bus")),
            "{failing_step}: {:?}",
            registered.load
        );
        assert!(registered.file.is_file());
        assert!(!failing.runs().iter().any(|run| run.contains("start")), "{:?}", failing.runs());
    }
    // The next run (the file is as it should be already) takes it again from the start.
    let fake = Fake::quiet();
    let place = scratch.place(&lookup, &fake, Os::Linux);
    let again = register(&place, &service_entry(&place)).unwrap();
    assert_eq!((again.wrote, again.load), (false, Load::Loaded));
    assert_eq!(
        fake.runs()[..2],
        ["systemctl --user daemon-reload", "systemctl --user enable tenawa.service"]
    );
    // Enabled, but it does not start now: that is said apart.
    let not_now =
        Fake::new(|line, _| Ok(if line.contains("start") { failed(1, "Job failed\n") } else { said("") }));
    let place = scratch.place(&lookup, &not_now, Os::Linux);
    let registered = register(&place, &service_entry(&place)).unwrap();
    assert_eq!(
        registered.load,
        Load::NotStarted(LoaderProblem::Said(
            "`systemctl --user start tenawa.service` failed: Job failed".into()
        ))
    );
    assert_eq!(
        enable_commands(EntryKind::Service),
        ["systemctl --user daemon-reload", "systemctl --user enable --now tenawa.service"]
    );
}

#[test]
fn unregistering_unloads_and_deletes_exactly_the_entry_that_was_written() {
    // macOS.
    let scratch = Scratch::new();
    scratch.stand_in("launchctl");
    let loaded = Cell::new(false);
    let fake = launchctl(&loaded);
    let env = scratch.env(&[]);
    let lookup = |key: &str| env.get(key).cloned();
    let place = scratch.place(&lookup, &fake, Os::MacOs);
    // (tenawa's own data folder is there already, as after `Store::open`.)
    fs::create_dir_all(scratch.dirs().data).unwrap();
    let before = support::tree(&scratch.home());
    let file = register(&place, &service_entry(&place)).unwrap().file;
    // The person has an entry of their own next to it.
    let own = file.with_file_name("com.example.own.plist");
    fs::write(&own, "<plist/>").unwrap();
    fake.clear();

    let gone = unregister(&place, EntryKind::Service).unwrap();
    assert_eq!((gone.file.clone(), gone.existed, gone.unloaded), (file.clone(), true, true));
    assert_eq!(
        fake.runs(),
        [
            format!("launchctl print gui/{UID}/tenawa.service"),
            format!("launchctl bootout gui/{UID}/tenawa.service")
        ]
    );
    assert!(!file.exists() && !loaded.get());
    assert_eq!(fs::read_to_string(&own).unwrap(), "<plist/>", "the person's own entry stays");
    // With the person's entry gone too, the folders setup made are gone, and the home is as it was.
    fs::remove_file(&own).unwrap();
    register(&place, &service_entry(&place)).unwrap();
    unregister(&place, EntryKind::Service).unwrap();
    assert_eq!(support::tree(&scratch.home()), before);

    // Linux.
    let scratch = Scratch::new();
    scratch.stand_in("systemctl");
    let fake = Fake::quiet();
    let env = scratch.env(&[]);
    let lookup = |key: &str| env.get(key).cloned();
    let place = scratch.place(&lookup, &fake, Os::Linux);
    fs::create_dir_all(scratch.dirs().data).unwrap();
    let before = support::tree(&scratch.home());
    let file = register(&place, &service_entry(&place)).unwrap().file;
    fake.clear();
    let gone = unregister(&place, EntryKind::Service).unwrap();
    assert_eq!((gone.existed, gone.unloaded), (true, true));
    assert_eq!(
        fake.runs(),
        ["systemctl --user disable --now tenawa.service", "systemctl --user daemon-reload"]
    );
    assert!(!file.exists());
    assert_eq!(support::tree(&scratch.home()), before);
}

#[test]
fn a_folder_that_was_there_before_stays_when_the_entry_goes() {
    for (os, loader) in [(Os::MacOs, "launchctl"), (Os::Linux, "systemctl")] {
        let scratch = Scratch::new();
        scratch.stand_in(loader);
        let fake = Fake::quiet();
        let env = scratch.env(&[]);
        let lookup = |key: &str| env.get(key).cloned();
        let place = scratch.place(&lookup, &fake, os);
        // The folder of the entries is there already, empty.
        let folder = entry_file(&place, EntryKind::Service).parent().unwrap().to_path_buf();
        fs::create_dir_all(&folder).unwrap();
        let before = support::tree(&scratch.home());
        register(&place, &service_entry(&place)).unwrap();
        unregister(&place, EntryKind::Service).unwrap();
        // The entry is gone; the person's folder, empty as it is, is not.
        assert!(folder.is_dir());
        assert_eq!(support::tree(&scratch.home()), before);
    }
}

/// A service manager that says whether the entry is loaded and takes the
/// order to unload it: `launchctl print` / `bootout`, `systemctl
/// is-active` / `stop` / `disable`. With `refuses` it does not unload.
fn manager<'a>(loaded: &'a Cell<bool>, refuses: &'a Cell<bool>) -> Fake<'a> {
    Fake::new(move |line, _| {
        let asks = line.contains(" print ") || line.contains(" is-active ");
        let unloads = line.contains(" bootout ") || line.contains(" stop ") || line.contains(" disable ");
        Ok(if asks && loaded.get() {
            said("")
        } else if asks {
            failed(3, "Could not find service\n")
        } else if unloads && refuses.get() {
            failed(5, "Operation not permitted while it is busy\n")
        } else {
            if unloads {
                loaded.set(false);
            }
            said("")
        })
    })
}

#[test]
fn with_no_entry_file_and_nothing_loaded_nothing_is_changed() {
    for os in [Os::MacOs, Os::Linux] {
        let scratch = Scratch::new();
        scratch.stand_in("launchctl");
        scratch.stand_in("systemctl");
        let (loaded, refuses) = (Cell::new(false), Cell::new(false));
        let fake = manager(&loaded, &refuses);
        let env = scratch.env(&[]);
        let lookup = |key: &str| env.get(key).cloned();
        let place = scratch.place(&lookup, &fake, os);
        // An entry of the person's own, under another name, where tenawa's would be.
        let own = entry_file(&place, EntryKind::Service).with_file_name("com.example.own");
        fs::create_dir_all(own.parent().unwrap()).unwrap();
        fs::write(&own, "the person's own entry").unwrap();
        let before = support::tree(&scratch.home());
        let gone = unregister(&place, EntryKind::Service).unwrap();
        assert_eq!((gone.existed, gone.unloaded), (false, false), "{os:?}");
        // Nothing was told to unload, to stop or to read its entries again.
        let changes = ["bootout", "bootstrap", "stop", "disable", "daemon-reload"];
        let runs = fake.runs();
        assert!(!runs.iter().any(|run| changes.iter().any(|word| run.contains(word))), "{os:?}: {runs:?}");
        assert_eq!(support::tree(&scratch.home()), before);

        // Nobody to ask (no service manager on PATH) and no file: nothing of tenawa's is to
        // be seen, and nothing is run.
        let bare = Scratch::new();
        let untouched = Fake::untouched();
        let env = bare.env(&[]);
        let lookup = |key: &str| env.get(key).cloned();
        let gone = unregister(&bare.place(&lookup, &untouched, os), EntryKind::Service).unwrap();
        assert_eq!((gone.existed, gone.unloaded), (false, false), "{os:?}");
    }
}

#[test]
fn an_entry_that_is_still_loaded_is_unloaded_although_its_file_is_gone() {
    for (os, runs) in [
        (
            Os::MacOs,
            [
                format!("launchctl print gui/{UID}/tenawa.service"),
                format!("launchctl bootout gui/{UID}/tenawa.service"),
            ],
        ),
        (
            Os::Linux,
            [
                "systemctl --user is-active --quiet tenawa.service".to_string(),
                "systemctl --user stop tenawa.service".to_string(),
            ],
        ),
    ] {
        let scratch = Scratch::new();
        scratch.stand_in("launchctl");
        scratch.stand_in("systemctl");
        let (loaded, refuses) = (Cell::new(false), Cell::new(false));
        let fake = manager(&loaded, &refuses);
        let env = scratch.env(&[]);
        let lookup = |key: &str| env.get(key).cloned();
        let place = scratch.place(&lookup, &fake, os);
        // Registered and running; then somebody deleted the entry's file by hand.
        let file = register(&place, &service_entry(&place)).unwrap().file;
        fs::remove_file(&file).unwrap();
        loaded.set(true);
        fake.clear();

        let gone = unregister(&place, EntryKind::Service).unwrap();
        assert_eq!((gone.existed, gone.unloaded), (false, true), "{os:?}");
        assert_eq!(fake.runs(), runs, "{os:?}");
        assert!(!loaded.get(), "{os:?}");

        // Linux: a unit that does not stop is said, and tried again by the next call. (macOS:
        // the same order as for an entry whose file is there; see the test of that.)
        if os == Os::Linux {
            loaded.set(true);
            refuses.set(true);
            let left = unregister(&place, EntryKind::Service).unwrap_err();
            assert!(matches!(left, AutoStartError::NotUnloaded { .. }), "{left:?}");
            assert!(loaded.get());
        }
    }
}

#[test]
fn an_entry_that_cannot_be_unloaded_is_left_as_it_is_and_tried_again() {
    for os in [Os::MacOs, Os::Linux] {
        let scratch = Scratch::new();
        scratch.stand_in("launchctl");
        scratch.stand_in("systemctl");
        let (loaded, refuses) = (Cell::new(false), Cell::new(false));
        let fake = manager(&loaded, &refuses);
        let env = scratch.env(&[]);
        let lookup = |key: &str| env.get(key).cloned();
        let place = scratch.place(&lookup, &fake, os);
        let file = register(&place, &service_entry(&place)).unwrap().file;
        loaded.set(true);
        let before = support::tree(&scratch.home());
        fake.clear();

        // The service manager does not unload it: nothing is changed.
        refuses.set(true);
        let left = unregister(&place, EntryKind::Service).unwrap_err();
        assert!(
            matches!(&left, AutoStartError::NotUnloaded { entry, problem: LoaderProblem::Said(problem) }
                if *entry == entry_name(os, EntryKind::Service) && problem.contains("while it is busy")),
            "{os:?}: {left:?}"
        );
        assert!(left.to_string().contains("was left as it is"), "{left}");
        assert!(loaded.get() && file.is_file(), "{os:?}");
        assert_eq!(support::tree(&scratch.home()), before, "{os:?}: the file and its folders are there");
        // (Linux: systemd was not told to read its units again either.)
        assert!(!fake.runs().iter().any(|run| run.contains("daemon-reload")), "{:?}", fake.runs());

        // The next call tries again, and now the entry goes.
        refuses.set(false);
        let gone = unregister(&place, EntryKind::Service).unwrap();
        assert_eq!((gone.existed, gone.unloaded), (true, true), "{os:?}");
        assert!(!loaded.get() && !file.exists(), "{os:?}");
    }

    // An entry that is not loaded any more has nothing to unload: its file goes.
    let scratch = Scratch::new();
    scratch.stand_in("launchctl");
    let loaded = Cell::new(false);
    let fake = launchctl(&loaded);
    let env = scratch.env(&[]);
    let lookup = |key: &str| env.get(key).cloned();
    let place = scratch.place(&lookup, &fake, Os::MacOs);
    let file = register(&place, &service_entry(&place)).unwrap().file;
    loaded.set(false);
    fake.clear();
    let gone = unregister(&place, EntryKind::Service).unwrap();
    assert_eq!((gone.existed, gone.unloaded), (true, false));
    assert_eq!(fake.runs(), [format!("launchctl print gui/{UID}/tenawa.service")]);
    assert!(!file.exists());
}

/// What the setup record of the scratch computer holds.
fn record_of(scratch: &Scratch) -> String {
    fs::read_to_string(scratch.dirs().data.join("setup-made")).unwrap_or_default()
}

#[test]
fn on_macos_an_entry_file_is_a_standing_order_that_stays_when_nobody_can_be_asked() {
    // Registered where nothing could load it (no `launchctl` on PATH). launchd loads an agent
    // file at the next login whatever setup managed to do: that it was never loaded is nothing
    // tenawa can know, so with nobody to ask it stays, file and all.
    let scratch = Scratch::new();
    let untouched = Fake::untouched();
    let env = scratch.env(&[]);
    let lookup = |key: &str| env.get(key).cloned();
    let place = scratch.place(&lookup, &untouched, Os::MacOs);
    let registered = register(&place, &service_entry(&place)).unwrap();
    assert_eq!(registered.load, Load::NotLoaded(LoaderProblem::NotFound("launchctl")));
    assert!(!record_of(&scratch).contains("loaded\t"), "{}", record_of(&scratch));
    let with_entry = support::tree(&scratch.home());
    let left = unregister(&place, EntryKind::Service).unwrap_err();
    assert!(
        matches!(&left, AutoStartError::NotUnloaded { entry, problem: LoaderProblem::NotFound("launchctl") }
            if entry == "tenawa.service"),
        "{left:?}"
    );
    assert_eq!(support::tree(&scratch.home()), with_entry, "nothing was changed");
    // The same for the tunnel's entry.
    let tunnel =
        Entry { kind: EntryKind::Tunnel, ..entry(&["/opt/bin/cloudflared", "tunnel", "run"], &[], None) };
    let made = register(&place, &tunnel).unwrap();
    assert_eq!(made.load, Load::NotLoaded(LoaderProblem::NotFound("launchctl")));
    let left = unregister(&place, EntryKind::Tunnel).unwrap_err();
    assert!(matches!(left, AutoStartError::NotUnloaded { .. }) && made.file.is_file(), "{left:?}");
    // Taken away by hand, as the command's by-hand lines say (the file alone, where
    // `launchctl` cannot be run): nothing is left to take away, and that is no failure.
    fs::remove_file(&registered.file).unwrap();
    let gone = unregister(&place, EntryKind::Service).unwrap();
    assert_eq!((gone.existed, gone.unloaded, gone.never_loaded), (false, false, false));

    // Loaded by setup, and now nobody can be asked: it stays as well.
    let scratch = Scratch::new();
    scratch.stand_in("launchctl");
    let loaded = Cell::new(false);
    let fake = launchctl(&loaded);
    let env = scratch.env(&[]);
    let lookup = |key: &str| env.get(key).cloned();
    let place = scratch.place(&lookup, &fake, Os::MacOs);
    let registered = register(&place, &service_entry(&place)).unwrap();
    assert_eq!(registered.load, Load::Loaded);
    fs::remove_file(scratch.bin().join("launchctl")).unwrap();
    let left = unregister(&place, EntryKind::Service).unwrap_err();
    assert!(
        matches!(&left, AutoStartError::NotUnloaded { problem: LoaderProblem::NotFound("launchctl"), .. }),
        "{left:?}"
    );
    assert!(registered.file.is_file() && loaded.get());
    // `launchctl` is back: the entry is unloaded, and its file goes.
    scratch.stand_in("launchctl");
    let gone = unregister(&place, EntryKind::Service).unwrap();
    assert_eq!((gone.existed, gone.unloaded, gone.never_loaded), (true, true, false));
    assert!(!registered.file.exists() && !loaded.get());
}

#[test]
fn on_linux_where_systemd_cannot_be_told_a_unit_goes_only_when_setup_never_enabled_it() {
    // Registered where nothing could enable it (no `systemctl` on PATH): never enabled. A
    // unit file alone starts nothing, so its file goes, and that is a success.
    let scratch = Scratch::new();
    let untouched = Fake::untouched();
    let env = scratch.env(&[]);
    let lookup = |key: &str| env.get(key).cloned();
    let place = scratch.place(&lookup, &untouched, Os::Linux);
    fs::create_dir_all(scratch.dirs().data).unwrap();
    let before = support::tree(&scratch.home());
    let registered = register(&place, &service_entry(&place)).unwrap();
    assert_eq!(registered.load, Load::NotEnabled(LoaderProblem::NotFound("systemctl")));
    assert!(!record_of(&scratch).contains("loaded\t"), "{}", record_of(&scratch));
    let gone = unregister(&place, EntryKind::Service).unwrap();
    assert_eq!((gone.existed, gone.unloaded, gone.never_loaded), (true, false, true));
    assert_eq!(support::tree(&scratch.home()), before, "the file and its folders are gone");

    // Enabled by setup, and now systemd cannot be told: it starts at the next login, and
    // may be running, so it stays.
    let scratch = Scratch::new();
    scratch.stand_in("systemctl");
    let (loaded, refuses) = (Cell::new(false), Cell::new(false));
    let fake = manager(&loaded, &refuses);
    let env = scratch.env(&[]);
    let lookup = |key: &str| env.get(key).cloned();
    let place = scratch.place(&lookup, &fake, Os::Linux);
    let registered = register(&place, &service_entry(&place)).unwrap();
    assert_eq!(registered.load, Load::Loaded);
    assert!(record_of(&scratch).contains("loaded\tservice\n"), "{}", record_of(&scratch));
    loaded.set(true);
    fs::remove_file(scratch.bin().join("systemctl")).unwrap();
    let left = unregister(&place, EntryKind::Service).unwrap_err();
    assert!(
        matches!(&left, AutoStartError::NotUnloaded { entry, problem: LoaderProblem::NotFound("systemctl") }
            if entry == "tenawa.service"),
        "{left:?}"
    );
    assert!(registered.file.is_file());
    // What is known of the service's entry says nothing about the tunnel's: registered
    // now, with nobody to enable it, the tunnel's was never enabled, and its file goes.
    let tunnel =
        Entry { kind: EntryKind::Tunnel, ..entry(&["/opt/bin/cloudflared", "tunnel", "run"], &[], None) };
    let made = register(&place, &tunnel).unwrap();
    assert_eq!(made.load, Load::NotEnabled(LoaderProblem::NotFound("systemctl")));
    let gone = unregister(&place, EntryKind::Tunnel).unwrap();
    assert!(gone.never_loaded && !made.file.exists(), "the tunnel's entry was never enabled");
    assert!(registered.file.is_file(), "and the service's entry stays");
    // `systemctl` is back: the unit is disabled, and no longer known as enabled.
    scratch.stand_in("systemctl");
    let gone = unregister(&place, EntryKind::Service).unwrap();
    assert_eq!((gone.existed, gone.unloaded, gone.never_loaded), (true, true, false));
    assert!(!record_of(&scratch).contains("loaded\t"), "{}", record_of(&scratch));
    fs::remove_file(scratch.bin().join("systemctl")).unwrap();
    register(&place, &service_entry(&place)).unwrap();
    let gone = unregister(&place, EntryKind::Service).unwrap();
    assert!(gone.never_loaded && !registered.file.exists(), "what was disabled is not `loaded` any more");

    // Linux without a user systemd (a container): `systemctl` is there and cannot reach it.
    let scratch = Scratch::new();
    scratch.stand_in("systemctl");
    let no_bus = Fake::new(|_, _| Ok(failed(1, "Failed to connect to bus\n")));
    let env = scratch.env(&[]);
    let lookup = |key: &str| env.get(key).cloned();
    let place = scratch.place(&lookup, &no_bus, Os::Linux);
    let registered = register(&place, &service_entry(&place)).unwrap();
    assert!(matches!(registered.load, Load::NotEnabled(LoaderProblem::Said(_))));
    let gone = unregister(&place, EntryKind::Service).unwrap();
    assert!(gone.never_loaded && !registered.file.exists());

    // A unit that was enabled, though it did not start, counts as enabled: it starts at the
    // next login, so it stays until systemd can be told.
    let scratch = Scratch::new();
    scratch.stand_in("systemctl");
    let enabled_only = Fake::new(|line, _| {
        Ok(if line.contains("start") || line.contains("disable") {
            failed(1, "Job failed\n")
        } else {
            said("")
        })
    });
    let env = scratch.env(&[]);
    let lookup = |key: &str| env.get(key).cloned();
    let place = scratch.place(&lookup, &enabled_only, Os::Linux);
    let registered = register(&place, &service_entry(&place)).unwrap();
    assert!(matches!(registered.load, Load::NotStarted(_)));
    let left = unregister(&place, EntryKind::Service).unwrap_err();
    assert!(matches!(left, AutoStartError::NotUnloaded { .. }), "{left:?}");
    assert!(registered.file.is_file());
}

/// Linux with no `systemctl` on PATH: the service's unit is registered (so
/// setup never enabled it), `arrange` changes the user unit folder as
/// somebody else would have, and the unit is unregistered. The answer is
/// whether the unit's file went, without asking (`Ok`), or stayed (`Err`).
fn never_enabled_unit_goes(arrange: impl FnOnce(&Path), tidy: impl FnOnce(&Path)) -> bool {
    let scratch = Scratch::new();
    let untouched = Fake::untouched();
    let env = scratch.env(&[]);
    let lookup = |key: &str| env.get(key).cloned();
    let place = scratch.place(&lookup, &untouched, Os::Linux);
    let registered = register(&place, &service_entry(&place)).unwrap();
    assert_eq!(registered.load, Load::NotEnabled(LoaderProblem::NotFound("systemctl")));
    let folder = registered.file.parent().unwrap();
    arrange(folder);
    let outcome = unregister(&place, EntryKind::Service);
    // (So that the scratch folder can be looked at, and deleted.)
    tidy(folder);
    match outcome {
        Ok(gone) => {
            assert_eq!((gone.existed, gone.unloaded, gone.never_loaded), (true, false, true));
            assert!(!registered.file.exists());
            true
        }
        Err(left) => {
            assert!(
                matches!(&left, AutoStartError::NotUnloaded { entry, problem: LoaderProblem::NotFound("systemctl") }
                    if entry == "tenawa.service"),
                "{left:?}"
            );
            assert!(registered.file.is_file(), "the unit's file stays");
            false
        }
    }
}

#[test]
fn on_linux_a_unit_that_something_enables_now_stays_although_setup_never_enabled_it() {
    let nothing = |_: &Path| {};
    let link = |folder: &Path, wants: &str, unit: &str| {
        fs::create_dir_all(folder.join(wants)).unwrap();
        std::os::unix::fs::symlink(folder.join(unit), folder.join(wants).join(unit)).unwrap();
    };
    // Nothing enables it: it goes.
    assert!(never_enabled_unit_goes(nothing, nothing));
    // Somebody enabled it by hand (as setup's own FAILED sentence advises, with
    // `systemctl --user enable --now`): systemd left a link to it in a `.wants` folder. It
    // starts at the next login, and may be running: it stays.
    assert!(!never_enabled_unit_goes(
        |folder| link(folder, "default.target.wants", "tenawa.service"),
        nothing
    ));
    // The same for a `.requires` folder, and for an entry there that is no link.
    assert!(!never_enabled_unit_goes(
        |folder| {
            fs::create_dir_all(folder.join("graphical-session.target.requires")).unwrap();
            fs::write(folder.join("graphical-session.target.requires").join("tenawa.service"), "").unwrap();
        },
        nothing
    ));

    // What enables another unit says nothing about this one.
    assert!(never_enabled_unit_goes(|folder| link(folder, "default.target.wants", "other.service"), nothing));
    // A folder of another kind that holds something of the unit's name enables nothing.
    assert!(never_enabled_unit_goes(|folder| link(folder, "backup", "tenawa.service"), nothing));
    assert!(never_enabled_unit_goes(|folder| link(folder, "tenawa.service.d", "tenawa.service"), nothing));
    // Nor does a file that is merely named like such a folder.
    assert!(never_enabled_unit_goes(|folder| fs::write(folder.join("stray.wants"), "").unwrap(), nothing));

    // What cannot be looked at: that nothing enables the unit is not known, so it stays.
    let mode = |path: &Path, mode: u32| {
        fs::set_permissions(path, std::os::unix::fs::PermissionsExt::from_mode(mode)).unwrap();
    };
    // (The user unit folder cannot be listed; the unit's file in it can still be seen.)
    assert!(!never_enabled_unit_goes(|folder| mode(folder, 0o300), |folder| mode(folder, 0o700)));
    // (A `.wants` folder that cannot be entered.)
    assert!(!never_enabled_unit_goes(
        |folder| {
            fs::create_dir_all(folder.join("default.target.wants")).unwrap();
            mode(&folder.join("default.target.wants"), 0o000);
        },
        |folder| mode(&folder.join("default.target.wants"), 0o700)
    ));
}

#[test]
fn with_nobody_to_ask_and_the_entry_file_gone_nothing_is_left_to_take_away() {
    for (os, manager_program) in [(Os::MacOs, "launchctl"), (Os::Linux, "systemctl")] {
        // Registered and loaded by setup.
        let scratch = Scratch::new();
        scratch.stand_in(manager_program);
        let (loaded, refuses) = (Cell::new(false), Cell::new(false));
        let fake = manager(&loaded, &refuses);
        let env = scratch.env(&[]);
        let lookup = |key: &str| env.get(key).cloned();
        let place = scratch.place(&lookup, &fake, os);
        let registered = register(&place, &service_entry(&place)).unwrap();
        assert_eq!(registered.load, Load::Loaded, "{os:?}");
        assert!(record_of(&scratch).contains("loaded\tservice\n"), "{os:?}: {}", record_of(&scratch));
        // Then the service manager's program went from PATH, and somebody deleted the entry's
        // file (as the by-hand lines say): nobody to ask, and nothing of tenawa's to be seen.
        fs::remove_file(scratch.bin().join(manager_program)).unwrap();
        fs::remove_file(&registered.file).unwrap();
        fake.clear();
        let gone = unregister(&place, EntryKind::Service).unwrap();
        assert_eq!((gone.existed, gone.unloaded, gone.never_loaded), (false, false, false), "{os:?}");
        assert_eq!(fake.runs(), Vec::<String>::new(), "{os:?}");
        // The entry is no longer known as loaded.
        assert!(!record_of(&scratch).contains("loaded"), "{os:?}: {}", record_of(&scratch));
    }
}

#[test]
fn the_folders_setup_made_go_also_when_the_entry_file_was_removed_by_hand() {
    for (os, manager_program) in [(Os::MacOs, "launchctl"), (Os::Linux, "systemctl")] {
        // Registered where setup had to make the entry's folders. Then the entry's file is
        // removed by hand, as the command's by-hand lines say; with the service manager
        // there (it says that nothing is loaded), and with nobody to ask.
        for nobody_to_ask in [false, true] {
            let scratch = Scratch::new();
            scratch.stand_in(manager_program);
            let (loaded, refuses) = (Cell::new(false), Cell::new(false));
            let fake = manager(&loaded, &refuses);
            let env = scratch.env(&[]);
            let lookup = |key: &str| env.get(key).cloned();
            let place = scratch.place(&lookup, &fake, os);
            fs::create_dir_all(scratch.dirs().data).unwrap();
            let before = support::tree(&scratch.home());
            let registered = register(&place, &service_entry(&place)).unwrap();
            let folder = registered.file.parent().unwrap().to_path_buf();
            let on_record = format!("made\t{}\n", folder.display());
            assert!(record_of(&scratch).contains(&on_record), "{os:?}: {}", record_of(&scratch));
            fs::remove_file(&registered.file).unwrap();
            if nobody_to_ask {
                fs::remove_file(scratch.bin().join(manager_program)).unwrap();
            }
            let gone = unregister(&place, EntryKind::Service).unwrap();
            assert_eq!((gone.existed, gone.unloaded, gone.never_loaded), (false, false, false), "{os:?}");
            // The folders setup had made for the entry are gone too, and off the record:
            // the home is what it was before setup.
            assert_eq!(support::tree(&scratch.home()), before, "{os:?}, nobody to ask: {nobody_to_ask}");
            assert!(!record_of(&scratch).contains("made\t"), "{os:?}: {}", record_of(&scratch));
        }

        // Only what the record names as made by setup, and only when it is empty.
        let scratch = Scratch::new();
        let untouched = Fake::untouched();
        let env = scratch.env(&[]);
        let lookup = |key: &str| env.get(key).cloned();
        let place = scratch.place(&lookup, &untouched, os);
        fs::create_dir_all(scratch.dirs().data).unwrap();
        // The folder above the entries' folder was there before setup.
        let folder = entry_file(&place, EntryKind::Service).parent().unwrap().to_path_buf();
        let above = folder.parent().unwrap().to_path_buf();
        fs::create_dir_all(&above).unwrap();
        let before = support::tree(&scratch.home());
        let registered = register(&place, &service_entry(&place)).unwrap();
        fs::remove_file(&registered.file).unwrap();
        // The person keeps an entry of their own in the folder setup made: it stays, and
        // stays on record as setup's.
        let own = folder.join("com.example.own");
        fs::write(&own, "the person's own entry").unwrap();
        unregister(&place, EntryKind::Service).unwrap();
        assert_eq!(fs::read_to_string(&own).unwrap(), "the person's own entry", "{os:?}");
        assert!(record_of(&scratch).contains(&format!("made\t{}\n", folder.display())), "{os:?}");
        // Once it is empty it goes; the folder that was there before stays, empty as it is.
        fs::remove_file(&own).unwrap();
        unregister(&place, EntryKind::Service).unwrap();
        assert!(!folder.exists() && above.is_dir(), "{os:?}");
        assert_eq!(support::tree(&scratch.home()), before, "{os:?}");
    }
}

#[test]
fn on_linux_the_unit_is_in_the_home_whatever_the_environment_of_the_command_says() {
    let scratch = Scratch::new();
    let untouched = Fake::untouched();
    let unit = |env: &BTreeMap<String, String>, os: Os, kind: EntryKind| {
        let lookup = |key: &str| env.get(key).cloned();
        entry_file(&scratch.place(&lookup, &untouched, os), kind)
    };
    let in_home = scratch.home().join(".config").join("systemd").join("user");
    // The user's systemd is started at login, not from a shell: what a shell exports is not
    // in its environment. So the place does not follow `XDG_CONFIG_HOME`, and two commands
    // run from two kinds of shell name the same file.
    let elsewhere = scratch.root().join("xdg config");
    let values = ["", "config", "./config", "~/config", elsewhere.to_str().unwrap()];
    let mut envs = vec![scratch.env(&[])];
    envs.extend(values.iter().map(|value| scratch.env(&[("XDG_CONFIG_HOME", value)])));
    for env in &envs {
        let said = env.get("XDG_CONFIG_HOME");
        assert_eq!(unit(env, Os::Linux, EntryKind::Service), in_home.join("tenawa.service"), "{said:?}");
        assert_eq!(
            unit(env, Os::Linux, EntryKind::Tunnel),
            in_home.join("tenawa-tunnel.service"),
            "{said:?}"
        );
        assert_eq!(
            unit(env, Os::MacOs, EntryKind::Service),
            scratch.home().join("Library").join("LaunchAgents").join("tenawa.service.plist"),
            "{said:?}"
        );
    }

    // With the variable set to a full path: the unit is written into the home and nothing
    // is made in the folder the variable names; the by-hand line names the file in the home.
    let env = scratch.env(&[("XDG_CONFIG_HOME", elsewhere.to_str().unwrap())]);
    let lookup = |key: &str| env.get(key).cloned();
    let place = scratch.place(&lookup, &untouched, Os::Linux);
    fs::create_dir_all(scratch.dirs().data).unwrap();
    let registered = register(&place, &service_entry(&place)).unwrap();
    assert_eq!(registered.file, in_home.join("tenawa.service"));
    assert!(registered.file.is_file() && !elsewhere.exists());
    // (The entry carries `XDG_CONFIG_HOME`, so the service finds tenawa's folders as setup did.)
    let text = fs::read_to_string(&registered.file).unwrap();
    assert!(text.contains(&format!("Environment=\"XDG_CONFIG_HOME={}\"\n", elsewhere.display())), "{text}");
    assert_eq!(
        undo_commands(&place, EntryKind::Service),
        [
            "systemctl --user disable --now tenawa.service".to_string(),
            "rm ~/.config/systemd/user/tenawa.service".to_string()
        ]
    );
    // A command run without the variable finds the same unit, and takes it away.
    let plain = scratch.env(&[]);
    let lookup = |key: &str| plain.get(key).cloned();
    let place = scratch.place(&lookup, &untouched, Os::Linux);
    let gone = unregister(&place, EntryKind::Service).unwrap();
    assert_eq!((gone.file.clone(), gone.existed), (in_home.join("tenawa.service"), true));
    assert!(!registered.file.exists());
}

#[test]
fn the_tunnel_has_an_entry_of_its_own_name_and_the_undo_is_spelled_out() {
    assert_eq!(entry_name(Os::MacOs, EntryKind::Tunnel), "tenawa.tunnel");
    assert_eq!(entry_name(Os::Linux, EntryKind::Tunnel), "tenawa-tunnel.service");
    let scratch = Scratch::new();
    let fake = Fake::untouched();
    let env = scratch.env(&[]);
    let lookup = |key: &str| env.get(key).cloned();
    let mac = scratch.place(&lookup, &fake, Os::MacOs);
    assert_eq!(
        undo_commands(&mac, EntryKind::Service),
        [
            format!("launchctl bootout gui/{UID}/tenawa.service"),
            "rm ~/Library/LaunchAgents/tenawa.service.plist".to_string()
        ]
    );
    let linux = scratch.place(&lookup, &fake, Os::Linux);
    assert_eq!(
        undo_commands(&linux, EntryKind::Service),
        ["systemctl --user disable --now tenawa.service", "rm ~/.config/systemd/user/tenawa.service"]
    );
}

#[test]
fn the_program_of_a_service_file_is_read_back_out_of_what_the_writer_writes_and_only_out_of_that() {
    // Every character the two writers treat specially, in a full path.
    for program in [
        "/opt/tenawa/bin/tenawa",
        "/h/.npm-global/lib/node_modules/tenawa-linux-x64/bin/tenawa",
        "/h/a b/c&d<e>\"f\\g%h$i'j/tenawa",
        "/h/&amp;lt;/tenawa",
        "/h/\" \"serve/tenawa",
    ] {
        for os in [Os::MacOs, Os::Linux] {
            let text = entry_text(
                os,
                &entry(
                    &[program, "serve"],
                    &[("SHELL", "/bin/zsh")],
                    Some("/h/.local/share/tenawa/service.log"),
                ),
            )
            .unwrap();
            assert_eq!(service_program_in(os, &text), Some(PathBuf::from(program)), "{os:?} {program}");
        }
    }
    let text = |os, argv: &[&str], kind| {
        let mut made = entry(argv, &[], None);
        made.kind = kind;
        entry_text(os, &made).unwrap()
    };
    for os in [Os::MacOs, Os::Linux] {
        // Another kind of entry, another command, a path that is not a full path: no guess.
        assert_eq!(
            service_program_in(os, &text(os, &["/p/tenawa", "serve"], EntryKind::Tunnel)),
            None,
            "{os:?}"
        );
        assert_eq!(service_program_in(os, &text(os, &["/p/tenawa", "serve", "x"], EntryKind::Service)), None);
        assert_eq!(service_program_in(os, &text(os, &["/p/tenawa", "setup"], EntryKind::Service)), None);
        assert_eq!(service_program_in(os, &text(os, &["tenawa", "serve"], EntryKind::Service)), None);
        assert_eq!(service_program_in(os, &text(os, &["/p/tenawa"], EntryKind::Service)), None);
        assert_eq!(service_program_in(os, ""), None);
        assert_eq!(service_program_in(os, "not an entry file\n"), None);
    }
    // A text that a person changed so that the writer could not have made it.
    let plist = text(Os::MacOs, &["/p/tenawa", "serve"], EntryKind::Service);
    assert_eq!(service_program_in(Os::MacOs, &plist.replace("/p/tenawa", "/p/&tenawa")), None);
    let unit = text(Os::Linux, &["/p/tenawa", "serve"], EntryKind::Service);
    assert_eq!(service_program_in(Os::Linux, &unit.replace("/p/tenawa", "/p/\\tenawa")), None);
    assert_eq!(service_program_in(Os::Linux, &unit.replace("/p/tenawa", "/p/%tenawa")), None);
    // Windows has no file of this kind.
    assert_eq!(service_program_in(Os::Windows, &unit), None);
}

#[test]
fn the_program_a_registered_service_runs_is_told_only_when_setup_recorded_the_registration() {
    for os in [Os::MacOs, Os::Linux] {
        // (Leaked, so that the two stand-ins have one lifetime: a test.)
        let loaded: &'static Cell<bool> = Box::leak(Box::new(Cell::new(false)));
        let scratch = Scratch::new();
        scratch.stand_in(if os == Os::MacOs { "launchctl" } else { "systemctl" });
        let mac = launchctl(loaded);
        let linux = Fake::quiet();
        let fake = if os == Os::MacOs { &mac } else { &linux };
        let env = scratch.env(&[("SHELL", "/bin/zsh")]);
        let lookup = |key: &str| env.get(key).cloned();
        let place = scratch.place(&lookup, fake, os);
        // Nothing registered yet: nothing is told.
        assert_eq!(registered_service_program(&place), None, "{os:?}");
        let registered = register(&place, &service_entry(&place)).unwrap();
        assert_eq!(registered.load, Load::Loaded);
        assert_eq!(registered_service_program(&place), Some(scratch.tenawa()), "{os:?}");
        // The file is gone, or is not the one setup writes: nothing is told.
        let text = fs::read_to_string(&registered.file).unwrap();
        fs::write(&registered.file, text.replace("serve", "run")).unwrap();
        assert_eq!(registered_service_program(&place), None, "{os:?}");
        fs::remove_file(&registered.file).unwrap();
        assert_eq!(registered_service_program(&place), None, "{os:?}");
        // Nothing was written by the asking.
        assert!(!registered.file.exists());
    }
}

#[test]
fn a_registration_setup_could_not_load_is_not_one_the_record_says_setup_made() {
    // The file is there, but nothing says that setup registered the service: no `loaded` in the record.
    let scratch = Scratch::new();
    let fake = Fake::untouched();
    let env = scratch.env(&[]);
    let lookup = |key: &str| env.get(key).cloned();
    let place = scratch.place(&lookup, &fake, Os::MacOs);
    let registered = register(&place, &service_entry(&place)).unwrap();
    assert!(matches!(registered.load, Load::NotLoaded(_)));
    assert!(registered.file.is_file());
    assert_eq!(registered_service_program(&place), None);
}
