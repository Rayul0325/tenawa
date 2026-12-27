//! The boundary to everything outside this process: running another
//! program and fetching an address.
//!
//! Nothing else in this crate starts a program or opens a connection. The
//! rules of setup are written against [`Boundary`], so that every test can
//! pass a recording fake, and the real one ([`System`]) can be pointed at a
//! scratch home with a scratch `PATH`.
//!
//! What always holds:
//!
//! - **A program is run by its full path**, and that path was found through
//!   the `PATH` of the environment handed in ([`find_program`]), never
//!   through this process's own environment and never from a path written
//!   into the code. A `PATH` that holds only stand-ins can therefore not
//!   reach the real `launchctl`, `systemctl`, `tailscale` or `cloudflared`.
//! - **A program gets exactly the environment of its [`Call`]**, nothing of
//!   this process.
//! - **Every run has a time limit.** A program that waits for something
//!   (a browser, a person) is ended when the limit is reached. A call that
//!   runs as a process group of its own ([`Call::own_group`]) is ended as a
//!   whole: every program it started goes with it.
//! - **Only three kinds of address are fetched**: `https://`, `http://` on
//!   this computer itself (`127.0.0.1`, `localhost`, `[::1]`) and
//!   `file://`. A redirect is followed only to an `https://` address, or
//!   to the very place that sent it.

#[cfg(unix)]
use rustix::process::{Pid, Signal, kill_process_group};
use std::collections::BTreeMap;
use std::io::Read;
#[cfg(unix)]
use std::os::unix::fs::PermissionsExt;
#[cfg(unix)]
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::mpsc::{Receiver, channel};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread;
use std::time::{Duration, Instant};
use tenawa_engine::{find_on_path_by, is_windows_absolute};

use crate::place::Os;

/// One run of another program.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Call {
    /// The program's full path (from [`find_program`]).
    pub program: PathBuf,
    pub args: Vec<String>,
    /// The program's complete environment.
    pub env: BTreeMap<String, String>,
    /// How long it may take.
    pub limit: Duration,
    /// The folder it runs in; `None`: the folder this process runs in.
    pub dir: Option<PathBuf>,
    /// Whether it runs as a process group of its own, so that what it
    /// starts is ended together with it when the time limit is reached.
    pub own_group: bool,
}

/// What a program that ran to its end left behind.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Ran {
    /// Its exit code; `None` when a signal ended it.
    pub code: Option<i32>,
    pub stdout: String,
    pub stderr: String,
}

impl Ran {
    /// Whether it ended with exit code 0.
    pub fn ok(&self) -> bool {
        self.code == Some(0)
    }

    /// What it said, in one line: the first line of its standard error
    /// that is not empty, else of its standard output.
    pub fn said(&self) -> String {
        first_line(&self.stderr).or_else(|| first_line(&self.stdout)).unwrap_or_else(|| match self.code {
            Some(code) => format!("exit code {code}, no message"),
            None => "ended by a signal, no message".to_string(),
        })
    }
}

fn first_line(text: &str) -> Option<String> {
    first_lines(text, 1)
}

/// The first `count` lines of a text that are not empty, as one line.
fn first_lines(text: &str, count: usize) -> Option<String> {
    let lines: Vec<&str> = text.lines().map(str::trim).filter(|line| !line.is_empty()).take(count).collect();
    (!lines.is_empty()).then(|| lines.join(" ").chars().take(300).collect())
}

/// Why a program did not run to its end.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum RunError {
    #[error("{} could not be started: {problem}", .program.display())]
    Start { program: PathBuf, problem: String },
    #[error("{} did not finish within {} s{}", .program.display(), .limit.as_secs(), said_suffix(.said))]
    TimedOut {
        program: PathBuf,
        limit: Duration,
        /// What it had said until then, in one line.
        said: Option<String>,
    },
}

fn said_suffix(said: &Option<String>) -> String {
    said.as_ref().map(|said| format!(" (it said: {said})")).unwrap_or_default()
}

/// Why an address gave nothing.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum FetchError {
    #[error("it is not an https://, a local http:// or a file:// address")]
    BadAddress,
    #[error("it is not encrypted: only https:// is fetched from another computer")]
    NotEncrypted,
    #[error("{0}")]
    Failed(String),
    #[error("it is longer than {0} bytes")]
    TooLarge(usize),
}

/// See the module documentation.
pub trait Boundary {
    /// Run a program to its end, within its time limit.
    fn run(&self, call: &Call) -> Result<Ran, RunError>;

    /// The bytes an address gives, at most `max_bytes` of them.
    fn fetch(&self, url: &str, max_bytes: usize) -> Result<Vec<u8>, FetchError>;

