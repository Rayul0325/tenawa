//! The isolated engine space on Windows (decision 0100).
//!
//! One scratch folder under `%TEMP%` (or `TENAWA_TEST_TMP`) holds the space: its
//! engine session `tw<hex>` (its own named pipe `herdr-core-<user>-tw<hex>.sock`,
//! its state), a scratch home, scratch tenawa folders, and a folder for every
//! variable the engine writes in (`XDG_*`, `APPDATA`, `LOCALAPPDATA`; the
//! `USERPROFILE` stays the real one, as in the probe). Every engine command goes through the guard
//! `tnw-engine-guard` (see [`crate::guard`]): the space calls the guard and the
//! guard calls the real engine, never the other way and never the engine
//! directly. Dropping the space stops its engine (`server stop`, and by
//! process id as the last resort) and deletes the folder.
//!
//! Only the guard and the engine program are looked for outside the space:
//! the guard next to the test programs (`target/<profile>/`), the engine
//! program from `TENAWA_TEST_HC` (a path) or `herdr-core.exe` on `PATH`.

use crate::guard::{
    ENV_ENGINE, ENV_ROOT, ENV_SESSION, bounded, find_guard_above, is_engine_pipe_of, passed_through,
};
use crate::rig::{self, RigError, TokenKind, lowered, number_after, spawn_lock, step};
use std::collections::BTreeMap;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

/// Names the engine program for tests (default: `herdr-core.exe` on `PATH`).
pub const ENV_ENGINE_PROGRAM: &str = "TENAWA_TEST_HC";
/// Overrides where scratch folders are created.
pub const ENV_TMP: &str = "TENAWA_TEST_TMP";

const ROOT_PREFIX: &str = "tnw-";
const SESSION_PREFIX: &str = "tw";
const PIPE_FOLDER: &str = r"\\.\pipe\";

static COUNTER: AtomicU64 = AtomicU64::new(0);

/// One isolated engine space. See the module documentation.
#[derive(Debug)]
pub struct EngineSpace {
    root: PathBuf,
    session: String,
    /// The process id the engine said it had (information only: nothing is ended by it).
    engine_pid: Option<u32>,
    /// The engine's process, as a handle this space holds, confirmed to be the engine it started: the only way
    /// an engine is ended by force.
    engine_process: Option<lowered::EngineProcess>,
    /// Why `engine_process` is not there when the engine said its process id (for the failure text).
    engine_note: Option<String>,
    /// The name (in the pipe folder) of the pipe the held engine process was found by.
    engine_pipe: Option<String>,
    /// The kind of token the last lowered start of the engine ran with.
    engine_token: Option<TokenKind>,
    guard: PathBuf,
    engine: PathBuf,
}

