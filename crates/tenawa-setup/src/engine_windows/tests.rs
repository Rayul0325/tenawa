//! Placing the engine on Windows (decision 0121), on every operating system: the computer is a scratch folder,
//! the release site and every program are answered by the test. No real engine is fetched, unpacked or asked.

use super::*;
use crate::boundary::{Boundary, Call, FetchError, Ran, RunError};
use crate::engine::{EngineError, engine_cannot_be_placed, ensure_engine};
use crate::made::PlacedAs;
use crate::place::{Arch, Os, Platform};
use std::cell::RefCell;
use std::sync::atomic::{AtomicU64, Ordering};
use tenawa_core::engine::TESTED_WINDOWS_SHA256;
use tenawa_core::names::Dirs;

const RELEASES: &str = "https://releases.test";
const ZIP: &[u8] = b"PK\x03\x04 the engine build of Windows, as the test has it";

/// What the stand-in of `tar.exe` leaves in the folder it unpacks into.
const BUILD: [(&str, &str); 5] = [
    ("herdr-core.exe", "the program of the build"),
    ("conpty/conpty.dll", "the library"),
    ("conpty/x64/OpenConsole.exe", "the console"),
    ("THIRD-PARTY-NOTICES/herdr-core.txt", "the notices"),
    ("LICENSE", "the licence"),
];

/// A scratch computer: deleted when dropped.
struct Computer {
    root: PathBuf,
    env: BTreeMap<String, String>,
    fetched: RefCell<Vec<String>>,
    ran: RefCell<Vec<(PathBuf, Vec<String>)>>,
    pages: BTreeMap<String, Vec<u8>>,
    /// What the unpacked build holds, what it does when asked for its version, and what else happens while it
    /// is unpacked.
    build: Vec<(&'static str, &'static str)>,
    runs: bool,
    meanwhile: Option<(PathBuf, &'static str)>,
    /// The unpacker says it failed, whatever it left.
    tar_fails: bool,
    /// Only this many asks for the version are answered well.
    good_asks: Option<usize>,
    /// The run is cut just before the file of this number (from 0) gets its name.
    cut: Option<usize>,
    /// Somebody else's file appears just before this one gets its name.
    appears: Option<PathBuf>,
    /// Every file that was about to get its name, whether the name was taken then, and what stood whole
    /// under the temporary name.
    named: RefCell<Vec<(PathBuf, bool, Option<String>)>>,
    /// What another account may write, and what nobody can tell that of.
    writable: Vec<PathBuf>,
    untellable: Option<PathBuf>,
    /// Who may write is asked of the computer itself (Windows).
    #[cfg_attr(not(windows), expect(dead_code))]
    real_access: bool,
}

impl Drop for Computer {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
    }
}

fn text(path: &Path) -> String {
    path.display().to_string()
}

/// A folder as a `PATH` entry: with its separator, so that the program's name is put right after it on every
/// operating system.
fn entry(folder: &Path) -> String {
    format!("{}{}", folder.display(), std::path::MAIN_SEPARATOR)
}

fn program(path: &Path, content: &str) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, content).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
    }
}

impl Computer {
    fn new() -> Computer {
        static COUNT: AtomicU64 = AtomicU64::new(0);
        let name = format!("tnw-engine-win-{}-{}", std::process::id(), COUNT.fetch_add(1, Ordering::Relaxed));
        let root = std::env::temp_dir().join(name);
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(root.join("home")).unwrap();
        fs::create_dir_all(root.join("local")).unwrap();
        let root = fs::canonicalize(&root).unwrap();
        let mut computer = Computer {
            env: BTreeMap::new(),
            fetched: RefCell::default(),
            ran: RefCell::default(),
            pages: BTreeMap::new(),
            build: BUILD.to_vec(),
            runs: true,
            meanwhile: None,
            tar_fails: false,
            good_asks: None,
            cut: None,
            appears: None,
            named: RefCell::default(),
            writable: Vec::new(),
            untellable: None,
            real_access: false,
            root,
        };
        let system = computer.root.join("Windows");
        program(&system.join("System32").join("tar.exe"), "tar of Windows");
        computer.env.insert("SystemRoot".to_string(), text(&system));
        computer.env.insert("PATH".to_string(), entry(&system.join("System32")));
        computer.env.insert("LOCALAPPDATA".to_string(), text(&computer.root.join("local")));
        computer.env.insert(RELEASES_ENV.to_string(), RELEASES.to_string());
        computer
    }