    /// Called after a start-up file was read and just before it is looked
    /// at again and replaced: the moment in which another program may
    /// change it. Nothing happens here in real use; a test changes the
    /// file, to see that such a change is not written over. Also called
    /// just before a file of the engine is given its name on Windows.
    fn before_replace(&self, _file: &Path) {}

    /// Windows: whether another account than this one (SYSTEM, Windows'
    /// installer service and the Administrators group do not count) may write the file or folder at
    /// `path`. Read only; `Err` when it cannot be told. The answer of the
    /// computer itself unless a test gives its own; on a computer that is
    /// not Windows there is none.
    fn writable_by_others(&self, path: &Path) -> std::io::Result<bool> {
        #[cfg(windows)]
        {
            tenawa_store::others_can_write(path)
        }
        #[cfg(not(windows))]
        {
            let _ = path;
            Err(std::io::Error::new(
                std::io::ErrorKind::Unsupported,
                "this is asked of a Windows computer only",
            ))
        }
    }
}

/// The full path of the program `name`, looked for in the folders of
/// `path_var` (a `PATH` value) and nowhere else, by the rules of the computer
/// this is built for. A folder that is not given by its full path is skipped:
/// what it means depends on the current folder.
pub fn find_program(path_var: &str, name: &str) -> Option<PathBuf> {
    find_program_on(if cfg!(windows) { Os::Windows } else { Os::Linux }, path_var, name)
}

/// [`find_program`] by the rules of `os` (macOS and Linux read a `PATH` the
/// same way).
///
/// On Windows the rules are those of the engine's program
/// ([`tenawa_engine::find_on_path`], decision 0106): entries are split at `;`
/// outside quotes, only full paths count, an entry in quotes is skipped and
/// the current folder is never looked at. The file looked for is
/// `<name>.exe` (a name that ends in `.exe` is taken as it is); no other
/// ending is tried. On a computer that is not Windows the full paths of that
/// computer count too, so that the tests can put stand-ins into real folders.
pub(crate) fn find_program_on(os: Os, path_var: &str, name: &str) -> Option<PathBuf> {
    if name.is_empty() || name.contains('/') {
        return None;
    }
    match os {
        Os::MacOs | Os::Linux => path_var
            .split(':')
            .map(Path::new)
            .filter(|folder| folder.is_absolute())
            .map(|folder| folder.join(name))
            .find(|candidate| is_program(candidate)),
        Os::Windows => {
            let file = windows_file_name(name)?;
            let env = BTreeMap::from([("PATH".to_string(), path_var.to_string())]);
            find_on_path_by(&env, &file, is_full_windows_entry, is_program)
        }
    }
}

/// The file a program of Windows is in: `<name>.exe`. `None` for a name that
/// says a place (`\`, `:`): only a bare name is looked for.
fn windows_file_name(name: &str) -> Option<String> {
    if name.contains(['\\', ':']) {
        return None;
    }
    let ends_in_exe = name.len() > 4 && name.as_bytes()[name.len() - 4..].eq_ignore_ascii_case(b".exe");
    Some(if ends_in_exe { name.to_string() } else { format!("{name}.exe") })
}

/// Whether an entry of a Windows `PATH` names a place by itself (see
/// [`find_program_on`]).
pub(crate) fn is_full_windows_entry(entry: &str) -> bool {
    is_windows_absolute(entry) || (cfg!(not(windows)) && entry.starts_with('/'))
}

/// Whether `path` is a file that may be run.
#[cfg(unix)]
pub fn is_program(path: &Path) -> bool {
    std::fs::metadata(path).is_ok_and(|meta| meta.is_file() && meta.permissions().mode() & 0o111 != 0)
}

/// Whether `path` is a file that may be run. Windows has no bit for that:
/// what may be run is told by the name, and a search only ever asks for a
/// name that ends in `.exe` ([`find_program`]).
#[cfg(windows)]
pub fn is_program(path: &Path) -> bool {
    std::fs::metadata(path).is_ok_and(|meta| meta.is_file())
}

/// Where the bytes of an address come from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Source {
    /// A file on this computer.
    File(PathBuf),
    /// An address fetched over HTTP(S).
    Web(String),
}

/// Which kind of address `url` is, or why it is not fetched.
pub fn source_of(url: &str) -> Result<Source, FetchError> {
    if let Some(rest) = url.strip_prefix("file://") {
        // `file:///folder/file`: no host, a full path.
        let path = percent_decode(rest).filter(|path| path.starts_with('/')).ok_or(FetchError::BadAddress)?;
        return Ok(Source::File(PathBuf::from(path)));
    }
    let address = reqwest::Url::parse(url).map_err(|_| FetchError::BadAddress)?;
    match address.scheme() {
        "https" => Ok(Source::Web(url.to_string())),
        "http" if is_this_computer(&address) => Ok(Source::Web(url.to_string())),
        "http" => Err(FetchError::NotEncrypted),
        _ => Err(FetchError::BadAddress),
    }
}

