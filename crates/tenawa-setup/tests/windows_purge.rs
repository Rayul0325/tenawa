#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
//! `uninstall --purge` for a computer of Windows, with a scratch folder for the computer. It runs on every
//! operating system (the kind of computer is the `Place`'s); what needs a junction or a file that Windows keeps
//! from being deleted runs on Windows only. No program is run by the product here and no address is asked.

use std::collections::BTreeMap;
use std::fs;
use std::path::{MAIN_SEPARATOR, Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use tenawa_core::engine::windows_install_dir;
use tenawa_core::names::Dirs;
use tenawa_setup::{Arch, Boundary, Call, FetchError, Os, Place, Platform, PurgeError, Ran, RunError, purge};
use tenawa_store::{Others, Purged};

/// A boundary that nothing may go through: deleting runs no program and fetches nothing.
struct Nothing;

impl Boundary for Nothing {
    fn run(&self, call: &Call) -> Result<Ran, RunError> {
        panic!("{:?} was to be run", call.program)
    }

    fn fetch(&self, url: &str, _max_bytes: usize) -> Result<Vec<u8>, FetchError> {
        panic!("`{url}` was to be fetched")
    }
}

/// A scratch computer: deleted when dropped.
struct Computer {
    root: PathBuf,
    dirs: Dirs,
    env: BTreeMap<String, String>,
}

impl Drop for Computer {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
    }
}

fn write(path: &Path, content: &str) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, content).unwrap();
}

impl Computer {
    fn new() -> Computer {
        static COUNT: AtomicU64 = AtomicU64::new(0);
        let name = format!("tnw-purge-win-{}-{}", std::process::id(), COUNT.fetch_add(1, Ordering::Relaxed));
        let root = std::env::temp_dir().join(name);
        let _ = fs::remove_dir_all(&root);
        for folder in ["home", "local", "roaming", "bin"] {
            fs::create_dir_all(root.join(folder)).unwrap();
        }
        let root = fs::canonicalize(&root).unwrap();
        // (Windows gives the canonical form a `\\?\` in front, which a person's variables do not have.)
        let root = PathBuf::from(root.display().to_string().trim_start_matches(r"\\?\"));
        let dirs = Dirs { config: root.join("local/tenawa/config"), data: root.join("local/tenawa/data") };
        let text = |folder: &str| root.join(folder).display().to_string();
        let env = BTreeMap::from([
            ("LOCALAPPDATA".to_string(), text("local")),
            ("APPDATA".to_string(), text("roaming")),
            ("PATH".to_string(), format!("{}{MAIN_SEPARATOR}", root.join("bin").display())),
        ]);
        Computer { root, dirs, env }
    }

    /// What tenawa keeps on Windows, a cut engine install included, and the record of the folders setup made.
    fn filled() -> Computer {
        let computer = Computer::new();
        let (config, data) = (&computer.dirs.config, &computer.dirs.data);
        write(&config.join("settings.toml"), "language = \"ko\"\n");
        write(&config.join("agents/mine.toml"), "program = \"my-agent\"\n");
        for name in ["connections.json", "history.jsonl", "service.log", "service.lock", ".lock"] {
            write(&data.join(name), "");
        }
        write(&data.join(".history.jsonl.tmp-1-2"), "half");
        write(&data.join("engine-install/hc.zip"), "as downloaded");
        write(&data.join("engine-install/unpacked/conpty/conpty.dll"), "the library");
        write(&data.join("setup-made.lock"), "");
        let parent = data.parent().unwrap();
        write(&data.join("setup-made"), &format!("made\t{}\n", parent.display()));
        computer
    }

    fn purge(&self) -> Result<Purged, PurgeError> {
        let lookup = |key: &str| self.env.get(key).cloned();
        let place = Place {
            home: self.root.join("home"),
            env: &lookup,
            dirs: self.dirs.clone(),
            program: self.root.join("tenawa.exe"),
            platform: Platform { os: Os::Windows, arch: Arch::X86_64 },
            uid: 0,
            apps_root: self.root.join("apps"),
            boundary: &Nothing,
        };
        let others = Others {
            data_files: &["service.lock"],
            data_folders: &[],
            config_files: &[],
            agents: "agents",
            last: None,
        };
        purge(&place, &others)
    }

    fn engine_folder(&self) -> PathBuf {
        windows_install_dir(&self.root.join("local"))
    }
}

#[test]
fn what_tenawa_keeps_on_windows_goes_and_the_engine_stays() {
    let computer = Computer::filled();
    let engine = computer.engine_folder().join("herdr-core.exe");
    let state = computer.root.join("local/herdr-core/default/core.json");
    write(&engine, "the engine");
    write(&state, "{}");
    let done = computer.purge().unwrap();
    assert!(done.kept.is_empty(), "{:?}", done.kept);
    assert!(
        !computer.root.join("local/tenawa").exists(),
        "tenawa's folders, and the one setup made above them"
    );
    assert!(engine.is_file() && state.is_file(), "the engine's own went");
}

/// Where the engine has its program or keeps its files, tenawa deletes nothing: not a folder that holds one
/// of them, and not a folder that lies in one of its folders.
#[test]
fn a_folder_that_holds_the_engine_of_windows_is_not_deleted() {
    for held in ["Programs/herdr-core", "herdr-core"] {
        let mut computer = Computer::new();
        // The data folder is made to hold the engine's place, with nothing of it there yet.
        computer.env.insert("LOCALAPPDATA".to_string(), computer.dirs.data.display().to_string());
        write(&computer.dirs.data.join("history.jsonl"), "");
        let error = computer.purge().unwrap_err();
        assert!(
            matches!(&error, PurgeError::HoldsEngine { engine, .. } if engine.ends_with(held) || engine.ends_with("Programs/herdr-core")),
            "{held}: {error}"
        );
        assert!(computer.dirs.data.join("history.jsonl").is_file(), "{held}");
    }
    let mut computer = Computer::new();
    let roaming = computer.dirs.config.join("roaming");
    computer.env.insert("APPDATA".to_string(), roaming.display().to_string());
    write(&computer.dirs.config.join("settings.toml"), "");
    let error = computer.purge().unwrap_err();
    assert!(matches!(&error, PurgeError::HoldsEngine { .. }), "{error}");

    // An engine of the PATH that lies in tenawa's folder, outside any folder of the engine.
    let mut computer = Computer::new();
    let program = computer.dirs.data.join("herdr-core.exe");
    write(&program, "an engine");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&program, fs::Permissions::from_mode(0o755)).unwrap();
    }
    let path = format!("{}{MAIN_SEPARATOR}", computer.dirs.data.display());
    computer.env.insert("PATH".to_string(), path);
    let error = computer.purge().unwrap_err();
    assert!(
        matches!(&error, PurgeError::HoldsEngine { engine, .. } if engine.ends_with("herdr-core.exe")),
        "{error}"
    );
    assert!(program.is_file());
}

