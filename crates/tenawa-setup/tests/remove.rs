#![cfg(unix)]
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
//! Deleting tenawa's own files in a scratch home, and never the engine or
//! the person's files.

mod support;

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use support::{Fake, Scratch, write_program};
use tenawa_core::names::Dirs;
use tenawa_setup::made::create_own_folders;
use tenawa_setup::remove::engine_paths;
use tenawa_setup::{Os, PurgeError, purge};
use tenawa_store::{Kept, Others, Purged};

/// Put an engine into the scratch home, the way a real one sits there:
/// its program, and its own folders next to tenawa's.
fn engine_in(scratch: &Scratch) -> Vec<PathBuf> {
    let home = scratch.home();
    let files = vec![
        home.join(".local").join("bin").join("herdr-core"),
        home.join(".config").join("herdr-core").join("config.toml"),
        home.join(".local").join("state").join("herdr-core").join("default").join("state.json"),
        home.join(".local").join("share").join("herdr-core").join("templates.json"),
    ];
    for file in &files {
        write_program(file, "the engine's own\n");
    }
    std::os::unix::fs::symlink("herdr-core", home.join(".local").join("bin").join("hc")).unwrap();
    files
}

/// Fill tenawa's folders with what tenawa and the person keep there.
fn tenawa_files(dirs: &Dirs) {
    for (file, text) in [
        (dirs.config.join("settings.toml"), "language = \"ko\"\n"),
        (dirs.config.join("agents").join("mine.toml"), "program = \"my-agent\"\n"),
        (dirs.data.join("connections.json"), "[]\n"),
        (dirs.data.join("history.jsonl"), ""),
        (dirs.data.join("service.lock"), ""),
        (dirs.data.join("service.log"), "started\n"),
    ] {
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        fs::write(file, text).unwrap();
    }
}

/// What the service keeps in the data folder, and the agents folder.
fn others() -> Others<'static> {
    Others {
        data_files: &["service.lock"],
        data_folders: &[],
        config_files: &[],
        agents: "agents",
        last: None,
    }
}

/// A folder nothing was deleted in because of what it holds.
fn kept(folder: &Path, unknown: &[&str], own: &[&str]) -> Kept {
    let names = |names: &[&str]| names.iter().map(|name| (*name).to_string()).collect();
    Kept { folder: folder.to_path_buf(), unknown: names(unknown), own: names(own), not_settings: None }
}

fn purged(scratch: &Scratch, dirs: Dirs, more: &[(&str, &str)]) -> Result<Purged, PurgeError> {
    let fake = Fake::untouched();
    let env = scratch.env(more);
    let lookup = |key: &str| env.get(key).cloned();
    let mut place = scratch.place(&lookup, &fake, Os::MacOs);
    place.dirs = dirs;
    purge(&place, &others())
}

#[test]
fn purging_deletes_tenawas_two_folders_and_nothing_of_the_engine() {
    let scratch = Scratch::new();
    engine_in(&scratch);
    scratch.script("hc", "echo 'hc 0.1.21'\n");
    fs::write(scratch.home().join(".zshrc"), "export A=1\n").unwrap();
    let with_engine_only = support::tree(scratch.root());
    let dirs = scratch.home_dirs();
    tenawa_files(&dirs);

    let done = purged(&scratch, scratch.home_dirs(), &[]).unwrap();
    assert_eq!(done.removed, [dirs.config.clone(), dirs.data.clone()]);
    // The person's own agent definition went with the config folder, and is named.
    assert_eq!(done.agent_files, [dirs.config.join("agents").join("mine.toml")]);
    assert_eq!(done.kept, []);
    // Everything else, the engine included, is byte for byte what it was.
    assert_eq!(support::tree(scratch.root()), with_engine_only);

    // Again: nothing is there, nothing is deleted, nothing is created.
    assert_eq!(purged(&scratch, scratch.home_dirs(), &[]).unwrap(), Purged::default());
    assert_eq!(support::tree(scratch.root()), with_engine_only);
}

