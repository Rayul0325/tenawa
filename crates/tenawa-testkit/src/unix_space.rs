//! The isolated engine space on Unix: a Unix socket, a shell shim and a process group.
//! (The crate documentation is in `lib.rs`.)

use std::collections::BTreeMap;
use std::fs;
use std::io::{self, Write};
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

/// Names the engine program for tests (default: `hc` on `PATH`).
pub const ENV_ENGINE_PROGRAM: &str = "TENAWA_TEST_HC";
/// Extra `KEY=VALUE,KEY=VALUE` exported only for isolated engine commands.
pub const ENV_EXTRA_ENGINE_ENV: &str = "TENAWA_TEST_ENGINE_ENV";
/// Overrides where scratch folders are created.
pub const ENV_TMP: &str = "TENAWA_TEST_TMP";

const ROOT_PREFIX: &str = "tnw-";
const SESSION_PREFIX: &str = "tw";
const SHIM_REFUSED: i32 = 97;
const SYSTEM_PATH: [&str; 6] =
    ["/opt/homebrew/bin", "/usr/local/bin", "/usr/bin", "/bin", "/usr/sbin", "/sbin"];

static COUNTER: AtomicU64 = AtomicU64::new(0);

/// One isolated engine space. See the crate documentation.
#[derive(Debug)]
pub struct EngineSpace {
    root: PathBuf,
    session: String,
    engine_pid: Option<u32>,
}