impl EngineSpace {
    /// Create the scratch folders. The engine is **not** started (use this to
    /// test behavior while the engine is down).
    ///
    /// The two folders of tenawa (`config_dir()` and `data_dir()`) are **not** made here: on a runner this process
    /// is elevated, so a folder it makes belongs to the Administrators group and has an inherited access list, which
    /// the store of tenawa refuses (decision 0101). The store makes them, owned by the account; until it has, they
    /// are not there.
    pub fn new() -> io::Result<EngineSpace> {
        let guard = find_guard_above(&std::env::current_exe()?)?;
        let program = std::env::var(ENV_ENGINE_PROGRAM)
            .ok()
            .filter(|name| !name.is_empty())
            .unwrap_or_else(|| "herdr-core".to_string());
        let engine = find_program(&program).ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::NotFound,
                format!("engine program `{program}` not found; set {ENV_ENGINE_PROGRAM} to herdr-core.exe or put it on PATH"),
            )
        })?;
        let base = std::env::var(ENV_TMP)
            .ok()
            .filter(|dir| !dir.is_empty())
            .map_or_else(std::env::temp_dir, PathBuf::from);
        let id = unique_id();
        let root = base.join(format!("{ROOT_PREFIX}{id}"));
        let session = format!("{SESSION_PREFIX}{id}");
        for dir in ["home", "state", "config", "data", "cache", "run", "tmp", "appdata", "localappdata"] {
            fs::create_dir_all(root.join(dir))?;
        }
        Ok(EngineSpace {
            root,
            session,
            engine_pid: None,
            engine_process: None,
            engine_note: None,
            engine_pipe: None,
            engine_token: None,
            guard,
            engine,
        })
    }

    /// [`EngineSpace::new`] plus a running engine.
    pub fn start() -> io::Result<EngineSpace> {
        let mut space = EngineSpace::new()?;
        space.start_engine()?;
        Ok(space)
    }

    /// Start this space's engine (no-op when it already answers). A failure says why as far as
    /// the space can tell: the guard's exit code, what the engine printed, the end of its log.
    pub fn start_engine(&mut self) -> io::Result<()> {
        if self.engine_running() {
            return Ok(());
        }
        let begun = SystemTime::now();
        let output = output_of(self.hc().args(["server", "start", "--json"]).stdin(Stdio::null()))?;
        if !output.status.success() {
            return Err(io::Error::other(format!(
                "isolated engine did not start: the guard exited with {:?} (97 is a refusal of the guard)\n{}",
                output.status.code(),
                self.diagnosis_with(&output)
            )));
        }
        self.engine_pid = number_after(&String::from_utf8_lossy(&output.stdout), "\"pid\":");
        if wait_until(Duration::from_secs(20), || self.engine_running()) {
            self.hold_engine(begun);
            return Ok(());
        }
        Err(io::Error::other(format!(
            "isolated engine started (the guard exited with 0) but its pipe never appeared within 20 s\n{}",
            self.diagnosis_with(&output)
        )))
    }

    /// Start this space's engine as an ordinary process of the account, through the rig (see
    /// [`crate::rig`]): the guard is run with a token whose Administrators group is deny-only, whose
    /// default owner is the account and whose integrity level is Medium, so that the engine's pipe
    /// is the account's and carries no High label. The engine is still run only through the guard,
    /// with the session and the folders of this space; stopping it is the same as for an engine
    /// started the ordinary way (this process, elevated, can reach it).
    ///
    /// # Errors
    ///
    /// The step of the rig that failed, or `engine-start` when the guard or the engine did not do
    /// what a start does (with the guard's exit code, what was printed and the end of the log).
    pub fn start_engine_lowered(&mut self) -> Result<(), RigError> {
        if self.engine_running() {
            return Ok(());
        }
        let scratch = self.root.join("rig");
        fs::create_dir_all(&scratch).map_err(|error| {
            RigError::new(step::FILES, format!("cannot make {}: {error}", scratch.display()))
        })?;
        let args = ["server", "start", "--json"].map(str::to_string);
        let begun = SystemTime::now();
        let started = lowered::run(&lowered::Spec {
            program: &self.guard,
            args: &args,
            env: &self.guard_env(),
            cwd: &self.root,
            scratch: &scratch,
            label: "engine-start",
            limit: Duration::from_secs(60),
        });
        let report = match started {
            Ok(report) => {
                self.engine_token = Some(report.token);
                report
            }
            Err(error) => {
                // A guard that did not end in time was ended with what it started (`run`); what the
                // space's own session still has is ended by the name of the session.
                let _ = self.stop_engine();
                return Err(error);
            }
        };
        self.engine_pid = number_after(&report.stdout, "\"pid\":");
        if report.exit_code != 0 {
            // Whatever the guard said, the engine it started (if it did) is this space's: when its pipe is
            // there, the process that serves it is held (and confirmed), which is the only way an engine is
            // ended by force.
            self.hold_engine(begun);
            let said = format!(
                "the guard exited with {} (97 is a refusal of the guard); stdout: {}; stderr: {}; {}",
                report.exit_text(),
                bounded(&report.stdout, 600),
                bounded(&report.stderr, 600),
                self.diagnosis()
            );
            // The guard has ended, and nothing is ended by its number. What it may have started is ended
            // through `server stop` addressed to this space's session, and, when the engine said its process
            // id and it was confirmed, through the handle to it.
            let _ = self.stop_engine();
            self.end_held();
            return Err(RigError::new(step::ENGINE_START, said));
        }
        if wait_until(Duration::from_secs(20), || self.engine_running()) {
            self.hold_engine(begun);
            return Ok(());
        }
        let said = format!(
            "the engine started (the guard exited with 0) but its pipe never appeared within 20 s; {}",
            self.diagnosis()
        );
        let _ = self.stop_engine();
        self.end_held();
        Err(RigError::new(step::ENGINE_START, said))
    }

    /// Ask the kernel which process serves the pipe of this space (found by the name of its session), open a
    /// handle to that process at once, and keep it only when it is confirmed to be the engine this space started: it
    /// serves the pipe, its image is the engine program, and it was created at or after the start began. Otherwise
    /// nothing will be ended by a process id, and the reason is kept for the failure text. The process id the
    /// engine said of itself (`engine_pid`) is information and is not used.
    fn hold_engine(&mut self, begun: SystemTime) {
        self.engine_process = None;
        self.engine_note = None;
        self.engine_pipe = None;
        let session = self.session.clone();
        let Some(name) = pipe_names().into_iter().find(|name| is_engine_pipe_of(name, &session)) else {
            self.engine_note =
                Some("no pipe of the session of this space was there to ask who serves it".to_string());
            return;
        };
        match lowered::EngineProcess::open_serving(&name, &self.engine, rig::creation_floor(begun)) {
            Ok(held) => {
                self.engine_process = Some(held);
                self.engine_pipe = Some(name);
            }
            Err(why) => {
                self.engine_note = Some(why);
                self.engine_pipe = Some(name);
            }
        }
    }

    /// The process id of the engine the space holds a handle to (the one that serves its pipe), when it holds one.
    pub fn engine_process_id(&self) -> Option<u32> {
        self.engine_process.as_ref().map(lowered::EngineProcess::pid)
    }

    /// Whether the engine process this space holds has ended, waiting at most `wait` (`None` when it holds none).
    /// This is how a test sees that an engine is gone without a kill by number.
    pub fn engine_has_ended(&self, wait: Duration) -> Option<bool> {
        self.engine_process.as_ref().map(|held| held.has_ended(wait))
    }

    /// Whether the pipe the held engine was found by is gone: opening its name says "not found" (`None` when no pipe
    /// was found; `Err` for any other answer).
    pub fn engine_pipe_gone(&self) -> Option<Result<bool, String>> {
        self.engine_pipe.as_deref().map(lowered::pipe_is_gone)
    }

    /// Why no engine process is held, when the space learned of a pipe and could not confirm its server.
    pub fn engine_note(&self) -> Option<&str> {
        self.engine_note.as_deref()
    }

    /// End the engine process this space holds a handle to, if it holds one (the confirmed engine it started):
    /// the only way an engine is ended by force.
    fn end_held(&mut self) {
        if let Some(held) = self.engine_process.take() {
            held.end_tree();
        }
    }

    /// What there is to say about this space's engine: its pipes now, and the end of its log.
    pub fn diagnosis(&self) -> String {
        let pipes: Vec<String> =
            pipe_names().into_iter().filter(|name| name.starts_with("herdr-core-")).collect();
        let log = self.root.join("state").join("herdr-core").join(&self.session).join("core.log");
        let tail = fs::read_to_string(&log)
            .map_or_else(|error| format!("(no core.log: {error})"), |text| bounded(&text, 2000));
        format!("session {}; engine pipes now: {pipes:?}; end of core.log:\n{tail}", self.session)
    }

    fn diagnosis_with(&self, output: &Output) -> String {
        format!(
            "stdout: {}\nstderr: {}\n{}",
            bounded(&String::from_utf8_lossy(&output.stdout), 2000),
            bounded(&String::from_utf8_lossy(&output.stderr), 2000),
            self.diagnosis()
        )
    }

    /// Stop this space's engine and everything running in it.
    pub fn stop_engine(&mut self) -> io::Result<()> {
        if self.engine_running() {
            let _ = output_of(self.hc().args(["server", "stop", "--json"]).stdin(Stdio::null()));
        }
        let stopped = wait_until(Duration::from_secs(15), || !self.engine_running());
        if !stopped {
            self.end_held();
        }
        self.engine_pid = None;
        if stopped || wait_until(Duration::from_secs(5), || !self.engine_running()) {
            Ok(())
        } else {
            Err(io::Error::other(format!(
                "isolated engine did not stop; it was not ended by a process id{}",
                self.engine_note.as_ref().map_or_else(String::new, |why| format!(" ({why})"))
            )))
        }
    }

    /// Whether this space's engine has its pipe. Only the names in the pipe folder are looked at:
    /// nothing is opened and nothing is sent.
    pub fn engine_running(&self) -> bool {
        pipe_names().iter().any(|name| is_engine_pipe_of(name, &self.session))
    }

    /// The kind of token the last lowered start of the engine ran with (`None` before one, or for an engine started
    /// the ordinary way).
    pub fn engine_token(&self) -> Option<TokenKind> {
        self.engine_token
    }

    /// The engine's process id, when this space started it.
    pub fn engine_pid(&self) -> Option<u32> {
        self.engine_pid
    }

    /// The scratch folder holding everything of this space.
    pub fn root(&self) -> &Path {
        &self.root
    }

    /// The isolated engine session name (`HC_SESSION`).
    pub fn session(&self) -> &str {
        &self.session
    }

    /// What stands for the engine's socket: the path that means "the pipe
    /// `herdr-core-<anything>-<session>.sock`" (the engine's pipe name is not
    /// computed: see `tenawa_engine::pipe_trust`).
    pub fn socket_path(&self) -> PathBuf {
        PathBuf::from(rig::engine_socket_pattern(&self.session))
    }

    /// Scratch home for tenawa processes and for programs in test terminals.
    pub fn home(&self) -> PathBuf {
        self.root.join("home")
    }

    /// Scratch tenawa config folder (`TENAWA_CONFIG_DIR`). It is not there until the store of tenawa makes it.
    pub fn config_dir(&self) -> PathBuf {
        self.root.join("tenawa-config")
    }

    /// Scratch tenawa data folder (`TENAWA_DATA_DIR`). It is not there until the store of tenawa makes it.
    pub fn data_dir(&self) -> PathBuf {
        self.root.join("tenawa-data")
    }

    /// The guard that stands in for `hc`. It only ever reaches this space.
    pub fn hc_path(&self) -> PathBuf {
        self.guard.clone()
    }

    /// `PATH` for test processes: the one of this process, as it is.
    pub fn path_var(&self) -> String {
        std::env::var("PATH").unwrap_or_default()
    }

    /// The complete environment for a process under test (a tenawa program, a
    /// shell, a helper). Use it with `Command::env_clear()`; never let a test
    /// process inherit the developer's environment. From the real environment come only the
    /// machine-level variables of [`PASSED_THROUGH`], as they are (`USERPROFILE` too: the space
    /// does not move the profile; the probe never did, and with the variables below the engine
    /// started and kept to its folders). Everything that names a session, a pipe, a folder of
    /// the engine or of tenawa is the space's.
    pub fn env(&self) -> BTreeMap<String, String> {
        let text = |path: PathBuf| path.display().to_string();
        let mut env = passed_through(|name| std::env::var(name).ok());
        env.extend([
            ("HOME".to_string(), text(self.home())),
            ("APPDATA".to_string(), text(self.root.join("appdata"))),
            ("LOCALAPPDATA".to_string(), text(self.root.join("localappdata"))),
            ("TEMP".to_string(), text(self.root.join("tmp"))),
            ("TMP".to_string(), text(self.root.join("tmp"))),
            ("HC_SESSION".to_string(), self.session.clone()),
            ("XDG_STATE_HOME".to_string(), text(self.root.join("state"))),
            ("XDG_CONFIG_HOME".to_string(), text(self.root.join("config"))),
            ("XDG_DATA_HOME".to_string(), text(self.root.join("data"))),
            ("XDG_CACHE_HOME".to_string(), text(self.root.join("cache"))),
            ("XDG_RUNTIME_DIR".to_string(), text(self.root.join("run"))),
            ("TENAWA_CONFIG_DIR".to_string(), text(self.config_dir())),
            ("TENAWA_DATA_DIR".to_string(), text(self.data_dir())),
        ]);
        env
    }

    /// Environment overrides for a program started inside a test terminal.
    pub fn terminal_env(&self) -> BTreeMap<String, String> {
        BTreeMap::from([
            ("HOME".to_string(), self.home().display().to_string()),
            ("PATH".to_string(), self.path_var()),
        ])
    }

    /// A command with a clean environment set to [`EngineSpace::env`].
    pub fn command(&self, program: impl AsRef<std::ffi::OsStr>) -> Command {
        let mut command = Command::new(program);
        command.env_clear().envs(self.env());
        command
    }

    /// The whole environment of the guard: that of [`EngineSpace::env`] and the three variables the
    /// guard needs to know its space.
    pub fn guard_env(&self) -> BTreeMap<String, String> {
        let mut env = self.env();
        env.insert(ENV_SESSION.to_string(), self.session.clone());
        env.insert(ENV_ROOT.to_string(), self.root.display().to_string());
        env.insert(ENV_ENGINE.to_string(), self.engine.display().to_string());
        env
    }

    /// The engine command line for this space: the guard, which runs the engine.
    pub fn hc(&self) -> Command {
        let mut command = Command::new(&self.guard);
        command.env_clear().envs(self.guard_env());
        command
    }

    /// Run the engine with `args` in this space and capture its output.
    pub fn hc_output(&self, args: &[&str]) -> io::Result<Output> {
        output_of(self.hc().args(args).stdin(Stdio::null()))
    }
}

