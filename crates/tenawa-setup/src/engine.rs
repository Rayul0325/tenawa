//! The engine: is one there, is it new enough, and when none is there,
//! installing the version tenawa is tested with.
//!
//! - An engine that is there is used as it is. One below the lowest
//!   supported version stops setup ([`EngineError::TooOld`]); tenawa never
//!   upgrades somebody's engine.
//! - Whether one is there is asked with `hc --version`, the one question
//!   that never starts an engine.
//! - The engine is looked for through the `PATH` of the place, and in the
//!   folder the engine's installer installs into (`~/.local/bin`): an
//!   engine that is there but not on `PATH` must not be installed over.
//!
//! # Installing
//!
//! tenawa installs the engine itself, the way the engine's own public
//! installer (`core/install.sh`) lays it out on a fresh install, and runs
//! no script it downloaded:
//!
//! 1. tenawa fetches the release list of the tested version
//!    (`core/<version>/manifest.json`) and the build for this computer that
//!    the list names.
//! 2. It computes the SHA-256 of the build it received and compares it with
//!    the one the list states. If they differ, setup stops: nothing is run
//!    and nothing is installed.
//! 3. It unpacks the build the way the installer does (`tar -xzf`, found
//!    through the `PATH` of the place) into a new folder of its own.
//! 4. On macOS it checks the signature of the build's app bundle (see
//!    below). If it does not pass, setup stops: nothing is run and nothing
//!    is installed.
//! 5. It asks the program that is going to be installed for its version
//!    (`herdr-core --version`, which never starts an engine), as the
//!    installer does: a build that does not run on this computer is not
//!    installed. When the app bundle is what gets installed, that is the
//!    bundle's own program, the one the signature covers; the plain
//!    program beside the bundle is then never run. **Nothing that was
//!    downloaded runs before every check that applies to it has passed.**
//! 6. Only then is anything put in place, into `~/.local/bin`:
//!    - **the app bundle**, when the installer would install it: on macOS,
//!      for a person who is not root, into a folder inside the home, when
//!      the build carries the bundle's program
//!      (`Herdr Core.app/Contents/MacOS/herdr-core`). tenawa then runs the
//!      one command the installer runs for it, `<that program>
//!      --hc-install-bundle <that program> <folder>/herdr-core`: the
//!      build's own program, the very one whose bundle passed the checks of
//!      steps 2 and 4, from a new empty working folder, as a process group
//!      of its own that is ended as a whole when its time is up, with the
//!      same cleared environment as every program setup starts. When it
//!      fails or does not finish, setup stops.
//!    - **otherwise the plain program**: `herdr-core` is copied into the
//!      folder as `herdr-core.new`, given mode 0755, and renamed to
//!      `herdr-core`.
//!    - Then `hc`, a link to `herdr-core`, when no `hc` is on `PATH` and
//!      nothing is at `<folder>/hc`.
//! 7. The downloaded build and what was unpacked are deleted.
//!
//! What the installer does that tenawa does not:
//!
//! - It fetches with `curl`, finds the computer with `uname`, makes its
//!   folder with `mktemp -d`, and computes the SHA-256 with `sha256sum` or
//!   `shasum`: tenawa does those itself, and needs only `tar` (and
//!   `codesign` on macOS).
//! - It fetches the release list of the newest version unless `HC_VERSION`
//!   names one: tenawa always takes the tested version.
//! - It adds `?src=install` to the address of a build on the release
//!   server (the server's download count): tenawa fetches the address as
//!   the release list gives it.
//! - It updates an engine that is there (comparing versions and refusing a
//!   downgrade, `hc update --from`, `hc server restart`): tenawa never
//!   installs over an engine, so these never apply.
//! - When its own temporary folder may not run programs, it tries the
//!   version question again on a copy in the install folder
//!   (`herdr-core.staged`): tenawa asks only in its own folder, and stops
//!   when the answer does not come.
//! - With `HC_BUNDLE_ONLY=1` it installs nothing for a build without the
//!   app bundle: tenawa does not use that variable.
//! - A link at `<folder>/hc` that leads nowhere makes its `ln -s` fail:
//!   tenawa leaves anything that is at `<folder>/hc` as it is.
//! - It prints what it did and that the folder has to be on `PATH`:
//!   setup's own summary says what matters.
//!
//! tenawa installs only when no engine is there, and starts none itself.
//! That `--hc-install-bundle` starts no engine either is what the
//! installer says of a fresh install ("A fresh install must not start a
//! core"); tenawa relies on it and has not seen it on a real computer.
//!
//! # The signature on macOS
//!
//! The engine's installer checks the signature of the app bundle a build
//! carries (`Herdr Core.app`) before it installs the bundle, when it takes
//! the build from the engine's own releases address. tenawa runs the same
//! check with the installer's own command line (`codesign --verify --strict
//! -R <requirement> <bundle>`, the requirement naming Herdr's identifier
//! and team) on every build that carries the bundle, from whatever address:
//! also when the plain program is what gets installed (as root). `codesign`
//! is found through the `PATH` of the place, like every program; on macOS
//! setup does not go on without it.
//!
//! The signature covers the app bundle, and so the program inside it. The
//! plain program `herdr-core` that a build carries beside the bundle is not
//! covered by it: only the SHA-256 of the whole build speaks for it. So
//! when the plain program is what gets installed although the bundle is
//! there (as root), the bundle still has to pass, and the install is said
//! to rest on the SHA-256 alone ([`Signature::BundleOnly`]).
//!
//! A build without the app bundle is installed as a plain program, and the
//! installer checks no signature for it, from its own address either;
//! tenawa then has none to check and says so ([`Signature::NoAppBundle`]):
//! that install rests on the SHA-256 alone as well. On Linux no signature
//! is checked, and every install rests on the SHA-256 alone
//! ([`Signature::NoneOnLinux`]).
//!
//! # Windows
//!
//! Windows has its own steps, in `engine_windows.rs` (decision 0121): a zip, the SHA-256 built into
//! tenawa, Windows' own `tar`, the folder of the engine's installer for Windows, and no signature.