impl EngineSpace {
    /// Create the scratch folders and the shim. The engine is **not** started
    /// (use this to test behavior while the engine is down).
    pub fn new() -> io::Result<EngineSpace> {
        let real_home = std::env::var("HOME")
            .ok()
            .filter(|home| !home.is_empty())
            .ok_or_else(|| io::Error::other("HOME is not set"))?;
        let program = std::env::var(ENV_ENGINE_PROGRAM)
            .ok()
            .filter(|name| !name.is_empty())
            .unwrap_or_else(|| "hc".to_string());
        let engine = find_program(&program).ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::NotFound,
                format!("engine program `{program}` not found; tests need the engine installed"),
            )
        })?;
        let base = std::env::var(ENV_TMP)
            .ok()
            .filter(|dir| !dir.is_empty())
            .map_or_else(|| PathBuf::from("/tmp"), PathBuf::from);
        let id = unique_id();
        let root = base.join(format!("{ROOT_PREFIX}{id}"));
        let session = format!("{SESSION_PREFIX}{id}");
        fs::create_dir_all(&root)?;
        fs::set_permissions(&root, fs::Permissions::from_mode(0o700))?;
        for dir in ["home", "state", "config", "data", "cache", "run", "bin", "tenawa-config", "tenawa-data"]
        {
            fs::create_dir_all(root.join(dir))?;
        }
        let extra = parse_pairs(&std::env::var(ENV_EXTRA_ENGINE_ENV).unwrap_or_default());
        let shim = root.join("bin").join("hc");
        write_program(&shim, &shim_script(&root, &session, &real_home, &engine, &extra))?;
        Ok(EngineSpace { root, session, engine_pid: None })
    }

    /// [`EngineSpace::new`] plus a running engine.
    pub fn start() -> io::Result<EngineSpace> {
        let mut space = EngineSpace::new()?;
        space.start_engine()?;
        Ok(space)
    }

    /// Start this space's engine (no-op when it already answers).
    pub fn start_engine(&mut self) -> io::Result<()> {
        if self.engine_running() {
            return Ok(());
        }
        let output = self.hc().args(["server", "start", "--json"]).stdin(Stdio::null()).output()?;
        if !output.status.success() {
            return Err(io::Error::other(format!(
                "isolated engine did not start: {}",
                String::from_utf8_lossy(&output.stderr).trim()
            )));
        }
        self.engine_pid = number_after(&String::from_utf8_lossy(&output.stdout), "\"pid\":");
        wait_until(Duration::from_secs(10), || self.engine_running())
            .then_some(())
            .ok_or_else(|| io::Error::other("isolated engine started but its socket never answered"))
    }

    /// Stop this space's engine and everything running in it.
    pub fn stop_engine(&mut self) -> io::Result<()> {
        if self.engine_running() {
            let _ = self.hc().args(["server", "stop", "--json"]).stdin(Stdio::null()).output();
        }
        let stopped = wait_until(Duration::from_secs(10), || !self.engine_running());
        if let Some(pid) = self.engine_pid.take()
            && (!stopped || process_alive(pid))
        {
            let _ = Command::new("/bin/kill").args(["-9", &pid.to_string()]).output();
        }
        if stopped || !self.engine_running() {
            Ok(())
        } else {
            Err(io::Error::other("isolated engine did not stop"))
        }
    }

    /// Whether this space's engine answers on its socket.
    pub fn engine_running(&self) -> bool {
        UnixStream::connect(self.socket_path()).is_ok()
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

    /// The isolated engine's socket.
    pub fn socket_path(&self) -> PathBuf {
        self.root.join("run").join("herdr-core").join(format!("{}.sock", self.session))
    }

    /// Scratch home for tenawa processes and for programs in test terminals.
    pub fn home(&self) -> PathBuf {
        self.root.join("home")
    }

    /// Scratch tenawa config folder (`TENAWA_CONFIG_DIR`).
    pub fn config_dir(&self) -> PathBuf {
        self.root.join("tenawa-config")
    }

    /// Scratch tenawa data folder (`TENAWA_DATA_DIR`).
    pub fn data_dir(&self) -> PathBuf {
        self.root.join("tenawa-data")
    }

    /// The shim that stands in for `hc`. It only ever reaches this space.
    pub fn hc_path(&self) -> PathBuf {
        self.root.join("bin").join("hc")
    }

    /// `PATH` for test processes: the shim folder first, then system folders.
    /// The folders of the real engine program are deliberately absent.
    pub fn path_var(&self) -> String {
        let mut parts = vec![self.root.join("bin").display().to_string()];
        parts.extend(SYSTEM_PATH.iter().filter(|dir| Path::new(dir).is_dir()).map(|dir| (*dir).to_string()));
        parts.join(":")
    }

    /// The complete environment for a process under test (a tenawa binary, a
    /// shell, a helper). Use it with `Command::env_clear()`; never let a test
    /// process inherit the developer's environment.
    pub fn env(&self) -> BTreeMap<String, String> {
        let text = |path: PathBuf| path.display().to_string();
        BTreeMap::from([
            ("PATH".to_string(), self.path_var()),
            ("HOME".to_string(), text(self.home())),
            ("HC_SESSION".to_string(), self.session.clone()),
            ("XDG_STATE_HOME".to_string(), text(self.root.join("state"))),
            ("XDG_CONFIG_HOME".to_string(), text(self.root.join("config"))),
            ("XDG_DATA_HOME".to_string(), text(self.root.join("data"))),
            ("XDG_CACHE_HOME".to_string(), text(self.root.join("cache"))),
            ("XDG_RUNTIME_DIR".to_string(), text(self.root.join("run"))),
            ("TENAWA_CONFIG_DIR".to_string(), text(self.config_dir())),
            ("TENAWA_DATA_DIR".to_string(), text(self.data_dir())),
            ("LANG".to_string(), "en_US.UTF-8".to_string()),
            ("TERM".to_string(), "xterm-256color".to_string()),
        ])
    }

    /// Environment overrides for a program started inside a test terminal
    /// (pass as the engine's per-terminal `env`): a scratch home, so shells in
    /// test terminals never read a real person's shell settings.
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

    /// The engine command line (`hc ...`) for this space.
    pub fn hc(&self) -> Command {
        self.command(self.hc_path())
    }

    /// Run `hc <args>` in this space and capture its output.
    pub fn hc_output(&self, args: &[&str]) -> io::Result<Output> {
        self.hc().args(args).stdin(Stdio::null()).output()
    }
}

impl Drop for EngineSpace {
    fn drop(&mut self) {
        let _ = self.stop_engine();
        let _ = fs::remove_dir_all(&self.root);
    }
}