#[test]
fn folders_setup_made_above_tenawas_go_and_those_that_were_there_stay() {
    let own_folders = |scratch: &Scratch| {
        let fake = Fake::untouched();
        let env = scratch.env(&[]);
        let lookup = |key: &str| env.get(key).cloned();
        let mut place = scratch.place(&lookup, &fake, Os::MacOs);
        place.dirs = scratch.home_dirs();
        create_own_folders(&place).unwrap();
    };
    // Setup made `~/.config`, `~/.local/share` and `~/.local` for tenawa's folders: they go again.
    let scratch = Scratch::new();
    own_folders(&scratch);
    tenawa_files(&scratch.home_dirs());
    purged(&scratch, scratch.home_dirs(), &[]).unwrap();
    assert!(support::tree(&scratch.home()).is_empty(), "{:?}", support::tree(&scratch.home()));
    assert!(scratch.home().is_dir(), "the home itself never goes");

    // They were there before (empty as they are): they stay.
    let scratch = Scratch::new();
    for folder in [".config", ".local/share"] {
        fs::create_dir_all(scratch.home().join(folder)).unwrap();
    }
    let before = support::tree(&scratch.home());
    own_folders(&scratch);
    tenawa_files(&scratch.home_dirs());
    purged(&scratch, scratch.home_dirs(), &[]).unwrap();
    assert_eq!(support::tree(&scratch.home()), before);

    // The home was not there either, and setup made it too: everything goes but the home.
    let scratch = Scratch::new();
    fs::remove_dir(scratch.home()).unwrap();
    own_folders(&scratch);
    tenawa_files(&scratch.home_dirs());
    purged(&scratch, scratch.home_dirs(), &[]).unwrap();
    assert!(scratch.home().is_dir(), "the home itself never goes");
    assert!(support::tree(&scratch.home()).is_empty(), "{:?}", support::tree(&scratch.home()));
}

#[test]
fn a_folder_that_holds_the_engine_is_not_deleted_and_then_nothing_is() {
    // Folders that were pointed (by the tenawa variables) at places that are not tenawa's alone.
    let holders: [(&str, &[&str]); 5] = [
        ("the engine's program folder", &[".local", "bin"]),
        ("the folder above the engine's program", &[".local"]),
        ("the engine's own config folder", &[".config", "herdr-core"]),
        ("the folder above the engine's state", &[".local", "state"]),
        ("the folder of the engine found on PATH", &[]),
    ];
    for (what, parts) in holders {
        let scratch = Scratch::new();
        let engine = engine_in(&scratch);
        let on_path = scratch.script("hc", "echo 'hc 0.1.21'\n");
        tenawa_files(&scratch.home_dirs());
        let before = support::tree(scratch.root());
        let wrong = if parts.is_empty() {
            scratch.bin()
        } else {
            parts.iter().fold(scratch.home(), |path, part| path.join(part))
        };
        for dirs in [
            Dirs { data: wrong.clone(), config: scratch.home_dirs().config },
            Dirs { data: scratch.home_dirs().data, config: wrong.clone() },
        ] {
            let refused = purged(&scratch, dirs, &[]).unwrap_err();
            assert!(
                matches!(&refused, PurgeError::HoldsEngine { folder, .. } if *folder == wrong),
                "{what}: {refused:?}"
            );
            assert!(refused.to_string().contains("Nothing was deleted"), "{refused}");
            // Not the engine, and not the other, harmless folder either.
            assert_eq!(support::tree(scratch.root()), before, "{what}");
        }
        assert!(engine.iter().all(|file| file.is_file()) && on_path.is_file());
    }
}