use crate::boundary::{FetchError, RunError, is_program};
use crate::files::private_dirs;
use crate::made::{self, PlacedAs, PlacedEntry};
use crate::place::{Os, Place};
use sha2::{Digest, Sha256};
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::time::Duration;
use tenawa_core::EngineStart;
use tenawa_core::engine::{
    INSTALLED_PROGRAMS, MIN_VERSION, PROGRAM, PROGRAM_BINARY, TESTED_VERSION, TESTED_WINDOWS_SHA256,
    compare_versions, version_supported,
};
use tenawa_engine::WINDOWS_PROGRAM;

/// Where the engine's releases are.
pub const RELEASES_URL: &str = "https://releases.herdr.dev";
/// The variable that points the engine's installer, and this module, at
/// another place for the releases.
pub const RELEASES_ENV: &str = "HERDR_RELEASES_URL";
/// The engine's program file as the installer names it; `hc` is a link to it.
const INSTALLED_NAME: &str = PROGRAM_BINARY;
/// Placing the engine on Windows.
#[path = "engine_windows.rs"]
mod windows;
/// What the installer names the program file while it puts it in place.
const BEING_PLACED: &str = "herdr-core.new";
/// The folder in tenawa's data folder where a build is checked and unpacked.
pub(crate) const STAGE_DIR: &str = "engine-install";
/// In it: the build as it was downloaded, the folder it is unpacked into,
/// and the empty folder the app bundle's install command runs in.
const ARCHIVE: &str = "hc.tar.gz";
/// The build of Windows in the same folder ([`windows`]).
const WINDOWS_ARCHIVE: &str = "hc.zip";
const UNPACKED_DIR: &str = "unpacked";
const WORK_DIR: &str = "work";
/// What the folder holds, as files and as folders.
pub(crate) const STAGE_FILES: [&str; 2] = [ARCHIVE, WINDOWS_ARCHIVE];
pub(crate) const STAGE_FOLDERS: [&str; 2] = [UNPACKED_DIR, WORK_DIR];
/// The argument with which the engine program installs its app bundle.
const INSTALL_BUNDLE: &str = "--hc-install-bundle";

/// The program that unpacks a build (the engine's installer uses it too).
const TAR: &str = "tar";
/// The program that checks a signature on macOS.
const CODESIGN: &str = "codesign";
/// The app bundle a macOS build may carry, and the engine program in it.
/// The engine's installer installs the bundle when its program is there.
const APP_BUNDLE: &str = "Herdr Core.app";
const BUNDLED_PROGRAM: [&str; 3] = ["Contents", "MacOS", "herdr-core"];
/// The code requirement the app bundle has to meet: the one the engine's
/// installer gives `codesign` for a build from the engine's own releases
/// address (Herdr's identifier, signed through Apple by Herdr's team).
const SIGNED_BY_HERDR: &str = "=identifier \"dev.herdr.core\" and anchor apple generic and certificate leaf[subject.OU] = \"2W9652Q7QR\"";

/// How long `hc --version` may take.
const VERSION_LIMIT: Duration = Duration::from_secs(10);
/// How long installing the app bundle may take.
const BUNDLE_LIMIT: Duration = Duration::from_secs(600);
/// How long unpacking the build, and checking its signature, may each take.
const CHECK_LIMIT: Duration = Duration::from_secs(300);
/// The longest release list that is read.
const MAX_TEXT_BYTES: usize = 1024 * 1024;
/// The longest build that is read.
const MAX_BUILD_BYTES: usize = 512 * 1024 * 1024;

/// The engine setup found or installed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EngineThere {
    /// The engine program.
    pub program: PathBuf,
    pub version: String,
    /// Whether this run installed it.
    pub installed: bool,
    /// Whether the `PATH` setup ran with finds it. When not, `folder` has
    /// to be added to `PATH`.
    pub on_path: bool,
    /// What was found out about the signature of the build this run
    /// installed.
    pub signature: Signature,
    /// Whether this run installed the build's app bundle (with the build's
    /// own `--hc-install-bundle`) rather than the plain program.
    pub app_bundle: bool,
    /// What this run created when it installed the engine (empty when it installed nothing).
    pub placed: Vec<PlacedEntry>,
}