    /// The release list naming `listed` as the SHA-256 of the build, and the build.
    fn publish(&mut self, listed: &str) {
        let build = format!("{RELEASES}/core/{TESTED_VERSION}/herdr-core-windows-x86_64.zip");
        let list = serde_json::json!({
            "version": TESTED_VERSION,
            "targets": {"windows-x86_64": {"url": build, "sha256": listed}},
        });
        self.pages
            .insert(format!("{RELEASES}/core/{TESTED_VERSION}/manifest.json"), list.to_string().into_bytes());
        self.pages.insert(build, ZIP.to_vec());
    }

    /// The engine installer's folder.
    fn folder(&self) -> PathBuf {
        windows_install_dir(&self.root.join("local"))
    }

    fn with<T>(&self, work: impl FnOnce(&Place<'_>) -> T) -> T {
        let lookup = |key: &str| self.env.get(key).cloned();
        let place = Place {
            home: self.root.join("home"),
            env: &lookup,
            dirs: Dirs { config: self.root.join("config"), data: self.root.join("data") },
            program: self.root.join("tenawa.exe"),
            platform: Platform { os: Os::Windows, arch: Arch::X86_64 },
            uid: 0,
            apps_root: self.root.join("apps"),
            boundary: self,
        };
        work(&place)
    }

    /// [`ensure_engine`], with the SHA-256 that is built into the product.
    fn ensure(&self) -> Result<EngineThere, EngineError> {
        self.with(ensure_engine)
    }

    /// The same steps with the SHA-256 of the test's build taken as the built-in one, for what happens after
    /// the check (no build of the test can have the product's).
    fn install_with_the_tests_value(&mut self) -> Result<EngineThere, EngineError> {
        let own = sha256_hex(ZIP);
        self.publish(&own);
        self.with(|place| install_and_ask(place, &own))
    }

    fn ran(&self) -> Vec<String> {
        let name = |path: &Path| path.file_name().unwrap().to_string_lossy().into_owned();
        self.ran.borrow().iter().map(|(program, args)| format!("{} {}", name(program), args[0])).collect()
    }
}

impl Boundary for Computer {
    fn run(&self, call: &Call) -> Result<Ran, RunError> {
        self.ran.borrow_mut().push((call.program.clone(), call.args.clone()));
        let said = |code: i32, stdout: &str| Ran {
            code: Some(code),
            stdout: stdout.to_string(),
            stderr: String::new(),
        };
        if call.args[0] == "-xf" {
            let into = PathBuf::from(&call.args[3]);
            for (file, content) in &self.build {
                program(&into.join(file), content);
            }
            if let Some((path, content)) = &self.meanwhile {
                program(path, content);
            }
            return Ok(said(i32::from(self.tar_fails), ""));
        }
        let asks = self.ran.borrow().iter().filter(|(_, args)| args[0] == "--version").count();
        let answers = self.runs && self.good_asks.is_none_or(|good| asks <= good);
        Ok(if answers { said(0, "hc 0.1.21\n") } else { said(1, "") })
    }

    fn before_replace(&self, file: &Path) {
        let number = self.named.borrow().len();
        let taken = fs::symlink_metadata(file).is_ok();
        let whole = fs::read_to_string(temporary(file)).ok();
        self.named.borrow_mut().push((file.to_path_buf(), taken, whole));
        assert!(self.cut != Some(number), "the run is cut here, as the test asks");
        if self.appears.as_deref() == Some(file) {
            program(file, "put there by somebody");
        }
    }

    fn writable_by_others(&self, path: &Path) -> io::Result<bool> {
        #[cfg(windows)]
        if self.real_access {
            return tenawa_store::others_can_write(path);
        }
        if self.untellable.as_deref() == Some(path) {
            return Err(io::Error::other("its access list cannot be read"));
        }
        Ok(self.writable.iter().any(|there| there == path))
    }