/// Stop and delete scratch spaces older than `older_than` that a crashed or
/// killed test run left behind. Returns the folders removed.
pub fn sweep_stale(older_than: Duration) -> io::Result<Vec<PathBuf>> {
    let base = std::env::var(ENV_TMP)
        .ok()
        .filter(|dir| !dir.is_empty())
        .map_or_else(|| PathBuf::from("/tmp"), PathBuf::from);
    let mut removed = Vec::new();
    for entry in fs::read_dir(&base)? {
        let entry = entry?;
        let name = entry.file_name().to_string_lossy().into_owned();
        let Some(id) = name.strip_prefix(ROOT_PREFIX) else { continue };
        let root = entry.path();
        let age = entry.metadata().and_then(|meta| meta.modified()).ok().and_then(|at| at.elapsed().ok());
        if !root.is_dir() || age.is_none_or(|age| age < older_than) {
            continue;
        }
        let mut space =
            EngineSpace { root: root.clone(), session: format!("{SESSION_PREFIX}{id}"), engine_pid: None };
        if space.hc_path().is_file() {
            let _ = space.stop_engine();
        }
        drop(space);
        if !root.exists() {
            removed.push(root);
        }
    }
    Ok(removed)
}

/// Whether a program is installed (found on the developer's `PATH`).
/// Tests for an optional shell skip, and say so, when it is missing.
pub fn program_installed(name: &str) -> bool {
    find_program(name).is_some()
}

fn find_program(name: &str) -> Option<PathBuf> {
    if name.contains('/') {
        let path = PathBuf::from(name);
        return path.is_file().then_some(path);
    }
    let path_var = std::env::var("PATH").unwrap_or_default();
    path_var
        .split(':')
        .filter(|dir| !dir.is_empty())
        .chain(SYSTEM_PATH)
        .map(|dir| Path::new(dir).join(name))
        .find(|candidate| candidate.is_file())
}

/// Write a program file (mode 0755) without this process ever holding it
/// open for writing: a child of its own writes it, and nobody holds it once
/// that child has ended.
///
/// On Linux a file cannot be run while any process has it open for writing
/// ("Text file busy"). A test process starts programs from many threads, and
/// a child started by another thread in the instant a file is open here
/// takes a copy of that handle and keeps it until it runs its own program.
/// Written by this process and run straight away, as the shim is, the file
/// is then refused: the first run on Linux lost a test to exactly that.
/// (macOS runs such a file, so it never showed there.)
///
/// Public so that a test helper which writes a stand-in program and runs it
/// straight away can write it the same way.
///
/// # Errors
///
/// When the child cannot be started or cannot write the file.
pub fn write_program(path: &Path, text: &str) -> io::Result<()> {
    let mut writer = Command::new("/bin/sh")
        .args(["-c", "cat > \"$1\" && chmod 755 \"$1\"", "sh"])
        .arg(path)
        .env_clear()
        .env("PATH", "/usr/bin:/bin")
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()?;
    // The text goes in on the child's standard input, which ends with it.
    let handed_over = writer.stdin.take().map_or(Ok(()), |mut input| input.write_all(text.as_bytes()));
    let output = writer.wait_with_output()?;
    handed_over?;
    if output.status.success() {
        Ok(())
    } else {
        Err(io::Error::other(format!(
            "{} could not be written: {}",
            path.display(),
            String::from_utf8_lossy(&output.stderr).trim()
        )))
    }
}

fn unique_id() -> String {
    let nanos = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |elapsed| elapsed.as_nanos());
    let count = COUNTER.fetch_add(1, Ordering::Relaxed);
    // FNV-1a over pid, time and a per-process counter: short and unique enough
    // for scratch names (the socket path must stay well under 104 bytes).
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

fn parse_pairs(text: &str) -> Vec<(String, String)> {
    text.split(',')
        .filter_map(|pair| pair.trim().split_once('='))
        .filter(|(key, _)| !key.is_empty() && key.chars().all(|c| c.is_ascii_alphanumeric() || c == '_'))
        .map(|(key, value)| (key.to_string(), value.to_string()))
        .collect()
}

fn sh_quote(text: &str) -> String {
    format!("'{}'", text.replace('\'', "'\\''"))
}