/// What setup found out about the signature of an engine build before it
/// installed it. See the module documentation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Signature {
    /// No signature was checked: nothing was installed. (On Windows also what an install gives: no
    /// signature is checked there, the SHA-256 built into tenawa fixes the bytes, decision 0121.)
    NotChecked,
    /// Linux: a build was installed and no signature was checked. The
    /// engine's installer checks signatures on macOS only, and there is
    /// none for setup to check either: the install rests on the SHA-256
    /// alone.
    NoneOnLinux,
    /// macOS: the app bundle of the build passed `codesign` before anything
    /// of it was run, and the bundle is what was installed.
    Verified,
    /// macOS: the app bundle of the build passed `codesign`, but the plain
    /// program beside it is what was installed (as root), and the signature
    /// does not cover that one: the install rests on the SHA-256 alone.
    BundleOnly,
    /// macOS: the build carries no app bundle. The engine's installer then
    /// installs a plain program and checks no signature, and there is none
    /// for setup to check either.
    NoAppBundle,
}

impl EngineThere {
    /// The folder the engine program is in.
    pub fn folder(&self) -> &Path {
        self.program.parent().unwrap_or(Path::new("/"))
    }
}

/// Why a file or folder of the engine was not put into its installer's folder on Windows. Every path is the
/// one the thing has in the end, never a name it has while it is written.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum NotPlaced {
    /// Something is there under that name.
    #[error("{} is there already and was left as it is: move it somewhere else, then run `tenawa setup` again", .0.display())]
    Taken(PathBuf),
    /// Something is there under that name and it is not the build's file.
    #[error(
        "{} is there already, is not the file of the build and was left as it is: move it somewhere else, then run `tenawa setup` again",
        .0.display()
    )]
    Differs(PathBuf),
    #[error(
        "another account of this computer may write {}, so the engine was not put there: take that right away, then run `tenawa setup` again",
        .0.display()
    )]
    WritableByOthers(PathBuf),
    /// Who may write it could not be told; `problem` is what the system said.
    #[error("it cannot be told who may write {} ({problem}), so the engine was not put there", .path.display())]
    AccessUnknown { path: PathBuf, problem: String },
    /// What the system said of a step that failed.
    #[error("{0}")]
    System(String),
}

impl From<io::Error> for NotPlaced {
    fn from(error: io::Error) -> NotPlaced {
        NotPlaced::System(error.to_string())
    }
}

/// Why there is no engine setup can go on with.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum EngineError {
    /// The engine that is there is below the lowest supported version.
    #[error("The engine at {} is version {version}; tenawa needs {MIN_VERSION} or newer.", .program.display())]
    TooOld { program: PathBuf, version: String },
    #[error("`{}` is not the engine: asked for its version, it answered `{said}`.", .program.display())]
    NotTheEngine { program: PathBuf, said: String },
    #[error("The engine at {} could not be asked for its version: {problem}.", .program.display())]
    NoAnswer { program: PathBuf, problem: String },
    #[error("{what} ({url}) could not be fetched: {problem}.")]
    Fetch { what: &'static str, url: String, problem: FetchError },
    #[error("The engine's release list ({url}) cannot be used: {problem}.")]
    Manifest { url: String, problem: String },
    #[error(
        "The engine build that was downloaded is not the one its release list describes (SHA-256 {found}, expected {expected}). Nothing was installed."
    )]
    Integrity { expected: String, found: String },
    #[error(
        "Installing the engine needs `tar` to unpack its build, which was not found on PATH. Nothing was installed."
    )]
    NoUnpacker,
    /// macOS: a program the signature check needs is not on `PATH`.
    #[error(
        "On macOS the signature of the engine build is checked before it is installed, as the engine's own installer does, and that needs `{0}`, which was not found on PATH. Nothing was installed."
    )]
    NoChecker(&'static str),
    #[error("The engine build could not be unpacked: {0}. Nothing was installed.")]
    Unpack(String),
    /// macOS: the build's app bundle did not pass `codesign`.
    #[error(
        "The engine build did not pass the signature check of its app bundle ({0}); only a build signed by Herdr is installed. Nothing was installed."
    )]
    NotSigned(String),
    #[error(
        "The engine build does not run on this computer (asked for its version: {0}). Nothing was installed."
    )]
    DoesNotRun(String),
    #[error("tenawa's folder for installing the engine could not be prepared: {0}. Nothing was installed.")]
    Stage(String),
    /// What an earlier attempt left in the folder could not be removed: it
    /// is not used again.
    #[error(
        "What an earlier attempt to install the engine left in {} could not be removed ({problem}), and it is not used again. Remove that folder, then run setup again. Nothing was installed.",
        .folder.display()
    )]
    StaleStage { folder: PathBuf, problem: String },
    /// The build's own command that installs its app bundle failed, or did
    /// not finish (it was ended with everything it started).
    #[error(
        "The engine's app bundle could not be installed: the build's own program, run the way the engine's installer runs it (`herdr-core --hc-install-bundle`), {0}. Setup stopped; what that command may have put in place before it stopped is left as it is."
    )]
    Bundle(String),
    #[error("Installing the engine failed: {0}.")]
    Install(String),
    /// Windows: nothing says where the folder of the engine's installer is.
    #[error(
        "Installing the engine failed: `LOCALAPPDATA` does not name a folder, so there is no place for the engine."
    )]
    NoOwnFolder,
    /// Windows: the `tar.exe` of Windows itself is not on `PATH`.
    #[error(
        "Installing the engine failed: Windows' own `tar.exe` (the one in %SystemRoot%\\System32) was not found on PATH."
    )]
    NoWindowsTar,
    /// Windows: the release list states another build than the one tenawa was built with.
    #[error(
        "The engine's release list ({url}) cannot be used: the SHA-256 it states for the Windows build ({stated}) is not the one this tenawa was built with ({built_in})."
    )]
    OtherBuild { url: String, stated: String, built_in: String },
    /// Windows: what was unpacked is not a whole engine.
    #[error(
        "The engine build could not be unpacked: the download holds no complete engine: herdr-core.exe and conpty\\conpty.dll are not both in it. Nothing was installed."
    )]
    Incomplete,
    /// Windows: the engine could not be put into its installer's folder.
    #[error("Installing the engine failed: the engine could not be put into {}: {why}.", .folder.display())]
    NotPlaced { folder: PathBuf, why: NotPlaced },
    /// The engine **was** put in place, and asking it for its version did not end well. Nothing is taken back.
    #[error(
        "The engine is at {}: its download passed the SHA-256 check and it was put there, but asking it for its version did not end well. {problem} It stays there. Run `tenawa setup` again: it looks at that engine and downloads nothing.",
        .program.display()
    )]
    Placed { program: PathBuf, problem: Box<EngineError>, placed: Vec<PlacedEntry> },
    #[error("Installing the engine finished, but there is no engine at {}.", .0.display())]
    NothingInstalled(PathBuf),
}