    fn fetch(&self, url: &str, _max_bytes: usize) -> Result<Vec<u8>, FetchError> {
        self.fetched.borrow_mut().push(url.rsplit('/').next().unwrap().to_string());
        self.pages.get(url).cloned().ok_or_else(|| FetchError::Failed("there is no such page".to_string()))
    }
}

#[test]
fn a_listed_value_that_is_not_the_built_in_one_fetches_no_build() {
    let mut computer = Computer::new();
    computer.publish(&sha256_hex(ZIP));
    let error = computer.ensure().unwrap_err();
    assert!(
        matches!(&error, EngineError::OtherBuild { built_in, .. } if built_in == TESTED_WINDOWS_SHA256),
        "{error}"
    );
    assert_eq!(*computer.fetched.borrow(), ["manifest.json"]);
    assert!(computer.ran().is_empty());
    assert!(!computer.folder().exists());
}

#[test]
fn a_build_that_is_not_the_built_in_one_is_not_unpacked() {
    let mut computer = Computer::new();
    computer.publish(TESTED_WINDOWS_SHA256);
    let error = computer.ensure().unwrap_err();
    assert!(matches!(&error, EngineError::Integrity { found, .. } if *found == sha256_hex(ZIP)), "{error}");
    assert!(computer.ran().is_empty(), "{:?}", computer.ran());
    assert!(!computer.folder().exists());
}

#[test]
fn the_checked_build_is_put_into_the_installers_folder() {
    let mut computer = Computer::new();
    let there = computer.install_with_the_tests_value().unwrap();
    let folder = computer.folder();
    assert_eq!(there.program, folder.join("herdr-core.exe"));
    assert!(there.installed && !there.on_path);
    for (file, content) in BUILD {
        assert_eq!(fs::read_to_string(folder.join(file)).unwrap(), content, "{file}");
    }
    assert!(!folder.join("herdr-core.exe.new").exists() && !folder.join("hc.exe").exists());
    assert!(!computer.root.join("data").join("engine-install").exists(), "the stage is left");
    // Every file of the build and every folder made for one is listed, each as it is.
    for (file, content) in BUILD {
        let path = folder.join(file);
        let entry = there.placed.iter().find(|entry| entry.path == path).unwrap_or_else(|| panic!("{file}"));
        let sha256 = crate::engine::sha256_hex(content.as_bytes());
        assert_eq!(entry.was, PlacedAs::File { sha256 }, "{file}");
    }
    assert!(there.placed.iter().any(|entry| entry.path == folder && entry.was == PlacedAs::Folder));
    // Unpacked, asked in the stage, and asked again where it was put.
    assert_eq!(computer.ran(), ["tar.exe -xf", "herdr-core.exe --version", "herdr-core.exe --version"]);
    assert!(computer.ran.borrow()[1].0.starts_with(computer.root.join("data")));
    assert!(computer.ran.borrow()[2].0.starts_with(&folder));
}

#[test]
fn an_engine_in_the_installers_folder_is_used_and_nothing_is_fetched() {
    let computer = Computer::new();
    program(&computer.folder().join("herdr-core.exe"), "the person's own");
    let there = computer.ensure().unwrap();
    assert_eq!(there.program, computer.folder().join("herdr-core.exe"));
    assert!(!there.installed && !there.on_path);
    assert!(computer.fetched.borrow().is_empty());
}

#[test]
fn the_engine_of_the_path_comes_before_the_installers_folder() {
    let mut computer = Computer::new();
    program(&computer.folder().join("herdr-core.exe"), "in the folder");
    let elsewhere = computer.root.join("elsewhere");
    program(&elsewhere.join("herdr-core.exe"), "on the path");
    let path = format!("{};{}", computer.env["PATH"], entry(&elsewhere));
    computer.env.insert("PATH".to_string(), path);
    let there = computer.ensure().unwrap();
    assert_eq!(there.program, PathBuf::from(format!("{}herdr-core.exe", entry(&elsewhere))));
    assert!(there.on_path);
}

#[test]
fn windows_own_tar_is_taken_and_no_other() {
    let mut computer = Computer::new();
    let other = computer.root.join("git");
    program(&other.join("tar.exe"), "another tar");
    let system = computer.root.join("Windows");
    // The other comes first on PATH; the folder of Windows is named in another letter case and with a
    // separator at its end, as a computer may.
    computer.env.insert("PATH".to_string(), format!("{};{}", entry(&other), entry(&system.join("System32"))));
    computer.env.insert("SystemRoot".to_string(), entry(&system).to_uppercase());
    computer.install_with_the_tests_value().unwrap();
    let tar = computer.ran.borrow()[0].0.clone();
    assert!(tar.starts_with(&system), "{}", tar.display());

    let mut without = Computer::new();
    program(&without.root.join("git").join("tar.exe"), "another tar");
    without.env.insert("PATH".to_string(), entry(&without.root.join("git")));
    let error = without.install_with_the_tests_value().unwrap_err();
    assert!(matches!(&error, EngineError::NoWindowsTar), "{error}");
    assert!(without.fetched.borrow().is_empty(), "something was fetched: {:?}", without.fetched.borrow());
}

#[test]
fn without_a_folder_for_it_nothing_is_fetched() {
    for value in [None, Some("relative/folder")] {
        let mut computer = Computer::new();
        match value {
            None => computer.env.remove("LOCALAPPDATA"),
            Some(value) => computer.env.insert("LOCALAPPDATA".to_string(), value.to_string()),
        };
        let error = computer.install_with_the_tests_value().unwrap_err();
        assert!(matches!(&error, EngineError::NoOwnFolder), "{error}");
        assert!(computer.fetched.borrow().is_empty());
    }
}

#[test]
fn a_build_that_does_not_run_is_not_placed() {
    let mut computer = Computer::new();
    computer.runs = false;
    let error = computer.install_with_the_tests_value().unwrap_err();
    assert!(matches!(error, EngineError::DoesNotRun(_)), "{error}");
    assert!(!computer.folder().exists());
}

#[test]
fn a_build_without_conpty_is_not_placed() {
    let mut computer = Computer::new();
    computer.build.retain(|(file, _)| *file != "conpty/conpty.dll");
    let error = computer.install_with_the_tests_value().unwrap_err();
    assert!(matches!(error, EngineError::Incomplete), "{error}");
    assert!(!computer.folder().exists());
}

#[test]
fn a_file_that_is_there_and_differs_is_left_and_nothing_is_written() {
    let mut computer = Computer::new();
    let folder = computer.folder();
    program(&folder.join("LICENSE"), "somebody else's");
    let error = computer.install_with_the_tests_value().unwrap_err();
    assert!(error.to_string().contains("left as it is"), "{error}");
    assert!(error.to_string().contains("move it somewhere else"), "no way out: {error}");
    assert_eq!(fs::read_to_string(folder.join("LICENSE")).unwrap(), "somebody else's");
    let names: Vec<_> = fs::read_dir(&folder).unwrap().map(|entry| entry.unwrap().file_name()).collect();
    assert_eq!(names, ["LICENSE"], "something was written beside it");
}

#[test]
fn a_file_that_is_there_and_is_the_same_is_kept() {
    let mut computer = Computer::new();
    program(&computer.folder().join("conpty/conpty.dll"), "the library");
    let there = computer.install_with_the_tests_value().unwrap();
    assert!(computer.folder().join("herdr-core.exe").is_file());
    // What was there before is not listed as this run's: not the library, not the folders that held it.
    let listed: Vec<&Path> = there.placed.iter().map(|entry| entry.path.as_path()).collect();
    for before in ["conpty/conpty.dll", "conpty", ""] {
        assert!(!listed.contains(&computer.folder().join(before).as_path()), "{before:?}: {listed:?}");
    }
    assert!(listed.contains(&computer.folder().join("herdr-core.exe").as_path()), "{listed:?}");
}

#[test]
fn an_engine_that_appears_meanwhile_is_not_written_over() {
    let mut computer = Computer::new();
    let exe = computer.folder().join("herdr-core.exe");
    computer.meanwhile = Some((exe.clone(), "put there by somebody"));
    let error = computer.install_with_the_tests_value().unwrap_err();
    assert!(error.to_string().contains("left as it is"), "{error}");
    assert_eq!(fs::read_to_string(exe).unwrap(), "put there by somebody");
    assert!(!computer.folder().join("conpty").exists());
    // Seen before anything was written: no file was about to get a name.
    assert!(computer.named.borrow().is_empty(), "{:?}", computer.named);
}

/// Asked again where it was put, the engine does not answer: it is there all the same, and the reason says so
/// (nothing may then claim that nothing was installed).
#[test]
fn an_engine_that_is_placed_and_then_does_not_answer_stays_and_is_said_as_placed() {
    let mut computer = Computer::new();
    computer.good_asks = Some(1);
    let error = computer.install_with_the_tests_value().unwrap_err();
    assert!(
        matches!(&error, EngineError::Placed { problem, .. } if matches!(**problem, EngineError::NoAnswer { .. })),
        "{error:?}"
    );
    assert!(computer.folder().join("herdr-core.exe").exists(), "what was placed was taken back");
}

/// What can be seen of the destination refuses before anything is fetched, and the placing refuses the same.
#[test]
fn what_stands_in_the_way_is_refused_before_anything_is_fetched() {
    type Arrange = fn(&mut Computer) -> PathBuf;
    let program_is_a_folder: Arrange = |computer| {
        let program = computer.folder().join("herdr-core.exe");
        fs::create_dir_all(&program).unwrap();
        program
    };
    let folder_is_a_file: Arrange = |computer| {
        let folder = computer.folder();
        program(&folder, "a file");
        folder
    };
    let others_may_write_conpty: Arrange = |computer| {
        let conpty = computer.folder().join("conpty");
        fs::create_dir_all(&conpty).unwrap();
        computer.writable = vec![conpty.clone()];
        conpty
    };
    let others_may_write_the_notices: Arrange = |computer| {
        let notices = computer.folder().join("THIRD-PARTY-NOTICES");
        fs::create_dir_all(&notices).unwrap();
        computer.writable = vec![notices.clone()];
        notices
    };
    let nobody_can_tell_of_the_notices: Arrange = |computer| {
        let notices = computer.folder().join("THIRD-PARTY-NOTICES");
        fs::create_dir_all(&notices).unwrap();
        computer.untellable = Some(notices.clone());
        notices
    };
    for (name, arrange) in [
        ("program", program_is_a_folder),
        ("folder", folder_is_a_file),
        ("conpty", others_may_write_conpty),
        ("notices", others_may_write_the_notices),
        ("untellable", nobody_can_tell_of_the_notices),
    ] {
        let mut computer = Computer::new();
        let stands = arrange(&mut computer);
        let early = computer.with(engine_cannot_be_placed);
        let Some(EngineError::NotPlaced { why, .. }) = &early else { panic!("{name}: {early:?}") };
        assert!(why.to_string().contains(&stands.display().to_string()), "{name}: {why}");
        assert!(computer.fetched.borrow().is_empty(), "{name}: fetched first");
        // The placing looks with the same function: the same reason, should it come to it.
        let late = computer.install_with_the_tests_value().unwrap_err();
        assert_eq!(Some(late), early, "{name}");
    }
}

#[test]
fn without_a_local_app_data_folder_it_is_said_before_anything_is_fetched() {
    let mut computer = Computer::new();
    computer.env.remove("LOCALAPPDATA");
    assert_eq!(computer.with(engine_cannot_be_placed), Some(EngineError::NoOwnFolder));
    assert!(computer.fetched.borrow().is_empty());
}

/// An address the environment gave is not repeated by an error (it may hold what is not to be shown).
#[test]
fn an_error_does_not_repeat_the_address_of_the_environment() {
    let computer = Computer::new();
    let error = computer.ensure().unwrap_err();
    let EngineError::Fetch { url, .. } = &error else { panic!("{error:?}") };
    assert!(url.starts_with("$HERDR_RELEASES_URL/core/"), "{url}");
    assert!(!error.to_string().contains(RELEASES), "{error}");

    let mut listed = Computer::new();
    listed.publish(&"0".repeat(64));
    let error = listed.ensure().unwrap_err();
    assert!(matches!(&error, EngineError::OtherBuild { .. }), "{error:?}");
    assert!(!error.to_string().contains(RELEASES), "{error}");

    // The build's address comes from the list; when the list came from there, it is not repeated either.
    let mut build = Computer::new();
    let own = sha256_hex(ZIP);
    build.publish(&own);
    build.pages.retain(|url, _| url.ends_with("manifest.json"));
    let error = build.with(|place| install_and_ask(place, &own)).unwrap_err();
    assert!(matches!(&error, EngineError::Fetch { .. }), "{error:?}");
    assert!(!error.to_string().contains(RELEASES), "{error}");

    // The built-in address is said as it is.
    let mut built_in = Computer::new();
    built_in.env.remove(RELEASES_ENV);
    let error = built_in.ensure().unwrap_err();
    assert!(error.to_string().contains("https://releases.herdr.dev/core/"), "{error}");
}

/// The list came from the address the environment gave, so what it names is as little to be shown, on
/// whatever host it is.
#[test]
fn a_build_address_on_another_host_than_the_environments_is_hidden() {
    let mut computer = Computer::new();
    let own = sha256_hex(ZIP);
    let list = serde_json::json!({
        "version": TESTED_VERSION,
        "targets": {"windows-x86_64": {"url": "https://elsewhere.test/key-in-the-path/build.zip", "sha256": own}},
    });
    computer
        .pages
        .insert(format!("{RELEASES}/core/{TESTED_VERSION}/manifest.json"), list.to_string().into_bytes());
    let error = computer.with(|place| install_and_ask(place, &own)).unwrap_err();
    let EngineError::Fetch { url, .. } = &error else { panic!("{error:?}") };
    assert_eq!(url, "$HERDR_RELEASES_URL");
    assert!(!error.to_string().contains("elsewhere.test"), "{error}");
}

/// The licence is one of the files copied beside the program: it too is looked at before the download.
#[test]
fn a_licence_another_account_may_write_is_refused_before_anything_is_fetched() {
    let mut computer = Computer::new();
    let licence = computer.folder().join("LICENSE");
    program(&licence, "a licence");
    computer.writable = vec![licence.clone()];
    let early = computer.with(engine_cannot_be_placed);
    let Some(EngineError::NotPlaced { why, .. }) = &early else { panic!("{early:?}") };
    assert!(why.to_string().contains(&text(&licence)), "{why}");
    assert!(computer.fetched.borrow().is_empty(), "fetched first");
}

/// What is asked while a file is still under tenawa's own name is said of the name it will have.
#[test]
fn a_refused_file_is_named_by_the_name_it_would_have_had() {
    let mut computer = Computer::new();
    let program = computer.folder().join("herdr-core.exe");
    computer.writable = vec![temporary(&program)];
    let error = computer.install_with_the_tests_value().unwrap_err();
    assert!(
        matches!(
            &error,
            EngineError::NotPlaced { why: crate::engine::NotPlaced::WritableByOthers(path), .. } if *path == program
        ),
        "{error:?}"
    );
}

/// The program comes last: a write that fails before it leaves no `herdr-core.exe`, and what this run wrote is
/// taken back. (Unix: a folder that may not be written in is how a write is made to fail.)
#[cfg(unix)]
#[test]
fn a_write_that_fails_leaves_no_program_and_takes_back_what_was_written() {
    use std::os::unix::fs::PermissionsExt;
    let mut computer = Computer::new();
    let notices = computer.folder().join("THIRD-PARTY-NOTICES");
    fs::create_dir_all(&notices).unwrap();
    fs::set_permissions(&notices, fs::Permissions::from_mode(0o500)).unwrap();
    let error = computer.install_with_the_tests_value().unwrap_err();
    fs::set_permissions(&notices, fs::Permissions::from_mode(0o700)).unwrap();
    assert!(
        matches!(error, EngineError::NotPlaced { why: crate::engine::NotPlaced::System(_), .. }),
        "{error}"
    );
    let folder = computer.folder();
    assert!(!folder.join("herdr-core.exe").exists() && !folder.join("herdr-core.exe.new").exists());
    assert!(!folder.join("conpty").exists() && !folder.join("LICENSE").exists(), "not taken back");
}

/// The name a file has until it is whole.
fn temporary(file: &Path) -> PathBuf {
    let mut name = file.as_os_str().to_owned();
    name.push(".tenawa-new");
    name.into()
}

/// Every file of `folder`, as paths relative to it, sorted.
fn all_files(folder: &Path) -> Vec<String> {
    let mut found = Vec::new();
    files_in(folder, Path::new(""), &mut found).unwrap();
    let mut names: Vec<String> = found
        .iter()
        .map(|file| {
            file.components().map(|part| part.as_os_str().to_string_lossy()).collect::<Vec<_>>().join("/")
        })
        .collect();
    names.sort();
    names
}

fn build_names() -> Vec<String> {
    let mut names: Vec<String> = BUILD.iter().map(|(file, _)| (*file).to_string()).collect();
    names.sort();
    names
}

/// A run that ends at any point leaves no file under its name that is not whole, and the next run finishes it.
#[test]
fn a_run_cut_at_any_file_is_finished_by_the_next_one() {
    for cut in 0..BUILD.len() {
        let mut computer = Computer::new();
        computer.cut = Some(cut);
        let ended = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            computer.install_with_the_tests_value().map(|_| ())
        }));
        assert!(ended.is_err(), "the run was not cut at {cut}");
        let folder = computer.folder();
        assert!(!folder.join("herdr-core.exe").exists(), "the program is not the last (cut at {cut})");
        for (file, content) in BUILD {
            if folder.join(file).exists() {
                assert_eq!(fs::read_to_string(folder.join(file)).unwrap(), content, "{file}");
            }
        }
        // No name was taken when its file was about to get it.
        assert!(computer.named.borrow().iter().all(|(_, taken, _)| !taken), "{:?}", computer.named);

        computer.cut = None;
        computer.named.borrow_mut().clear();
        computer.install_with_the_tests_value().unwrap();
        assert_eq!(all_files(&folder), build_names(), "cut at {cut}");
    }
    // Every file of the build goes that way, the program last.
    let mut computer = Computer::new();
    computer.install_with_the_tests_value().unwrap();
    let named = computer.named.borrow();
    assert_eq!(named.len(), BUILD.len(), "{named:?}");
    // Each was whole under its temporary name before it got its own.
    for (file, content) in BUILD {
        let at = computer.folder().join(file);
        let held = named.iter().find(|(path, ..)| *path == at).and_then(|(.., whole)| whole.as_deref());
        assert_eq!(held, Some(content), "{file}");
    }
    assert_eq!(named.last().unwrap().0, computer.folder().join("herdr-core.exe"));
}