/// A way of one folder to another: a link on Unix, a junction on Windows (which needs no administrator).
fn join_folders(link: &Path, target: &Path) {
    #[cfg(unix)]
    std::os::unix::fs::symlink(target, link).unwrap();
    #[cfg(windows)]
    {
        // (`cmd` reads a `/` as the start of a switch.)
        let plain = |path: &Path| path.display().to_string().replace('/', "\\");
        let done = std::process::Command::new("cmd")
            .args(["/c", "mklink", "/J", &plain(link), &plain(target)])
            .output()
            .unwrap();
        assert!(
            done.status.success(),
            "the junction could not be made: {}",
            String::from_utf8_lossy(&done.stderr)
        );
    }
}

/// Also when `%LOCALAPPDATA%` itself is reached through a link: the engine's folder is then somewhere else
/// than its name says.
#[test]
fn a_folder_that_lies_in_the_engines_folder_by_another_way_is_not_deleted() {
    let mut computer = Computer::new();
    let engines = computer.root.join("local").join("herdr-core");
    write(&engines.join("data").join("history.jsonl"), "kept");
    let way = computer.root.join("way-to-local");
    join_folders(&way, &computer.root.join("local"));
    computer.env.insert("LOCALAPPDATA".to_string(), way.display().to_string());
    join_folders(&computer.root.join("local").join("tenawa"), &engines);
    let error = computer.purge().unwrap_err();
    assert!(matches!(&error, PurgeError::InsideEngine { .. }), "{error}");
    assert!(engines.join("data").join("history.jsonl").is_file());
}

#[test]
fn a_folder_of_tenawa_that_lies_in_the_engines_folder_is_not_deleted() {
    for engines in ["local/Programs/herdr-core", "local/herdr-core", "roaming/herdr-core"] {
        let computer = Computer::new();
        let inside = computer.root.join(engines).join("data");
        write(&inside.join("history.jsonl"), "kept");
        // `%LOCALAPPDATA%\tenawa` leads into the engine's folder.
        let parent = computer.root.join("local/tenawa");
        join_folders(&parent, &computer.root.join(engines));
        let error = computer.purge().unwrap_err();
        assert!(matches!(&error, PurgeError::InsideEngine { .. }), "{engines}: {error}");
        assert!(!error.to_string().contains("?"), "a path is told as Windows writes it inside: {error}");
        assert!(inside.join("history.jsonl").is_file(), "{engines}: deleted into the engine's folder");
    }
}