impl EngineError {
    /// The program that is there, when the error is about a program that
    /// was found (an engine that is too old, one that does not answer, or a
    /// program named `hc` that is not the engine). tenawa installs nothing
    /// over it.
    pub fn found(&self) -> Option<&Path> {
        match self {
            EngineError::TooOld { program, .. }
            | EngineError::NotTheEngine { program, .. }
            | EngineError::NoAnswer { program, .. } => Some(program),
            _ => None,
        }
    }

    /// Whether the build that was downloaded did not pass a check (its
    /// SHA-256, or the signature of its app bundle). Such a build is not to
    /// be installed any other way either.
    pub fn failed_check(&self) -> bool {
        matches!(self, EngineError::Integrity { .. } | EngineError::NotSigned(_))
    }
}

/// Windows: why an engine that is not there could not be put there, as far as it can be told before anything
/// is downloaded. `None` on the other systems.
pub fn engine_cannot_be_placed(place: &Place<'_>) -> Option<EngineError> {
    match place.platform.os {
        Os::Windows => windows::cannot_place(place),
        Os::MacOs | Os::Linux => None,
    }
}

/// The folder the engine's installer installs into.
pub fn install_dir(place: &Place<'_>) -> PathBuf {
    tenawa_core::engine::install_dir(&place.home)
}

/// The engine program that is there, found without running anything: the
/// `hc` on the `PATH` of the place, else `hc` or `herdr-core` in the folder
/// the engine's installer installs into, in that order. What is found is
/// not known to work: only [`ensure_engine`] asks it for its version.
pub fn engine_there(place: &Place<'_>) -> Option<PathBuf> {
    // Windows: the program on the PATH, else the one in the folder of the
    // engine's installer: the search of the service (decision 0121).
    if place.platform.os == Os::Windows {
        return windows::there(place);
    }
    // An engine that is installed but not on this PATH is an engine all
    // the same: installing would put another one over it, which is not
    // tenawa's to do.
    place.find(PROGRAM).or_else(|| {
        let folder = install_dir(place);
        INSTALLED_PROGRAMS.map(|name| folder.join(name)).into_iter().find(|path| is_program(path))
    })
}

/// What is at `path` now, as the setup record would write it. `None` when nothing is there, or it cannot
/// be read.
fn what_is_at(path: &Path) -> Option<PlacedAs> {
    let kind = fs::symlink_metadata(path).ok()?.file_type();
    // Only a regular file is opened, also behind a link: opening a pipe waits for a writer, and a device
    // may never end. (`metadata` follows a link and opens nothing.)
    let held = || {
        if !fs::metadata(path).ok()?.is_file() {
            return None;
        }
        fs::read(path).ok().map(|bytes| sha256_hex(&bytes))
    };
    if kind.is_symlink() {
        let to = fs::read_link(path).ok()?.to_str()?.to_string();
        // (Only a file behind the link is read: a folder or nothing gives no value.)
        Some(PlacedAs::Link { to, sha256: held()? })
    } else if kind.is_dir() {
        Some(PlacedAs::Folder)
    } else if kind.is_file() {
        Some(PlacedAs::File { sha256: held()? })
    } else {
        None
    }
}