#[test]
fn what_a_cut_run_left_under_our_names_is_written_anew() {
    let mut computer = Computer::new();
    let folder = computer.folder();
    // Half a file, the program's half, and the one left beside a file that got its name.
    program(&folder.join("LICENSE.tenawa-new"), "the lic");
    program(&folder.join("herdr-core.exe.tenawa-new"), "the prog");
    program(&folder.join("conpty/conpty.dll"), "the library");
    program(&folder.join("conpty/conpty.dll.tenawa-new"), "the library");
    computer.install_with_the_tests_value().unwrap();
    assert_eq!(all_files(&folder), build_names());
    assert_eq!(fs::read_to_string(folder.join("LICENSE")).unwrap(), "the licence");
}

#[test]
fn what_an_earlier_stage_held_is_not_taken_along() {
    let mut computer = Computer::new();
    let stage = computer.root.join("data").join("engine-install");
    program(&stage.join("unpacked").join("conpty").join("left-over.dll"), "of another run");
    computer.install_with_the_tests_value().unwrap();
    assert_eq!(all_files(&computer.folder()), build_names());
}

#[test]
fn a_build_the_unpacker_failed_on_is_not_placed() {
    let mut computer = Computer::new();
    computer.tar_fails = true;
    let error = computer.install_with_the_tests_value().unwrap_err();
    assert!(matches!(error, EngineError::Unpack(_)), "{error}");
    assert_eq!(computer.ran(), ["tar.exe -xf"], "what was unpacked was run");
    assert!(!computer.folder().exists());
}