impl Drop for EngineSpace {
    fn drop(&mut self) {
        let _ = self.stop_engine();
        // Files of a program that is still ending may be held for a moment.
        for _ in 0..10 {
            if fs::remove_dir_all(&self.root).is_ok() || !self.root.exists() {
                return;
            }
            thread::sleep(Duration::from_millis(200));
        }
    }
}

/// The names in the pipe folder.
pub fn pipe_names() -> Vec<String> {
    fs::read_dir(PIPE_FOLDER)
        .map(|entries| {
            entries
                .filter_map(Result::ok)
                .map(|entry| entry.file_name().to_string_lossy().into_owned())
                .collect()
        })
        .unwrap_or_default()
}

/// A program on `PATH` (a path with a folder in it is taken as it is).
fn find_program(name: &str) -> Option<PathBuf> {
    let direct = PathBuf::from(name);
    if name.contains(['\\', '/']) {
        return direct.is_file().then_some(direct);
    }
    let path_var = std::env::var_os("PATH").unwrap_or_default();
    std::env::split_paths(&path_var)
        .flat_map(|dir| [dir.join(name), dir.join(format!("{name}.exe"))])
        .find(|candidate| candidate.is_file())
}

/// `Command::output`, with the start of the process made under the lock of the test kit (see
/// [`rig::spawn_lock`]): only the start, not the wait.
fn output_of(command: &mut Command) -> io::Result<Output> {
    let child = {
        let _spawning = spawn_lock();
        command.stdout(Stdio::piped()).stderr(Stdio::piped()).spawn()?
    };
    child.wait_with_output()
}

fn unique_id() -> String {
    let nanos = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |elapsed| elapsed.as_nanos());
    let count = COUNTER.fetch_add(1, Ordering::Relaxed);
    // FNV-1a over pid, time and a per-process counter: short and unique enough for scratch names.
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    let mut feed = |bytes: &[u8]| {
        for byte in bytes {
            hash ^= u64::from(*byte);
            hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
        }
    };
    feed(&std::process::id().to_le_bytes());
    feed(&nanos.to_le_bytes());
    feed(&count.to_le_bytes());
    format!("{:08x}", hash & 0xffff_ffff)
}

fn wait_until(limit: Duration, mut done: impl FnMut() -> bool) -> bool {
    let started = Instant::now();
    loop {
        if done() {
            return true;
        }
        if started.elapsed() >= limit {
            return false;
        }
        thread::sleep(Duration::from_millis(25));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ids_are_short_and_distinct() {
        let (a, b) = (unique_id(), unique_id());
        assert_eq!(a.len(), 8);
        assert_ne!(a, b);
        assert_eq!(number_after("{\"pid\": 4242,\"x\":1}", "\"pid\":"), Some(4242));
    }
}