/// The entries of `paths` as they are now.
fn placed_now(paths: &[PathBuf]) -> Vec<PlacedEntry> {
    paths
        .iter()
        .filter_map(|path| what_is_at(path).map(|was| PlacedEntry { path: path.clone(), was }))
        .collect()
}

fn holds(entry: &PlacedEntry) -> bool {
    what_is_at(&entry.path).as_ref() == Some(&entry.was)
}

/// Of what setup created, what is still exactly as it was created. Nothing at all unless the engine's
/// program is among it: an engine that was replaced, updated or taken away is not setup's to speak of.
pub fn still_placed(recorded: &[PlacedEntry], os: Os) -> Vec<PlacedEntry> {
    let program = if os == Os::Windows { WINDOWS_PROGRAM } else { PROGRAM_BINARY };
    let still: Vec<PlacedEntry> = recorded.iter().filter(|entry| holds(entry)).cloned().collect();
    let has_program = still.iter().any(|entry| {
        entry.was != PlacedAs::Folder && entry.path.file_name().is_some_and(|name| name == program)
    });
    if has_program { still } else { Vec::new() }
}

/// Drop the lines of the setup record for what is gone or changed since setup created it. A record that
/// cannot be read or written is left as it is: the lines only ever help to say something, and each is
/// looked at again before anything is said.
pub fn drop_stale_placed(place: &Place<'_>) {
    let stale: Vec<PathBuf> = made::engine_placed(place)
        .into_iter()
        .filter(|entry| !holds(entry))
        .map(|entry| entry.path)
        .collect();
    let _ = made::forget_engine_placed(place, &stale);
}

/// The name the engine's program is looked for by on the `PATH`.
fn engine_name(place: &Place<'_>) -> &'static str {
    if place.platform.os == Os::Windows { WINDOWS_PROGRAM } else { PROGRAM }
}

/// Make sure there is an engine tenawa works with: use the one that is
/// there, or install the tested version. See the module documentation.
pub fn ensure_engine(place: &Place<'_>) -> Result<EngineThere, EngineError> {
    if let Some(program) = engine_there(place) {
        if place.platform.os == Os::Windows {
            windows::clear_leftover(place);
        }
        let version = ask_version(place, &program)?;
        return Ok(EngineThere {
            program,
            version,
            installed: false,
            on_path: place.find(engine_name(place)).is_some(),
            signature: Signature::NotChecked,
            app_bundle: false,
            placed: Vec::new(),
        });
    }
    if place.platform.os == Os::Windows {
        return windows::install_and_ask(place, TESTED_WINDOWS_SHA256);
    }
    let folder = install_dir(place);
    let installed = install(place, &folder)?;
    let program = INSTALLED_PROGRAMS
        .map(|name| folder.join(name))
        .into_iter()
        .find(|path| is_program(path))
        .ok_or_else(|| EngineError::NothingInstalled(folder.join(PROGRAM)))?;
    // What was just installed is no engine somebody had: it is said as such.
    let placed = placed_now(&installed.created);
    let version = ask_version(place, &program).map_err(|error| EngineError::Placed {
        program: program.clone(),
        problem: Box::new(error),
        placed: placed.clone(),
    })?;
    let on_path = place.find(PROGRAM).is_some();
    Ok(EngineThere {
        program,
        version,
        installed: true,
        on_path,
        signature: installed.signature,
        app_bundle: installed.layout == Layout::AppBundle,
        placed,
    })
}

/// Ask an engine program for its version (`--version` never starts an
/// engine), and refuse one that is too old or is not the engine at all.
fn ask_version(place: &Place<'_>, program: &Path) -> Result<String, EngineError> {
    let no_answer = |problem: String| EngineError::NoAnswer { program: program.to_path_buf(), problem };
    let ran =
        place.run(program, &["--version"], VERSION_LIMIT).map_err(|error| no_answer(error.to_string()))?;
    if !ran.ok() {
        return Err(no_answer(ran.said()));
    }
    let said = ran.stdout.trim();
    // `hc 0.1.21`
    let mut words = said.split_whitespace();
    let (Some(PROGRAM), Some(version)) = (words.next(), words.next()) else {
        return Err(EngineError::NotTheEngine {
            program: program.to_path_buf(),
            said: said.chars().take(80).collect(),
        });
    };
    // A version that cannot be read counts as too old, as everywhere.
    if !version_supported(version) {
        return Err(EngineError::TooOld { program: program.to_path_buf(), version: version.to_string() });
    }
    Ok(version.to_string())
}

/// The SHA-256 of `bytes`, as lower-case hex.
pub fn sha256_hex(bytes: &[u8]) -> String {
    Sha256::digest(bytes).iter().map(|byte| format!("{byte:02x}")).collect()
}

/// What the release list says about the build for one platform.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Build {
    url: String,
    sha256: String,
}