#[cfg(windows)]
#[test]
fn a_folder_that_is_a_junction_is_refused_and_one_inside_is_removed_as_itself() {
    let computer = Computer::new();
    let elsewhere = computer.root.join("elsewhere");
    write(&elsewhere.join("history.jsonl"), "the person's");
    fs::create_dir_all(computer.dirs.data.parent().unwrap()).unwrap();
    join_folders(&computer.dirs.data, &elsewhere);
    let error = computer.purge().unwrap_err();
    assert!(matches!(error, PurgeError::IsLink(_)), "{error}");
    assert!(error.to_string().contains("is a link to another folder"), "{error}");
    assert!(elsewhere.join("history.jsonl").is_file());

    // A junction under the name of a folder of tenawa, and one in a folder that is deleted whole.
    for at in ["tunnel", "engine-install/unpacked/way"] {
        let computer = Computer::filled();
        let elsewhere = computer.root.join("elsewhere");
        write(&elsewhere.join("notes.txt"), "the person's");
        join_folders(&computer.dirs.data.join(at), &elsewhere);
        let done = computer.purge().unwrap();
        assert!(done.kept.is_empty(), "{at}: {:?}", done.kept);
        assert!(!computer.dirs.data.exists(), "{at}");
        assert!(elsewhere.join("notes.txt").is_file(), "{at}: the junction was followed");
    }
}

/// Windows removes a junction also where a folder of that name would not be empty: a folder above tenawa's
/// that setup made and that is a junction by now is the person's, and stays.
#[cfg(windows)]
#[test]
fn a_folder_above_that_is_a_junction_by_now_is_not_removed() {
    let computer = Computer::filled();
    let parent = computer.dirs.data.parent().unwrap().to_path_buf();
    let elsewhere = computer.root.join("moved");
    fs::rename(&parent, &elsewhere).unwrap();
    write(&elsewhere.join("notes.txt"), "the person's");
    join_folders(&parent, &elsewhere);
    let done = computer.purge().unwrap();
    assert!(done.removed.iter().all(|gone| gone != &parent), "{:?}", done.removed);
    assert!(fs::symlink_metadata(&parent).is_ok(), "the junction was removed");
    assert!(elsewhere.join("notes.txt").is_file() && !elsewhere.join("data").exists());
}

#[cfg(windows)]
#[test]
fn a_file_that_a_program_holds_is_named_and_the_next_run_finishes() {
    use std::os::windows::fs::OpenOptionsExt;
    let computer = Computer::filled();
    let held = computer.dirs.data.join("history.jsonl");
    let open = fs::OpenOptions::new().read(true).share_mode(0).open(&held).unwrap();
    let error = computer.purge().unwrap_err();
    assert!(matches!(&error, PurgeError::Stopped { .. }), "{error}");
    assert!(error.to_string().contains("history.jsonl"), "{error}");
    assert!(computer.dirs.data.join("setup-made").is_file(), "the record went before the end");
    drop(open);
    computer.purge().unwrap();
    assert!(!computer.root.join("local/tenawa").exists());
}

/// Another program holds the data folder itself: everything in it goes, the folder stays, and so does the record.
#[cfg(windows)]
#[test]
fn a_data_folder_that_a_program_holds_keeps_the_record_and_the_next_run_finishes() {
    use std::os::windows::fs::OpenOptionsExt;
    const BACKUP_SEMANTICS: u32 = 0x0200_0000;
    let computer = Computer::filled();
    let record = computer.dirs.data.join("setup-made");
    let before = fs::read(&record).unwrap();
    // (Shared for reading and writing, not for deleting.)
    let held = fs::OpenOptions::new()
        .read(true)
        .share_mode(0x3)
        .custom_flags(BACKUP_SEMANTICS)
        .open(&computer.dirs.data)
        .unwrap();
    let error = computer.purge().unwrap_err();
    assert!(matches!(&error, PurgeError::Stopped { .. }), "{error}");
    assert_eq!(fs::read(&record).ok(), Some(before), "the record went before its folder could");
    drop(held);
    computer.purge().unwrap();
    assert!(!computer.root.join("local/tenawa").exists());
}