fn is_this_computer(address: &reqwest::Url) -> bool {
    matches!(address.host_str(), Some("127.0.0.1" | "localhost" | "[::1]"))
}

/// A path as the path part of a `file://` address: every byte that is not
/// a plain letter, digit or one of `/ - . _ ~` is written as `%XX`.
pub fn file_url(path: &Path) -> String {
    let mut url = String::from("file://");
    for byte in path.as_os_str().as_encoded_bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'/' | b'-' | b'.' | b'_' | b'~') {
            url.push(char::from(*byte));
        } else {
            url.push_str(&format!("%{byte:02X}"));
        }
    }
    url
}

fn percent_decode(text: &str) -> Option<String> {
    let mut bytes = Vec::with_capacity(text.len());
    let mut rest = text.as_bytes();
    while let Some((first, tail)) = rest.split_first() {
        if *first == b'%' {
            let (code, tail) = tail.split_at_checked(2)?;
            bytes.push(u8::from_str_radix(std::str::from_utf8(code).ok()?, 16).ok()?);
            rest = tail;
        } else {
            bytes.push(*first);
            rest = tail;
        }
    }
    String::from_utf8(bytes).ok()
}

/// The real boundary: programs of this computer, and the network.
#[derive(Debug, Clone, Copy, Default)]
pub struct System;

/// How often a running program is looked at.
const POLL: Duration = Duration::from_millis(15);
/// How long what a program wrote is waited for once it has ended (a
/// helper it left behind may keep its output open).
const OUTPUT_GRACE: Duration = Duration::from_millis(500);
/// How many lines of what a program had said are kept when it ran out of time.
const SAID_LINES: usize = 4;
/// How long making a connection may take.
const CONNECT_LIMIT: Duration = Duration::from_secs(10);
/// How long one fetch may take as a whole.
const FETCH_LIMIT: Duration = Duration::from_secs(900);
/// How many redirects are followed.
const MAX_REDIRECTS: usize = 5;

/// What a program writes on one of its outputs, collected as it comes.
struct Collected {
    bytes: Arc<Mutex<Vec<u8>>>,
    done: Receiver<()>,
}

impl Collected {
    fn of(stream: Option<impl Read + Send + 'static>) -> Collected {
        let bytes = Arc::new(Mutex::new(Vec::new()));
        let (finished, done) = channel();
        if let Some(mut stream) = stream {
            let into = bytes.clone();
            thread::spawn(move || {
                let mut piece = [0u8; 4096];
                while let Ok(count) = stream.read(&mut piece) {
                    if count == 0 {
                        break;
                    }
                    into.lock().unwrap_or_else(PoisonError::into_inner).extend_from_slice(&piece[..count]);
                }
                let _ = finished.send(());
            });
        }
        Collected { bytes, done }
    }

    /// What was written, waiting at most `grace` for the output to close.
    fn text(&self, grace: Duration) -> String {
        let _ = self.done.recv_timeout(grace);
        String::from_utf8_lossy(&self.bytes.lock().unwrap_or_else(PoisonError::into_inner)).into_owned()
    }
}

impl Boundary for System {
    fn run(&self, call: &Call) -> Result<Ran, RunError> {
        let failed = |problem: std::io::Error| RunError::Start {
            program: call.program.clone(),
            problem: problem.to_string(),
        };
        let mut command = Command::new(&call.program);
        command
            .args(&call.args)
            .env_clear()
            .envs(&call.env)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        if let Some(dir) = &call.dir {
            command.current_dir(dir);
        }
        #[cfg(unix)]
        if call.own_group {
            // A group whose id is the program's own process id.
            command.process_group(0);
        }
        let mut child = command.spawn().map_err(failed)?;
        let stdout = Collected::of(child.stdout.take());
        let stderr = Collected::of(child.stderr.take());
        let started = Instant::now();
        loop {
            match child.try_wait() {
                Ok(Some(status)) => {
                    return Ok(Ran {
                        code: status.code(),
                        stdout: stdout.text(OUTPUT_GRACE),
                        stderr: stderr.text(OUTPUT_GRACE),
                    });
                }
                Ok(None) if started.elapsed() >= call.limit => {
                    #[cfg(unix)]
                    if call.own_group {
                        // Everything it started goes with it.
                        let _ = kill_process_group(Pid::from_child(&child), Signal::KILL);
                    }
                    let _ = child.kill();
                    let _ = child.wait();
                    // What it had said until then often says what it waited for
                    // (a page to open), and not on its first line.
                    let (stdout, stderr) = (stdout.text(OUTPUT_GRACE), stderr.text(OUTPUT_GRACE));
                    let said = first_lines(&stderr, SAID_LINES).or_else(|| first_lines(&stdout, SAID_LINES));
                    return Err(RunError::TimedOut {
                        program: call.program.clone(),
                        limit: call.limit,
                        said,
                    });
                }
                Ok(None) => thread::sleep(POLL),
                Err(problem) => return Err(failed(problem)),
            }
        }
    }