/// Read the release list: it must be the list of `version` and name a
/// build for `target` with an address and a SHA-256.
fn read_manifest(text: &[u8], version: &str, target: &str) -> Result<Build, String> {
    let list: serde_json::Value = serde_json::from_slice(text).map_err(|_| "it is not JSON".to_string())?;
    let listed = list["version"].as_str().ok_or("it names no version")?;
    if compare_versions(listed, version) != Some(std::cmp::Ordering::Equal) {
        return Err(format!("it is the list of version {listed}, not of {version}"));
    }
    let Some((url, sha256)) = find_build(&list, target) else {
        return Err(format!("it names no build for this computer ({target})"));
    };
    let sha256 = sha256.trim().to_ascii_lowercase();
    if sha256.len() != 64 || !sha256.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return Err("the SHA-256 it states for the build is not one".to_string());
    }
    Ok(Build { url: url.to_string(), sha256 })
}

/// The build for `target`, wherever the list names it: what stands under
/// the key `target` and has an address and a SHA-256. (The engine's
/// installer finds it the same way: by its key, at any depth.)
fn find_build<'a>(list: &'a serde_json::Value, target: &str) -> Option<(&'a str, &'a str)> {
    use serde_json::Value;
    match list {
        Value::Object(entries) => entries
            .get(target)
            .and_then(|entry| Some((entry.get("url")?.as_str()?, entry.get("sha256")?.as_str()?)))
            .or_else(|| entries.values().find_map(|inside| find_build(inside, target))),
        Value::Array(items) => items.iter().find_map(|inside| find_build(inside, target)),
        _ => None,
    }
}

/// What an install did.
struct Installed {
    signature: Signature,
    layout: Layout,
    /// The files, links and folders that were not there before this run and are now.
    created: Vec<PathBuf>,
}

/// How a build is put in place on a fresh install, as the engine's
/// installer decides it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Layout {
    /// The program `herdr-core` is copied into the folder.
    Plain,
    /// The app bundle is installed by the build's own program
    /// (`--hc-install-bundle`).
    AppBundle,
}

/// Whether the engine's installer installs the app bundle rather than the
/// plain program: on macOS, for a person who is not root (`uid`), into a
/// folder inside the home, when the build carries the bundle's program.
pub fn installs_app_bundle(os: Os, uid: u32, folder: &Path, home: &Path, has_bundle: bool) -> bool {
    let inside_home = folder.strip_prefix(home).is_ok_and(|inside| !inside.as_os_str().is_empty());
    os == Os::MacOs && uid != 0 && inside_home && has_bundle
}

/// Fetch and check the tested version, and put it into `folder` the way the
/// engine's installer does. See the module documentation.
fn install(place: &Place<'_>, folder: &Path) -> Result<Installed, EngineError> {
    // What unpacking and checking need is found before anything is fetched.
    let tar = place.find(TAR).ok_or(EngineError::NoUnpacker)?;
    let codesign = match place.platform.os {
        Os::MacOs => Some(place.find(CODESIGN).ok_or(EngineError::NoChecker(CODESIGN))?),
        Os::Linux | Os::Windows => None,
    };
    let releases = place.var(RELEASES_ENV).unwrap_or_else(|| RELEASES_URL.to_string());
    let releases = releases.trim_end_matches('/');
    let target = place.platform.engine_target();
    let fetch = |what: &'static str, url: &str, max: usize| {
        place.boundary.fetch(url, max).map_err(|problem| EngineError::Fetch {
            what,
            url: url.to_string(),
            problem,
        })
    };

    let manifest_url = format!("{releases}/core/{TESTED_VERSION}/manifest.json");
    let manifest = fetch("The engine's release list", &manifest_url, MAX_TEXT_BYTES)?;
    let build = read_manifest(&manifest, TESTED_VERSION, target)
        .map_err(|problem| EngineError::Manifest { url: manifest_url, problem })?;
    let archive = fetch("The engine build", &build.url, MAX_BUILD_BYTES)?;
    // The check: what was received is what the release list describes.
    let found = sha256_hex(&archive);
    if found != build.sha256 {
        return Err(EngineError::Integrity { expected: build.sha256, found });
    }

    // tenawa's folders, and what is missing above them, are made as setup's.
    made::create_own_folders(place).map_err(|error| EngineError::Stage(error.to_string()))?;
    let stage = place.dirs.data.join(STAGE_DIR);
    let installed = put_in_place(place, &tar, codesign.as_deref(), &archive, &stage, folder);
    let _ = fs::remove_dir_all(&stage);
    installed
}

