//! A Windows computer for the tests of the setup commands, on every operating system: scratch
//! folders, a `PATH` that holds only a folder of the test, and a `reg.exe` (and, where a test puts
//! it there, a `tailscale.exe`) that lives in this
//! process and answers as the real one was seen to (`crates/tenawa-setup/tests/windows_run_value.rs`
//! has the fuller one, with its faults). Nothing here can reach a registry, run a program or fetch
//! an address.

use super::testing::{process, run_line};
use crate::process::{Pretend, Process};
use std::collections::BTreeMap;
use std::fs;
use std::path::{MAIN_SEPARATOR, Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use tenawa_core::names::Dirs;
use tenawa_setup::engine::RELEASES_ENV;
use tenawa_setup::{Arch, Boundary, Call, FetchError, Os, Place, Platform, Ran, RunError};

/// Where every computer made up here is told the engine's releases are: a file that is not there. Should the
/// commands ever be handed the real way to fetch instead of the stand-in, nothing can be downloaded by it.
pub(crate) const NO_RELEASES: &str = "file:///tnw-test-no-releases-here";

/// What happened, in order: `reg query`, `reg add`, `reg delete`, `engine --version`, `fetch <url>` and
/// whatever a test adds.
#[derive(Clone, Default)]
pub(crate) struct Log(Arc<Mutex<Vec<String>>>);

impl Log {
    pub(crate) fn borrow(&self) -> MutexGuard<'_, Vec<String>> {
        self.0.lock().unwrap()
    }

    pub(crate) fn borrow_mut(&self) -> MutexGuard<'_, Vec<String>> {
        self.borrow()
    }
}

/// A switch of the stand-in.
#[derive(Default)]
pub(crate) struct Switch(AtomicBool);

impl Switch {
    pub(crate) fn set(&self, on: bool) {
        self.0.store(on, Ordering::SeqCst);
    }

    pub(crate) fn get(&self) -> bool {
        self.0.load(Ordering::SeqCst)
    }
}

/// The programs and addresses of the computer: what the commands run goes here and nowhere else.
#[derive(Default)]
pub(crate) struct StandIn {
    /// The data of the value `tenawa`, if there is one.
    value: Mutex<Option<String>>,
    /// Every call of `reg.exe` ends with 1, as a failing one does.
    pub(crate) no_answer: Switch,
    /// An `add` ends with 1 and writes nothing, as far as this computer knows.
    pub(crate) add_fails: Switch,
    /// The next `add` is done and reported, and every call after it ends with 1.
    pub(crate) silent_after_a_change: Switch,
    /// A file or folder another account may write.
    others: Mutex<Option<PathBuf>>,
    /// The line of the value `Path` that `reg query` shows for the account's environment (its type and data,
    /// as in `REG_EXPAND_SZ    C:\\x`) and for the machine's. `None`: the query ends with 1.
    pub(crate) user_path: Mutex<Option<String>>,
    pub(crate) machine_path: Mutex<Option<String>>,
    /// Tailscale's funnel to the service's port is on.
    pub(crate) funnel: Switch,
    /// The command that turns the funnel off ends well and leaves it.
    pub(crate) keeps_the_funnel: Switch,
    /// Tailscale is signed out: it shows nothing served, whatever is.
    pub(crate) signed_out: Switch,
    pub(crate) log: Log,
}

impl StandIn {
    pub(crate) fn set(&self, data: &str) {
        *self.value.lock().unwrap() = Some(data.to_string());
    }

    pub(crate) fn others_may_write(&self, path: &Path) {
        *self.others.lock().unwrap() = Some(path.to_path_buf());
    }

    pub(crate) fn value(&self) -> Option<String> {
        self.value.lock().unwrap().clone()
    }
}

pub(crate) struct Computer {
    scratch: super::testing::Scratch,
    env: BTreeMap<String, String>,
    /// tenawa's data folder in [`Computer::with`].
    data: PathBuf,
    stand_in: Arc<StandIn>,
    /// Where the program lies, when not at its usual place.
    program: Option<PathBuf>,
}

impl std::ops::Deref for Computer {
    type Target = StandIn;

    fn deref(&self) -> &StandIn {
        &self.stand_in
    }
}

impl Computer {
    pub(crate) fn new(name: &str) -> Computer {
        let scratch = super::testing::Scratch::new(&format!("win-{name}"));
        let data = scratch.0.join("data");
        let mut computer =
            Computer { scratch, env: BTreeMap::new(), data, stand_in: Arc::default(), program: None };
        computer.program_file(&computer.root().join("bin").join("reg.exe"));
        computer.program_file(&computer.program());
        let path = format!("{}{MAIN_SEPARATOR}", computer.root().join("bin").display());
        computer.env("PATH", &path);
        computer.env(RELEASES_ENV, NO_RELEASES);
        computer
    }