#[test]
fn a_folder_named_through_a_link_that_holds_the_engines_socket_is_not_deleted() {
    // The data folder is named through a linked folder, and the engine's socket (not there
    // now) is set to a place inside it: it is the engine's all the same.
    let scratch = Scratch::new();
    let real = scratch.home().join("real");
    fs::create_dir_all(&real).unwrap();
    std::os::unix::fs::symlink(&real, scratch.home().join("alias")).unwrap();
    let dirs = Dirs { data: scratch.home().join("alias").join("data"), config: scratch.home_dirs().config };
    tenawa_files(&dirs);
    let before = support::tree(scratch.root());
    let socket = dirs.data.join("engine.sock");
    let refused = purged(&scratch, dirs.clone(), &[("HC_SOCKET", socket.to_str().unwrap())]).unwrap_err();
    assert!(matches!(&refused, PurgeError::HoldsEngine { engine, .. } if *engine == socket), "{refused:?}");
    assert_eq!(support::tree(scratch.root()), before);
    // The other way round: the socket is set by the real path, the folder named through the link.
    let socket = real.join("data").join("engine.sock");
    let refused = purged(&scratch, dirs, &[("HC_SOCKET", socket.to_str().unwrap())]).unwrap_err();
    assert!(matches!(&refused, PurgeError::HoldsEngine { engine, .. } if *engine == socket), "{refused:?}");
    assert_eq!(support::tree(scratch.root()), before);
}

#[test]
fn the_engines_places_follow_the_environment() {
    let scratch = Scratch::new();
    let fake = Fake::untouched();
    let env = scratch.env(&[("XDG_STATE_HOME", "/x/state"), ("HC_SOCKET", "/x/run/engine.sock")]);
    let lookup = |key: &str| env.get(key).cloned();
    let paths = engine_paths(&scratch.place(&lookup, &fake, Os::MacOs));
    for expected in [
        PathBuf::from("/x/state/herdr-core"),
        PathBuf::from("/x/run/engine.sock"),
        scratch.home().join(".config").join("herdr-core"),
        scratch.home().join(".local").join("bin").join("hc"),
        scratch.home().join(".local").join("bin").join("herdr-core"),
    ] {
        assert!(paths.contains(&expected), "{} missing from {paths:?}", expected.display());
    }
}

#[test]
fn the_home_the_root_and_a_link_are_never_deleted() {
    let scratch = Scratch::new();
    tenawa_files(&scratch.home_dirs());
    fs::write(scratch.home().join("keep.txt"), "mine\n").unwrap();
    let elsewhere = scratch.root().join("elsewhere");
    fs::create_dir_all(&elsewhere).unwrap();
    fs::write(elsewhere.join("connections.json"), "[]\n").unwrap();
    let link = scratch.home().join("linked-data");
    std::os::unix::fs::symlink(&elsewhere, &link).unwrap();
    let file = scratch.home().join("keep.txt");
    let before = support::tree(scratch.root());
    for wrong in [scratch.home(), scratch.root().to_path_buf(), PathBuf::from("/"), link.clone(), file] {
        let refused = purged(&scratch, Dirs { data: wrong.clone(), config: scratch.home_dirs().config }, &[])
            .unwrap_err();
        match &refused {
            PurgeError::HoldsHome(folder)
            | PurgeError::IsRoot(folder)
            | PurgeError::IsLink(folder)
            | PurgeError::NotAFolder(folder) => assert_eq!(*folder, wrong, "{refused:?}"),
            other => panic!("{other:?}"),
        }
        assert!(refused.to_string().contains("Nothing was deleted"), "{refused}");
        assert_eq!(support::tree(scratch.root()), before);
    }
    assert!(matches!(
        purged(&scratch, Dirs { data: PathBuf::from("/"), config: scratch.home_dirs().config }, &[]),
        Err(PurgeError::IsRoot(_))
    ));
    assert!(matches!(
        purged(&scratch, Dirs { data: link, config: scratch.home_dirs().config }, &[]),
        Err(PurgeError::IsLink(_))
    ));
}