/// Unpack the checked `archive` in `stage`, check it, and put it into
/// `folder`. Every check is done before anything of the build is run, and
/// before anything is put in place.
fn put_in_place(
    place: &Place<'_>,
    tar: &Path,
    codesign: Option<&Path>,
    archive: &[u8],
    stage: &Path,
    folder: &Path,
) -> Result<Installed, EngineError> {
    // What an earlier attempt left is never used again: it goes, or setup stops.
    match fs::remove_dir_all(stage) {
        Err(error) if error.kind() != io::ErrorKind::NotFound => {
            return Err(EngineError::StaleStage { folder: stage.to_path_buf(), problem: error.to_string() });
        }
        _ => {}
    }
    let (archive_file, unpacked, work) =
        (stage.join(ARCHIVE), stage.join(UNPACKED_DIR), stage.join(WORK_DIR));
    let private = |path: &Path| private_dirs(true).and_then(|builder| builder.create(path));
    private(&unpacked)
        .and_then(|()| private(&work))
        .and_then(|()| fs::write(&archive_file, archive))
        .map_err(|error| EngineError::Stage(error.to_string()))?;

    // Unpacked the way the engine's installer unpacks it.
    let (archive_arg, unpacked_arg) = (archive_file.display().to_string(), unpacked.display().to_string());
    let ran = place
        .run(tar, &["-xzf", &archive_arg, "-C", &unpacked_arg], CHECK_LIMIT)
        .map_err(|error| EngineError::Unpack(error.to_string()))?;
    if !ran.ok() {
        return Err(EngineError::Unpack(ran.said()));
    }
    let program = unpacked.join(INSTALLED_NAME);
    let bundle = unpacked.join(APP_BUNDLE);
    let bundled = BUNDLED_PROGRAM.iter().fold(bundle.clone(), |path, part| path.join(part));
    // The installer takes the bundle, and checks it, only when the
    // bundle's program is there.
    let has_bundle = is_program(&bundled);
    let layout = if installs_app_bundle(place.platform.os, place.uid, folder, &place.home, has_bundle) {
        Layout::AppBundle
    } else {
        Layout::Plain
    };

    // macOS: the signature of the app bundle, before anything of the build
    // is run. It covers the bundle and the program in it, not the plain
    // program beside it.
    let signature = match codesign {
        // Linux: there is nothing to check a signature with, or of.
        None => Signature::NoneOnLinux,
        Some(_) if !has_bundle => Signature::NoAppBundle,
        Some(codesign) => {
            let bundle_arg = bundle.display().to_string();
            let checked = place
                .run(codesign, &["--verify", "--strict", "-R", SIGNED_BY_HERDR, &bundle_arg], CHECK_LIMIT)
                .map_err(|error| EngineError::NotSigned(error.to_string()))?;
            if !checked.ok() {
                return Err(EngineError::NotSigned(checked.said()));
            }
            match layout {
                Layout::AppBundle => Signature::Verified,
                Layout::Plain => Signature::BundleOnly,
            }
        }
    };

    // The program that is going to be installed runs on this computer
    // (`--version` never starts an engine), as the installer makes sure
    // before it installs anything. It is the first thing of the build that
    // runs, and every check that applies to it has passed by now: for the
    // bundle's program the SHA-256 and the signature, for the plain program
    // the SHA-256 (no signature covers it).
    let asked_of = match layout {
        Layout::AppBundle => &bundled,
        Layout::Plain => &program,
    };
    let asked = place
        .run(asked_of, &["--version"], VERSION_LIMIT)
        .map_err(|error| EngineError::DoesNotRun(error.to_string()))?;
    if !asked.ok() {
        return Err(EngineError::DoesNotRun(asked.said()));
    }

    // Only now is anything put in place. What is not there yet is what this run may create; of those,
    // what is there afterwards is listed (`placed_now` passes over what is not).
    let not_there = |path: &PathBuf| fs::symlink_metadata(path).is_err();
    let mut missing = made::missing_folders(folder);
    missing.extend(INSTALLED_PROGRAMS.map(|name| folder.join(name)));
    missing.retain(not_there);
    fs::create_dir_all(folder)
        .map_err(|error| EngineError::Install(format!("{} could not be made: {error}", folder.display())))?;
    match layout {
        Layout::AppBundle => {
            // The installer's own command, run by the very program whose
            // bundle passed the signature check.
            let (bundled_arg, target) =
                (bundled.display().to_string(), folder.join(INSTALLED_NAME).display().to_string());
            let ran =
                place.run_apart(&bundled, &[INSTALL_BUNDLE, &bundled_arg, &target], &work, BUNDLE_LIMIT);
            let problem = match ran {
                Ok(ran) if ran.ok() => None,
                Ok(ran) => Some(format!("failed: {}", ran.said())),
                Err(error @ RunError::TimedOut { .. }) => {
                    Some(format!("{error}; it was ended together with every program it had started"))
                }
                Err(error) => Some(error.to_string()),
            };
            if let Some(problem) = problem {
                return Err(EngineError::Bundle(problem));
            }
        }
        Layout::Plain => place_program(&program, folder)?,
    }
    link_hc(place, folder)?;
    Ok(Installed { signature, layout, created: missing })
}