    fn fetch(&self, url: &str, max_bytes: usize) -> Result<Vec<u8>, FetchError> {
        match source_of(url)? {
            Source::File(path) => {
                let failed = |problem: std::io::Error| FetchError::Failed(problem.to_string());
                let size = std::fs::metadata(&path).map_err(failed)?.len();
                if usize::try_from(size).map_or(true, |size| size > max_bytes) {
                    return Err(FetchError::TooLarge(max_bytes));
                }
                std::fs::read(&path).map_err(failed)
            }
            Source::Web(url) => {
                let runtime = tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                    .map_err(|problem| FetchError::Failed(problem.to_string()))?;
                runtime.block_on(async {
                    match tokio::time::timeout(FETCH_LIMIT, get(&url, max_bytes)).await {
                        Ok(fetched) => fetched,
                        Err(_) => {
                            Err(FetchError::Failed(format!("no answer within {} s", FETCH_LIMIT.as_secs())))
                        }
                    }
                })
            }
        }
    }
}

/// One GET. TLS is rustls with the `ring` provider and the certificates
/// the operating system trusts. No proxy setting of the environment is
/// read, and nothing about tenawa or its user is sent along.
async fn get(url: &str, max_bytes: usize) -> Result<Vec<u8>, FetchError> {
    use rustls_platform_verifier::BuilderVerifierExt;
    let no_client =
        |what: String| FetchError::Failed(format!("the HTTP client could not be prepared: {what}"));
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let tls = rustls::ClientConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .map_err(|problem| no_client(problem.to_string()))?
        .with_platform_verifier()
        .map_err(|problem| no_client(problem.to_string()))?
        .with_no_client_auth();
    // A redirect is followed only to an encrypted address, or to the very
    // place that sent it (the same scheme, host and port).
    let redirects = reqwest::redirect::Policy::custom(|attempt| {
        let to = attempt.url();
        let same_place = attempt.previous().last().is_some_and(|from| {
            (from.scheme(), from.host_str(), from.port_or_known_default())
                == (to.scheme(), to.host_str(), to.port_or_known_default())
        });
        let allowed = to.scheme() == "https" || same_place;
        if attempt.previous().len() >= MAX_REDIRECTS {
            attempt.error("too many redirects")
        } else if allowed {
            attempt.follow()
        } else {
            attempt.error("a redirect to an address that is not encrypted")
        }
    });
    let client = reqwest::Client::builder()
        .tls_backend_preconfigured(tls)
        .redirect(redirects)
        .no_proxy()
        .connect_timeout(CONNECT_LIMIT)
        .build()
        .map_err(|problem| no_client(problem.without_url().to_string()))?;
    let unreachable = |problem: reqwest::Error| {
        if problem.is_redirect() {
            FetchError::Failed(
                "it redirects to an address that is not fetched, or redirects too often".to_string(),
            )
        } else {
            FetchError::Failed(format!("it could not be reached ({})", problem.without_url()))
        }
    };
    let mut response = client.get(url).send().await.map_err(unreachable)?;
    if !response.status().is_success() {
        return Err(FetchError::Failed(format!(
            "it answered with HTTP status {}",
            response.status().as_u16()
        )));
    }
    let mut body = Vec::new();
    while let Some(piece) = response.chunk().await.map_err(unreachable)? {
        if body.len() + piece.len() > max_bytes {
            return Err(FetchError::TooLarge(max_bytes));
        }
        body.extend_from_slice(&piece);
    }
    Ok(body)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn name_of(name: &str) -> Option<String> {
        windows_file_name(name)
    }

    #[test]
    fn a_windows_program_is_a_bare_name_that_ends_in_exe() {
        assert_eq!(name_of("reg").as_deref(), Some("reg.exe"));
        assert_eq!(name_of("herdr-core.exe").as_deref(), Some("herdr-core.exe"));
        assert_eq!(name_of("TAR.EXE").as_deref(), Some("TAR.EXE"));
        assert_eq!(name_of("tailscale.cmd").as_deref(), Some("tailscale.cmd.exe"));
        for place in [r"bin\reg", "C:reg"] {
            assert_eq!(name_of(place), None, "{place}");
        }
    }
}