#[test]
fn a_folder_of_the_persons_that_tenawa_was_pointed_at_is_never_emptied() {
    // The data folder was set to `~/Documents`, which holds the person's own files.
    let scratch = Scratch::new();
    let documents = scratch.home().join("Documents");
    fs::create_dir_all(documents.join("thesis")).unwrap();
    fs::write(documents.join("thesis").join("chapter1.md"), "mine\n").unwrap();
    fs::write(documents.join("connections.json"), "[]\n").unwrap();
    let dirs = Dirs { data: documents.clone(), config: scratch.home_dirs().config };
    tenawa_files(&Dirs { data: scratch.root().join("unused"), config: dirs.config.clone() });
    let before = support::tree(&documents);
    let done = purged(&scratch, dirs.clone(), &[]).unwrap();
    // What is not tenawa's is named, and next to it the one entry that carries a name
    // tenawa uses.
    assert_eq!(done.kept, [kept(&documents, &["thesis"], &["connections.json"])]);
    assert_eq!(support::tree(&documents), before, "nothing in it was deleted");
    // And nothing in tenawa's other folder either.
    assert_eq!(done.removed, Vec::<PathBuf>::new());
    assert!(dirs.config.join("settings.toml").is_file());
}

#[test]
fn a_folder_that_is_kept_keeps_the_other_and_the_setup_record_for_the_next_run() {
    // Setup made `~/.config`, `~/.local/share` and `~/.local` for tenawa's folders; since
    // then somebody put a file of their own into `~/.config/tenawa`.
    let scratch = Scratch::new();
    let dirs = scratch.home_dirs();
    {
        let fake = Fake::untouched();
        let env = scratch.env(&[]);
        let lookup = |key: &str| env.get(key).cloned();
        let mut place = scratch.place(&lookup, &fake, Os::MacOs);
        place.dirs = dirs.clone();
        create_own_folders(&place).unwrap();
    }
    tenawa_files(&dirs);
    fs::write(dirs.config.join("notes.txt"), "mine\n").unwrap();
    let before = support::tree(&scratch.home());

    // The config folder is kept, and so nothing is deleted in the data folder: the setup
    // record in it is what the next run needs.
    let done = purged(&scratch, dirs.clone(), &[]).unwrap();
    assert_eq!(done.kept, [kept(&dirs.config, &["notes.txt"], &["agents", "settings.toml"])]);
    assert_eq!((done.removed.len(), done.deleted.len(), done.agent_files.len()), (0, 0, 0));
    assert_eq!(support::tree(&scratch.home()), before);

    // The file moved out: the next run deletes both folders and the folders setup made
    // above them, `~/.config` included.
    fs::remove_file(dirs.config.join("notes.txt")).unwrap();
    let done = purged(&scratch, dirs, &[]).unwrap();
    assert_eq!(done.kept, []);
    assert!(support::tree(&scratch.home()).is_empty(), "{:?}", support::tree(&scratch.home()));
}

#[test]
fn a_link_is_refused_however_its_name_is_written() {
    // The data folder (or the config folder) is a link to a folder of the person's that
    // holds names tenawa uses. Written with a `/` or a `.` at its end, the name would be
    // followed to what the link leads to.
    let scratch = Scratch::new();
    tenawa_files(&scratch.home_dirs());
    let elsewhere = scratch.root().join("elsewhere");
    tenawa_files(&Dirs { data: elsewhere.clone(), config: elsewhere.clone() });
    let link = scratch.home().join("link");
    std::os::unix::fs::symlink(&elsewhere, &link).unwrap();
    let before = support::tree(scratch.root());
    for spelling in ["link", "link/", "link//", "link/.", "link/./", "./link/", "link/././/"] {
        // (Joined as text: `Path::join` would tidy the spelling away.)
        let named = PathBuf::from(format!("{}/{spelling}", scratch.home().display()));
        for dirs in [
            Dirs { data: named.clone(), config: scratch.home_dirs().config },
            Dirs { data: scratch.home_dirs().data, config: named.clone() },
        ] {
            let refused = purged(&scratch, dirs, &[]).unwrap_err();
            assert!(
                matches!(&refused, PurgeError::IsLink(folder) if *folder == named),
                "{spelling}: {refused:?}"
            );
            assert!(refused.to_string().contains("Nothing was deleted"), "{refused}");
            assert_eq!(support::tree(scratch.root()), before, "{spelling}");
        }
    }
    // A name with `..` in it is not followed at all.
    for spelling in ["link/../link", "x/../link/", ".."] {
        let named = PathBuf::from(format!("{}/{spelling}", scratch.home().display()));
        let refused = purged(&scratch, Dirs { data: named.clone(), config: scratch.home_dirs().config }, &[])
            .unwrap_err();
        assert!(matches!(&refused, PurgeError::HasParentParts(folder) if *folder == named), "{refused:?}");
        assert!(refused.to_string().contains("Nothing was deleted"), "{refused}");
        assert_eq!(support::tree(scratch.root()), before, "{spelling}");
    }

    // Only the last part counts: a folder below a linked folder is a folder (the scratch
    // folders themselves are reached through links on some computers), and one written with
    // a `/` at its end is the same folder.
    let below = PathBuf::from(format!("{}/link/data/", scratch.home().display()));
    tenawa_files(&Dirs { data: elsewhere.join("data"), config: scratch.root().join("unused") });
    let done = purged(&scratch, Dirs { data: below, config: scratch.home_dirs().config }, &[]).unwrap();
    assert_eq!(done.removed, [scratch.home_dirs().config, scratch.home().join("link").join("data")]);
    assert!(!elsewhere.join("data").exists() && elsewhere.join("connections.json").is_file());
}