#[test]
fn a_program_that_appears_while_it_gets_its_name_is_not_written_over() {
    let mut computer = Computer::new();
    let exe = computer.folder().join("herdr-core.exe");
    computer.appears = Some(exe.clone());
    let error = computer.install_with_the_tests_value().unwrap_err();
    assert!(error.to_string().contains("left as it is"), "{error}");
    assert_eq!(all_files(&computer.folder()), ["herdr-core.exe"], "not taken back, or written over");
    assert_eq!(fs::read_to_string(exe).unwrap(), "put there by somebody");
}

/// What a run that was cut while it unpacked leaves in the data folder is setup's to take away.
#[test]
fn the_stage_a_cut_run_left_is_known_to_purge() {
    let mut computer = Computer::new();
    computer.build = vec![("conpty/conpty.dll", "the library")];
    let stage = computer.root.join("data").join("engine-install");
    program(&stage.join("hc.zip"), "as downloaded");
    program(&stage.join("unpacked").join("conpty").join("conpty.dll"), "the library");
    let others = tenawa_store::Others {
        data_files: &[],
        data_folders: &[],
        config_files: &[],
        agents: "agents",
        last: None,
    };
    let done = computer.with(|place| crate::remove::purge(place, &others)).unwrap();
    assert!(done.kept.is_empty(), "{:?}", done.kept);
    assert!(!computer.root.join("data").exists());
}

