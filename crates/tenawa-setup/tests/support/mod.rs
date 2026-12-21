//! Shared test helpers: a scratch computer (a scratch home, a scratch
//! `PATH` folder that holds only stand-ins, scratch tenawa folders) and a
//! boundary that records what it is asked and answers what the test says.
//!
//! No test here reaches the real home, a real program of this computer
//! that setup would call, or the network.
#![allow(dead_code, clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use tenawa_core::names::Dirs;
use tenawa_setup::{Arch, Boundary, Call, FetchError, Os, Place, Platform, Ran, RunError};

/// The user id the scratch computer's person has: whoever runs the tests,
/// who owns the scratch files (`{UID}` in a text, `UID.get()` as a number).
pub const UID: Uid = Uid;

/// See [`UID`].
#[derive(Debug, Clone, Copy)]
pub struct Uid;

impl Uid {
    pub fn get(self) -> u32 {
        use std::os::unix::fs::MetadataExt;
        fs::metadata(env!("CARGO_TARGET_TMPDIR")).unwrap().uid()
    }
}

impl std::fmt::Display for Uid {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.get())
    }
}

/// A scratch computer, deleted when dropped.
pub struct Scratch {
    root: PathBuf,
}

impl Scratch {
    pub fn new() -> Scratch {
        static COUNTER: AtomicU64 = AtomicU64::new(0);
        let name = format!("setup-{}-{}", std::process::id(), COUNTER.fetch_add(1, Ordering::Relaxed));
        let root = Path::new(env!("CARGO_TARGET_TMPDIR")).join(name);
        let _ = fs::remove_dir_all(&root);
        for folder in ["home", "bin", "apps", "tenawa"] {
            fs::create_dir_all(root.join(folder)).unwrap();
        }
        // Cargo's folder may be reached through a link: tests compare real paths.
        Scratch { root: fs::canonicalize(&root).unwrap() }
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    pub fn home(&self) -> PathBuf {
        self.root.join("home")
    }

    /// The one folder of the scratch `PATH`.
    pub fn bin(&self) -> PathBuf {
        self.root.join("bin")
    }

    /// The folder the Herdr app is looked for below.
    pub fn apps(&self) -> PathBuf {
        self.root.join("apps")
    }

    /// tenawa's folders, next to the home (they are not there until
    /// something makes them): what is in the home is then only what setup
    /// put there.
    pub fn dirs(&self) -> Dirs {
        Dirs { config: self.root.join("tenawa").join("config"), data: self.root.join("tenawa").join("data") }
    }

    /// tenawa's folders where they are by default: inside the home.
    pub fn home_dirs(&self) -> Dirs {
        Dirs {
            config: self.home().join(".config").join("tenawa"),
            data: self.home().join(".local").join("share").join("tenawa"),
        }
    }

    /// The path the scratch computer's tenawa program has (no file is there).
    pub fn tenawa(&self) -> PathBuf {
        self.root.join("opt").join("tenawa")
    }

    /// Put a stand-in for the program `name` on the scratch `PATH`: a file
    /// that may be run. (With the recording boundary nothing ever runs it.)
    pub fn stand_in(&self, name: &str) -> PathBuf {
        self.script(name, "exit 0\n")
    }

    /// Put a shell script named `name` on the scratch `PATH`.
    pub fn script(&self, name: &str, body: &str) -> PathBuf {
        let path = self.bin().join(name);
        write_program(&path, &format!("#!/bin/sh\n{body}"));
        path
    }

    /// The environment of the scratch computer: its `PATH` and `HOME`,
    /// and `more`.
    pub fn env(&self, more: &[(&str, &str)]) -> BTreeMap<String, String> {
        let mut env = BTreeMap::from([
            ("PATH".to_string(), self.bin().display().to_string()),
            ("HOME".to_string(), self.home().display().to_string()),
        ]);
        env.extend(more.iter().map(|(key, value)| ((*key).to_string(), (*value).to_string())));
        env
    }

    /// The scratch computer as setup sees it.
    pub fn place<'a>(
        &self,
        env: &'a dyn Fn(&str) -> Option<String>,
        boundary: &'a dyn Boundary,
        os: Os,
    ) -> Place<'a> {
        Place {
            home: self.home(),
            env,
            dirs: self.dirs(),
            program: self.tenawa(),
            platform: Platform { os, arch: Arch::Aarch64 },
            uid: UID.get(),
            apps_root: self.apps(),
            boundary,
        }
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
    }
}

/// Write a file that may be run. A child process writes it and sets its
/// mode (`tenawa_testkit::write_program`), and it has ended when this
/// returns: this process never holds the file open for writing. A file
/// written by this process and run straight away is refused on Linux with
/// `Text file busy` when a program started by another thread of the test
/// holds a copy of the open handle.
pub fn write_program(path: &Path, text: &str) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    tenawa_testkit::write_program(path, text).unwrap();
}