    /// This computer as a process is told of it.
    pub(crate) fn pretend(&self) -> Pretend {
        Pretend { os: "windows", arch: "x86_64", boundary: self.stand_in.clone() }
    }

    /// `tenawa <words>` run for this computer, with its folders in the scratch folder: the exit code, the
    /// standard output and the error output.
    pub(crate) fn line(&self, words: &[&str]) -> (u8, String, String) {
        run_line(&self.process(words))
    }

    /// The process [`Computer::line`] runs `words` as.
    pub(crate) fn process(&self, words: &[&str]) -> Process {
        let mut process = process(words);
        let text = |folder: &str| self.root().join(folder).display().to_string();
        let mut env = self.env.clone();
        env.entry("LOCALAPPDATA".to_string()).or_insert_with(|| text("localappdata"));
        env.insert("HOME".to_string(), text("home"));
        env.insert("USERPROFILE".to_string(), text("home"));
        process.env = env.into_iter().collect();
        process.program = Some(self.program());
        process.computer = Some(self.pretend());
        process
    }

    fn root(&self) -> &Path {
        &self.scratch.0
    }

    pub(crate) fn program_file(&self, path: &Path) {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        // (Should the real way to run a program ever reach this file, a shell may run it: it ends at once.)
        fs::write(path, "exit 1\n# a stand-in that nothing runs\n").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
        }
    }

    /// An engine in the folder of its own installer only, under a `LOCALAPPDATA` of this computer. It is
    /// asked nothing but its version, which the stand-in answers without running it.
    pub(crate) fn engine_in_its_own_folder(&mut self) {
        let local = self.root().join("localappdata");
        self.env("LOCALAPPDATA", &local.display().to_string());
        self.program_file(&tenawa_core::engine::windows_install_dir(&local).join("herdr-core.exe"));
    }

    /// A data folder whose parent is a file, so that tenawa's folders cannot be made.
    pub(crate) fn data_behind_a_file(&mut self) {
        fs::write(self.root().join("a-file"), "").unwrap();
        self.data = self.root().join("a-file").join("data");
    }

    /// Where the engine's installer puts it on this computer.
    pub(crate) fn engine_folder(&self) -> PathBuf {
        tenawa_core::engine::windows_install_dir(&self.root().join("localappdata"))
    }

    /// Windows' own `tar.exe` on the `PATH`, without which nothing is fetched.
    pub(crate) fn with_the_tar_of_windows(&mut self) {
        let system = self.root().join("Windows");
        self.program_file(&system.join("System32").join("tar.exe"));
        let path = format!(
            "{}{MAIN_SEPARATOR};{}{MAIN_SEPARATOR}",
            self.root().join("bin").display(),
            system.join("System32").display()
        );
        self.env("SystemRoot", &system.display().to_string());
        self.env("PATH", &path);
        let local = self.root().join("localappdata");
        self.env("LOCALAPPDATA", &local.display().to_string());
    }

    /// A `tailscale.exe` on the `PATH`, answered by the stand-in.
    pub(crate) fn with_tailscale(&mut self) {
        self.program_file(&self.root().join("bin").join("tailscale.exe"));
    }

    /// The one folder of the `PATH`.
    pub(crate) fn folder_on_path(&self) -> PathBuf {
        self.root().join("bin")
    }

    pub(crate) fn env(&mut self, key: &str, value: &str) {
        self.env.insert(key.to_string(), value.to_string());
    }

    pub(crate) fn program(&self) -> PathBuf {
        self.program.clone().unwrap_or_else(|| self.root().join("opt").join("tenawa.exe"))
    }

    /// The program lies where `npm install -g` puts it, below `folder` (made here, with the command npm
    /// writes beside `node_modules` when `with_the_command`).
    pub(crate) fn installed_below(&mut self, folder: &Path, with_the_command: bool) {
        let package = folder.join("node_modules").join("tenawa-win32-x64").join("bin");
        self.program = Some(package.join("tenawa.exe"));
        self.program_file(&package.join("tenawa.exe"));
        if with_the_command {
            fs::write(folder.join("tenawa.cmd"), "").unwrap();
        }
    }

    pub(crate) fn root_folder(&self) -> PathBuf {
        self.root().to_path_buf()
    }

    /// The text the value holds for this computer's tenawa.
    pub(crate) fn command(&self) -> String {
        format!("\"{}\" serve --detach", self.program().display())
    }

    pub(crate) fn with<T>(&self, work: impl FnOnce(&Place<'_>) -> T) -> T {
        let env = |key: &str| self.env.get(key).cloned();
        work(&Place {
            home: self.root().join("home"),
            env: &env,
            dirs: Dirs { config: self.root().join("config"), data: self.data.clone() },
            program: self.program(),
            platform: Platform { os: Os::Windows, arch: Arch::X86_64 },
            uid: 0,
            apps_root: self.root().join("apps"),
            boundary: self.stand_in.as_ref(),
        })
    }
}