#[test]
fn what_another_account_may_write_stops_the_install() {
    // The folder, a folder in it that a file goes into, and a file of it that would be kept.
    for open in ["", "conpty", "conpty/conpty.dll"] {
        let mut computer = Computer::new();
        let folder = computer.folder();
        if open.contains('/') {
            program(&folder.join(open), "the library");
        }
        let open_one = if open.is_empty() { folder.clone() } else { folder.join(open) };
        computer.writable = vec![open_one.clone()];
        let error = computer.install_with_the_tests_value().unwrap_err().to_string();
        assert!(error.contains("another account"), "{open}: {error}");
        assert!(error.contains(&text(&open_one)), "{open}: {error}");
        assert!(!folder.join("herdr-core.exe").exists() && !folder.join("LICENSE").exists(), "{open}");
    }
}

#[test]
fn when_it_cannot_be_told_who_may_write_nothing_is_placed() {
    let mut computer = Computer::new();
    computer.untellable = Some(computer.folder());
    let error = computer.install_with_the_tests_value().unwrap_err().to_string();
    assert!(error.contains("cannot be told") && error.contains("access list"), "{error}");
    assert!(!computer.folder().exists(), "what was made is not taken back");
}

/// A file may get rights that its folder does not have (an entry that is only for what is made inside), so
/// each one is asked about before it gets its name.
#[test]
fn a_placed_file_another_account_may_write_is_taken_back() {
    let mut computer = Computer::new();
    let notices = computer.folder().join("THIRD-PARTY-NOTICES").join("herdr-core.txt");
    computer.writable = vec![temporary(&notices)];
    let error = computer.install_with_the_tests_value().unwrap_err().to_string();
    assert!(error.contains("another account") && error.contains(&text(&notices)), "{error}");
    assert!(!error.contains(".tenawa-new"), "the temporary name is told: {error}");
    assert!(!computer.named.borrow().iter().any(|(path, ..)| *path == notices), "it got its name");
    assert!(!computer.folder().exists(), "what was written is not taken back");
}