/// Copy `program` into `folder` the way the engine's installer does: as
/// `herdr-core.new`, mode 0755, then renamed to `herdr-core`. The new file
/// is only ever created, never opened: something that is at
/// `herdr-core.new` already (a file an earlier attempt left, or a link) is
/// deleted, and never written through.
fn place_program(program: &Path, folder: &Path) -> Result<(), EngineError> {
    let new = folder.join(BEING_PLACED);
    let create = || fs::OpenOptions::new().write(true).create_new(true).open(&new);
    let placed = (|| -> io::Result<()> {
        let mut from = fs::File::open(program)?;
        let mut to = match create() {
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {
                fs::remove_file(&new)?;
                create()?
            }
            created => created?,
        };
        io::copy(&mut from, &mut to)?;
        to.sync_all()?;
        // `chmod 755`, whatever the umask.
        make_executable(&new)?;
        fs::rename(&new, folder.join(INSTALLED_NAME))
    })();
    placed.map_err(|error| {
        let _ = fs::remove_file(&new);
        EngineError::Install(format!(
            "{} could not be put in place: {error}",
            folder.join(INSTALLED_NAME).display()
        ))
    })
}

/// `chmod 755`, whatever the umask. On Windows there are no permission bits:
/// not supported yet.
#[cfg(unix)]
fn make_executable(path: &Path) -> io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    fs::set_permissions(path, fs::Permissions::from_mode(0o755))
}

#[cfg(windows)]
fn make_executable(_path: &Path) -> io::Result<()> {
    Err(io::Error::new(io::ErrorKind::Unsupported, "installing the engine is not supported on Windows yet"))
}

/// A symbolic link at `link` that leads to `to`.
#[cfg(unix)]
fn link_to(to: &str, link: &Path) -> io::Result<()> {
    std::os::unix::fs::symlink(to, link)
}

#[cfg(windows)]
fn link_to(_to: &str, _link: &Path) -> io::Result<()> {
    Err(io::Error::new(io::ErrorKind::Unsupported, "installing the engine is not supported on Windows yet"))
}

/// Put `hc` beside the engine as a link to `herdr-core`, as the engine's
/// installer does: only when no `hc` is on `PATH` and nothing at all is at
/// `<folder>/hc` (not even a link that leads nowhere).
fn link_hc(place: &Place<'_>, folder: &Path) -> Result<(), EngineError> {
    let link = folder.join(PROGRAM);
    if place.find(PROGRAM).is_some() || fs::symlink_metadata(&link).is_ok() {
        return Ok(());
    }
    link_to(INSTALLED_NAME, &link)
        .map_err(|error| EngineError::Install(format!("{} could not be made: {error}", link.display())))
}

/// What is known about the Herdr app on this computer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HerdrApp {
    /// It is there.
    Found(PathBuf),
    /// Its places were looked at, and it is in none of them.
    NotFound,
    /// Windows: where the app would be is not known, so nothing was looked
    /// at. Nothing may be said about whether it is there.
    NotLookedFor,
}

/// Look for the Herdr app: below the place's `apps_root` or in the home.
///
/// - macOS: `Herdr.app` in `/Applications` or `~/Applications`.
/// - Linux: a desktop entry `herdr.desktop` in `/usr/share/applications`,
///   `/usr/local/share/applications` or `~/.local/share/applications`.
/// - Windows: not looked for.
pub fn look_for_herdr_app(place: &Place<'_>) -> HerdrApp {
    let found = match place.platform.os {
        Os::MacOs => [place.apps_root.join("Applications"), place.home.join("Applications")]
            .into_iter()
            .map(|folder| folder.join("Herdr.app"))
            .find(|app| app.is_dir()),
        Os::Windows => return HerdrApp::NotLookedFor,
        Os::Linux => [
            place.apps_root.join("usr").join("share").join("applications"),
            place.apps_root.join("usr").join("local").join("share").join("applications"),
            place.home.join(".local").join("share").join("applications"),
        ]
        .into_iter()
        .map(|folder| folder.join("herdr.desktop"))
        .find(|entry| entry.is_file()),
    };
    found.map_or(HerdrApp::NotFound, HerdrApp::Found)
}

/// The Herdr app, when it was found ([`look_for_herdr_app`], which also tells
/// "not there" from "not looked for").
pub fn herdr_app(place: &Place<'_>) -> Option<PathBuf> {
    match look_for_herdr_app(place) {
        HerdrApp::Found(app) => Some(app),
        HerdrApp::NotFound | HerdrApp::NotLookedFor => None,
    }
}

/// Who starts the engine, picked from whether the Herdr app is there:
/// `external` when it is (the app starts it), `self` when it is not. Also
/// the app that was found.
pub fn pick_engine_start(place: &Place<'_>) -> (EngineStart, Option<PathBuf>) {
    match herdr_app(place) {
        Some(app) => (EngineStart::External, Some(app)),
        None => (EngineStart::Own, None),
    }
}