/// The permission bits of a file.
pub fn mode_of(path: &Path) -> u32 {
    fs::metadata(path).unwrap().permissions().mode() & 0o7777
}

/// Every file, link and folder below `root`, as paths relative to it,
/// with what a file holds: what a folder looks like, for comparing.
pub fn tree(root: &Path) -> BTreeMap<String, String> {
    let mut found = BTreeMap::new();
    let mut pending = vec![root.to_path_buf()];
    while let Some(folder) = pending.pop() {
        for entry in fs::read_dir(&folder).unwrap() {
            let path = entry.unwrap().path();
            let name = path.strip_prefix(root).unwrap().display().to_string();
            let meta = fs::symlink_metadata(&path).unwrap();
            if meta.file_type().is_symlink() {
                found.insert(name, format!("link to {}", fs::read_link(&path).unwrap().display()));
            } else if meta.is_dir() {
                found.insert(format!("{name}/"), String::new());
                pending.push(path);
            } else {
                found.insert(name, String::from_utf8_lossy(&fs::read(&path).unwrap()).into_owned());
            }
        }
    }
    found
}

/// A program that ended with exit code 0 and wrote `stdout`.
pub fn said(stdout: &str) -> Ran {
    Ran { code: Some(0), stdout: stdout.to_string(), stderr: String::new() }
}

/// A program that ended with `code` and wrote `stderr`.
pub fn failed(code: i32, stderr: &str) -> Ran {
    Ran { code: Some(code), stdout: String::new(), stderr: stderr.to_string() }
}

/// What "another program" does to a file that is about to be replaced.
pub type Meanwhile<'a> = Box<dyn Fn(&Path) + 'a>;

/// What a run answers: from `<name> <arguments>` and the call itself.
type Answer<'a> = Box<dyn Fn(&str, &Call) -> Result<Ran, RunError> + 'a>;

/// A boundary that records every run and every fetch, and answers what
/// the test's `answer` says. Nothing is really run or fetched.
pub struct Fake<'a> {
    /// `<program's file name> <arguments>`, one per run.
    pub runs: RefCell<Vec<String>>,
    /// The calls as they were made.
    pub calls: RefCell<Vec<Call>>,
    /// The addresses that were fetched.
    pub fetched: RefCell<Vec<String>>,
    /// What an address gives.
    pub pages: RefCell<BTreeMap<String, Vec<u8>>>,
    /// What "another program" does to a start-up file between the look at
    /// it and its replacement (nothing unless a test puts something here).
    pub meanwhile: RefCell<Option<Meanwhile<'a>>>,
    answer: Answer<'a>,
}

impl<'a> Fake<'a> {
    /// A boundary whose runs answer `answer(<name> <arguments>, call)`.
    pub fn new(answer: impl Fn(&str, &Call) -> Result<Ran, RunError> + 'a) -> Fake<'a> {
        Fake {
            runs: RefCell::default(),
            calls: RefCell::default(),
            fetched: RefCell::default(),
            pages: RefCell::default(),
            meanwhile: RefCell::new(None),
            answer: Box::new(answer),
        }
    }

    /// A boundary every run of which ends well and says nothing.
    pub fn quiet() -> Fake<'static> {
        Fake::new(|_, _| Ok(said("")))
    }

    /// A boundary that nothing may reach.
    pub fn untouched() -> Fake<'static> {
        Fake::new(|line, _| panic!("nothing was to be run, but `{line}` was"))
    }

    pub fn serve(&self, url: &str, bytes: &[u8]) {
        self.pages.borrow_mut().insert(url.to_string(), bytes.to_vec());
    }

    pub fn runs(&self) -> Vec<String> {
        self.runs.borrow().clone()
    }

    /// Forget what was recorded so far.
    pub fn clear(&self) {
        self.runs.borrow_mut().clear();
        self.calls.borrow_mut().clear();
        self.fetched.borrow_mut().clear();
    }
}

impl Boundary for Fake<'_> {
    fn run(&self, call: &Call) -> Result<Ran, RunError> {
        let name = call.program.file_name().unwrap().to_string_lossy().into_owned();
        let line = format!("{name} {}", call.args.join(" ")).trim_end().to_string();
        self.runs.borrow_mut().push(line.clone());
        self.calls.borrow_mut().push(call.clone());
        (self.answer)(&line, call)
    }

    fn before_replace(&self, file: &Path) {
        if let Some(meanwhile) = self.meanwhile.borrow().as_ref() {
            meanwhile(file);
        }
    }

    fn fetch(&self, url: &str, max_bytes: usize) -> Result<Vec<u8>, FetchError> {
        self.fetched.borrow_mut().push(url.to_string());
        match self.pages.borrow().get(url) {
            Some(bytes) if bytes.len() > max_bytes => Err(FetchError::TooLarge(max_bytes)),
            Some(bytes) => Ok(bytes.clone()),
            None => Err(FetchError::Failed("it answered with HTTP status 404".to_string())),
        }
    }
}