#[test]
fn a_folder_of_another_program_is_not_taken_for_tenawas_by_the_names_in_it() {
    // The config folder was pointed at another program's folder, which has a
    // `settings.toml` of its own; the data folder at a folder the person shares, with a
    // `tunnel` and an `engine-install` of their own in it.
    let scratch = Scratch::new();
    let (otherapp, shared) = (scratch.home().join("otherapp"), scratch.home().join("shared"));
    for (file, text) in [
        (otherapp.join("settings.toml"), "[window]\nwidth = 80\n"),
        (shared.join("tunnel").join("wireguard.conf"), "mine\n"),
        (shared.join("tunnel").join("config.yml"), "mine too\n"),
        (shared.join("engine-install").join("notes.md"), "mine\n"),
        (shared.join("history.jsonl"), "mine\n"),
    ] {
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        fs::write(file, text).unwrap();
    }
    let before = support::tree(&scratch.home());
    let done = purged(&scratch, Dirs { data: shared.clone(), config: otherapp.clone() }, &[]).unwrap();
    assert_eq!(support::tree(&scratch.home()), before, "nothing was deleted");
    assert_eq!(done.removed, Vec::<PathBuf>::new());
    let [config, data] = &done.kept[..] else { panic!("{:?}", done.kept) };
    // The settings file is not tenawa's: said with why.
    assert_eq!((config.folder.clone(), config.unknown.len()), (otherapp, 0));
    assert!(config.not_settings.as_ref().is_some_and(|why| why.contains("line 1")), "{config:?}");
    // What is in the folders tenawa would keep there is not what tenawa puts into them.
    assert_eq!(
        *data,
        kept(&shared, &["engine-install/notes.md", "tunnel/wireguard.conf"], &["history.jsonl"])
    );

    // The same folders holding only what setup puts into them are tenawa's, and go.
    let scratch = Scratch::new();
    let dirs = scratch.home_dirs();
    tenawa_files(&dirs);
    for file in [
        dirs.data.join("tunnel").join("config.yml"),
        dirs.data.join("tunnel").join("cloudflared.log"),
        dirs.data.join("tunnel").join(".config.yml.tmp-1-2"),
        dirs.data.join("engine-install").join("hc.tar.gz"),
        dirs.data.join("engine-install").join("unpacked").join("Herdr Core.app").join("Contents").join("x"),
        dirs.data.join("engine-install").join("work").join("anything"),
        dirs.data.join("setup-made"),
    ] {
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        fs::write(file, "setup's\n").unwrap();
    }
    let done = purged(&scratch, dirs.clone(), &[]).unwrap();
    assert_eq!((done.kept.len(), done.removed), (0, vec![dirs.config, dirs.data]));
}