#[test]
fn a_placed_file_nobody_can_tell_of_is_taken_back() {
    let mut computer = Computer::new();
    let licence = computer.folder().join("LICENSE");
    computer.untellable = Some(temporary(&licence));
    let error = computer.install_with_the_tests_value().unwrap_err().to_string();
    assert!(error.contains("cannot be told") && error.contains(&text(&licence)), "{error}");
    assert!(!error.contains(".tenawa-new"), "the temporary name is told: {error}");
    assert!(!computer.folder().exists(), "what was written is not taken back");
}

#[test]
fn a_program_another_account_may_write_does_not_get_its_name() {
    let mut computer = Computer::new();
    let exe = computer.folder().join("herdr-core.exe");
    computer.writable = vec![temporary(&exe)];
    let error = computer.install_with_the_tests_value().unwrap_err().to_string();
    assert!(error.contains("another account") && error.contains(&text(&exe)), "{error}");
    assert!(!error.contains(".tenawa-new"), "the temporary name is told: {error}");
    assert!(!computer.named.borrow().iter().any(|(path, ..)| *path == exe), "it got its name");
    assert!(!computer.folder().exists(), "what was written is not taken back");
}

#[test]
fn what_a_cut_left_beside_the_named_program_goes_with_the_next_run() {
    let computer = Computer::new();
    let exe = computer.folder().join("herdr-core.exe");
    program(&exe, "the program");
    program(&temporary(&exe), "the program");
    let there = computer.ensure().unwrap();
    assert!(!there.installed);
    assert_eq!(all_files(&computer.folder()), ["herdr-core.exe"]);
    assert_eq!(fs::read_to_string(exe).unwrap(), "the program");
}

/// The real answer of Windows, with a real entry that is only for the files made inside the folder: the folder
/// itself passes and a file made in it does not. The entry is given to the built-in Users group on a scratch
/// folder of the test, which needs no other account and no administrator.
#[cfg(windows)]
#[test]
fn a_file_that_inherits_the_right_to_write_is_not_placed() {
    let mut computer = Computer::new();
    computer.real_access = true;
    let folder = computer.folder();
    fs::create_dir_all(&folder).unwrap();
    let system = std::env::var("SystemRoot").unwrap();
    let given = std::process::Command::new(format!(r"{system}\System32\icacls.exe"))
        .arg(&folder)
        .args(["/grant", "*S-1-5-32-545:(OI)(IO)(M)"])
        .output()
        .unwrap();
    assert!(given.status.success(), "icacls: {}", String::from_utf8_lossy(&given.stdout));
    assert!(!tenawa_store::others_can_write(&folder).unwrap(), "the folder itself is judged open");
    let error = computer.install_with_the_tests_value().unwrap_err().to_string();
    assert!(error.contains("another account"), "{error}");
    assert!(all_files(&folder).is_empty(), "{:?}", all_files(&folder));
}