fn shim_script(
    root: &Path,
    session: &str,
    real_home: &str,
    engine: &Path,
    extra: &[(String, String)],
) -> String {
    let dir = |name: &str| sh_quote(&root.join(name).display().to_string());
    let root_prefix = sh_quote(&format!("{}/", root.display()));
    let mut script = String::new();
    script.push_str("#!/bin/sh\n");
    script.push_str("# tenawa test shim: every engine command of this test goes to its isolated space.\n");
    script.push_str(&format!("space={}\n", sh_quote(session)));
    script.push_str(&format!("root={root_prefix}\n"));
    script.push_str(&format!(
        "if [ -n \"${{HC_SESSION:-}}\" ] && [ \"$HC_SESSION\" != \"$space\" ]; then\n  echo \"tenawa-testkit: refusing engine session '$HC_SESSION' (this test space is '$space')\" >&2\n  exit {SHIM_REFUSED}\nfi\n"
    ));
    script.push_str(&format!(
        "case \"${{HC_SOCKET:-$root}}\" in \"$root\"*) ;; *)\n  echo \"tenawa-testkit: refusing engine socket outside the test space\" >&2\n  exit {SHIM_REFUSED} ;;\nesac\n"
    ));
    script.push_str(
        "case \"${HC_TERMINAL_SOCKET:-$root}\" in \"$root\"*) ;; *) unset HC_TERMINAL_SOCKET HC_TERMINAL_ID ;; esac\n",
    );
    script.push_str("export HC_SESSION=\"$space\"\n");
    script.push_str(&format!(
        "export XDG_STATE_HOME={} XDG_CONFIG_HOME={} XDG_DATA_HOME={} XDG_CACHE_HOME={} XDG_RUNTIME_DIR={}\n",
        dir("state"),
        dir("config"),
        dir("data"),
        dir("cache"),
        dir("run")
    ));
    for (key, value) in extra {
        script.push_str(&format!("export {key}={}\n", sh_quote(value)));
    }
    // The engine command itself keeps the real home (an engine launcher may
    // locate its own files there); programs in test terminals get the scratch
    // home through `EngineSpace::terminal_env`.
    script.push_str(&format!(
        "HOME={} exec {} \"$@\"\n",
        sh_quote(real_home),
        sh_quote(&engine.display().to_string())
    ));
    script
}

fn number_after(text: &str, marker: &str) -> Option<u32> {
    let rest = &text[text.find(marker)? + marker.len()..];
    let digits: String =
        rest.chars().skip_while(|c| c.is_whitespace()).take_while(char::is_ascii_digit).collect();
    digits.parse().ok()
}

fn process_alive(pid: u32) -> bool {
    Command::new("/bin/kill")
        .args(["-0", &pid.to_string()])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|status| status.success())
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
    fn pairs_and_quoting() {
        assert_eq!(
            parse_pairs("A=1, B_2=x=y ,bad key=1,=2,"),
            [("A".to_string(), "1".to_string()), ("B_2".to_string(), "x=y".to_string())]
        );
        assert_eq!(sh_quote("it's"), "'it'\\''s'");
        assert_eq!(number_after("{\"pid\": 4242,\"x\":1}", "\"pid\":"), Some(4242));
        assert_eq!(number_after("{}", "\"pid\":"), None);
    }

    #[test]
    fn ids_are_short_and_distinct() {
        let (a, b) = (unique_id(), unique_id());
        assert_eq!(a.len(), 8);
        assert_ne!(a, b);
    }

    #[test]
    fn space_is_isolated_and_cleans_up() {
        let mut space = EngineSpace::new().unwrap();
        let root = space.root().to_path_buf();
        assert!(!space.engine_running(), "a new space has no engine yet");
        assert!(space.socket_path().starts_with(&root));
        assert!(space.socket_path().as_os_str().len() < 100, "socket path must stay short");
        assert!(space.path_var().starts_with(&root.join("bin").display().to_string()));
        assert_eq!(space.env().get("HOME"), Some(&space.home().display().to_string()));

        space.start_engine().unwrap();
        assert!(space.engine_running());
        let status = space.hc_output(&["server", "status", "--json"]).unwrap();
        assert!(status.status.success());
        assert!(String::from_utf8_lossy(&status.stdout).contains("\"version\""));

        // The shim refuses any other engine session, whatever the caller sets.
        let refused = space.hc().env("HC_SESSION", "default").args(["ls"]).output().unwrap();
        assert_eq!(refused.status.code(), Some(SHIM_REFUSED));
        let refused = space.hc().env("HC_SOCKET", "/somewhere/else.sock").args(["ls"]).output().unwrap();
        assert_eq!(refused.status.code(), Some(SHIM_REFUSED));

        space.stop_engine().unwrap();
        assert!(!space.engine_running());
        drop(space);
        assert!(!root.exists(), "the scratch folder is deleted on drop");
    }
}