#[test]
fn a_purge_that_stops_midway_is_finished_by_the_next_one_which_still_knows_what_setup_made() {
    let scratch = Scratch::new();
    let dirs = scratch.home_dirs();
    // Setup made `~/.config`, `~/.local/share` and `~/.local` for tenawa's folders.
    {
        let fake = Fake::untouched();
        let env = scratch.env(&[]);
        let lookup = |key: &str| env.get(key).cloned();
        let mut place = scratch.place(&lookup, &fake, Os::MacOs);
        place.dirs = dirs.clone();
        create_own_folders(&place).unwrap();
    }
    tenawa_files(&dirs);
    // One of tenawa's folders cannot be emptied (it takes no changes).
    let stuck = dirs.data.join("tunnel");
    fs::create_dir_all(&stuck).unwrap();
    fs::write(stuck.join("config.yml"), "tunnel: x\n").unwrap();
    fs::set_permissions(&stuck, fs::Permissions::from_mode(0o500)).unwrap();
    if fs::write(stuck.join("probe"), "").is_ok() {
        fs::set_permissions(&stuck, fs::Permissions::from_mode(0o700)).unwrap();
        let _ = std::io::Write::write_all(
            &mut std::io::stderr(),
            b"SKIPPED: a folder that takes no changes (the tests run as root)\n",
        );
        return;
    }
    let stopped = purged(&scratch, dirs.clone(), &[]);
    fs::set_permissions(&stuck, fs::Permissions::from_mode(0o700)).unwrap();
    let PurgeError::Stopped { done, source } = stopped.unwrap_err() else { panic!("it was to stop midway") };
    assert!(source.to_string().contains("tunnel"), "{source}");
    // What went until then is said: the config folder with the folder setup made above it,
    // and the entries of the data folder before the one that is stuck.
    assert_eq!(done.removed, [dirs.config.clone(), scratch.home().join(".config")]);
    assert!(done.deleted.contains(&dirs.data.join("connections.json")), "{:?}", done.deleted);
    assert_eq!(done.agent_files, [dirs.config.join("agents").join("mine.toml")]);
    // The setup record is still there: it goes last.
    assert!(dirs.data.join("setup-made").is_file());

    // Again: the rest goes, and so do the folders setup made above the data folder.
    let done = purged(&scratch, dirs.clone(), &[]).unwrap();
    assert_eq!(
        done.removed,
        [dirs.data.clone(), scratch.home().join(".local").join("share"), scratch.home().join(".local")]
    );
    assert!(support::tree(&scratch.home()).is_empty(), "{:?}", support::tree(&scratch.home()));
}

/// The record goes before its folder can: when the folder then stays, the record is put back, so that the next
/// run still knows which folders above setup made and finishes.
#[test]
fn a_data_folder_that_cannot_be_removed_keeps_the_record_and_the_next_run_finishes() {
    let scratch = Scratch::new();
    let dirs = scratch.home_dirs();
    {
        let fake = Fake::untouched();
        let env = scratch.env(&[]);
        let lookup = |key: &str| env.get(key).cloned();
        let mut place = scratch.place(&lookup, &fake, Os::MacOs);
        place.dirs = dirs.clone();
        create_own_folders(&place).unwrap();
    }
    tenawa_files(&dirs);
    let record = dirs.data.join("setup-made");
    let before = fs::read(&record).unwrap();
    let above = dirs.data.parent().unwrap().to_path_buf();
    fs::set_permissions(&above, fs::Permissions::from_mode(0o500)).unwrap();
    let error = purged(&scratch, dirs.clone(), &[]).unwrap_err();
    fs::set_permissions(&above, fs::Permissions::from_mode(0o700)).unwrap();
    let PurgeError::Stopped { done, .. } = &error else { panic!("{error}") };
    assert_eq!(fs::read(&record).ok(), Some(before), "the record went before its folder could");
    assert_eq!(fs::metadata(&record).unwrap().permissions().mode() & 0o777, 0o600);
    assert!(!done.deleted.contains(&record), "it is said to be deleted: {:?}", done.deleted);

    let done = purged(&scratch, dirs.clone(), &[]).unwrap();
    assert!(!dirs.data.exists(), "{done:?}");
    assert!(!above.exists() && !above.parent().unwrap().exists(), "what setup made above stays: {done:?}");
}