impl StandIn {
    /// Tailscale as far as setup asks it: one computer that is signed in, whose funnel forwards
    /// to the port 8362 once it was turned on.
    fn tailscale(&self, line: &str) -> Result<Ran, RunError> {
        self.log.borrow_mut().push(format!("tailscale {line}"));
        let stdout = match line {
            "status --json" => {
                let state = if self.signed_out.get() { "NeedsLogin" } else { "Running" };
                format!("{{\"BackendState\":\"{state}\"}}\r\n")
            }
            "funnel status --json" if self.funnel.get() && !self.signed_out.get() => concat!(
                r#"{"TCP":{"443":{"HTTPS":true}},"Web":{"box.tail1234.ts.net:443":{"Handlers":"#,
                r#"{"/":{"Proxy":"http://127.0.0.1:8362"}}}},"AllowFunnel":{"box.tail1234.ts.net:443":true}}"#
            )
            .to_string(),
            "funnel status --json" => "{}\r\n".to_string(),
            "funnel --bg 8362" => {
                self.funnel.set(true);
                String::new()
            }
            "funnel --https=443 --set-path=/ off" => {
                self.funnel.set(self.keeps_the_funnel.get());
                String::new()
            }
            other => panic!("unexpected tailscale call {other:?}"),
        };
        Ok(Ran { code: Some(0), stdout, stderr: String::new() })
    }
}

impl Boundary for StandIn {
    fn run(&self, call: &Call) -> Result<Ran, RunError> {
        if call.program.file_name().unwrap() == "herdr-core.exe" {
            assert_eq!(call.args, ["--version"], "the engine is only asked its version");
            self.log.borrow_mut().push("engine --version".to_string());
            return Ok(Ran { code: Some(0), stdout: "hc 0.1.21\r\n".to_string(), stderr: String::new() });
        }
        if call.program.file_name().unwrap() == "tailscale.exe" {
            return self.tailscale(&call.args.join(" "));
        }
        assert_eq!(call.program.file_name().unwrap(), "reg.exe", "only reg.exe and the engine are run");
        let words: Vec<&str> = call.args.iter().map(String::as_str).collect();
        self.log.borrow_mut().push(format!("reg {}", words[0]));
        let ran = |code: i32, stdout: String| Ok(Ran { code: Some(code), stdout, stderr: String::new() });
        if self.no_answer.get() {
            return ran(1, String::new());
        }
        let line = |data: &str| format!("    tenawa    REG_SZ    {data}\r\n");
        match words.as_slice() {
            ["query", key, "/v", "Path"] => {
                let (held, shown) = match key.starts_with("HKCU") {
                    true => (&self.user_path, r"HKEY_CURRENT_USER\Environment"),
                    false => (&self.machine_path, r"HKEY_LOCAL_MACHINE\SYSTEM\Environment"),
                };
                match held.lock().unwrap().as_deref() {
                    Some(value) => ran(0, format!("\r\n{shown}\r\n    Path    {value}\r\n\r\n")),
                    None => ran(1, String::new()),
                }
            }
            ["query", _] => ran(0, self.value().as_deref().map(line).unwrap_or_default()),
            ["query", _, "/f", text, "/d", "/e", "/c"] => match self.value().as_deref() {
                Some(data) if data == *text => ran(0, line(data)),
                _ => ran(1, String::new()),
            },
            ["add", _, "/v", "tenawa", "/d", _, "/f"] if self.add_fails.get() => ran(1, String::new()),
            ["add", _, "/v", "tenawa", "/d", data, "/f"] => {
                self.set(data);
                self.no_answer.set(self.silent_after_a_change.get());
                ran(0, String::new())
            }
            ["delete", _, "/v", "tenawa", "/f"] => {
                *self.value.lock().unwrap() = None;
                ran(0, String::new())
            }
            other => panic!("unexpected reg call {other:?}"),
        }
    }

    fn fetch(&self, url: &str, _max_bytes: usize) -> Result<Vec<u8>, FetchError> {
        self.log.borrow_mut().push(format!("fetch {url}"));
        Err(FetchError::Failed("the stand-in has no address".to_string()))
    }

    fn writable_by_others(&self, path: &Path) -> std::io::Result<bool> {
        Ok(self.others.lock().unwrap().as_deref() == Some(path))
    }
}
