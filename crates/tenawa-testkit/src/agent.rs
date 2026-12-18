//! A stand-in agent for test terminals: a tiny shell program that reports its
//! status to the engine the way a real agent does (OSC 7501), so that a test
//! can put a session into any status, and move its turn counter, without
//! starting a real agent.
//!
//! Two forms:
//!
//! - [`scripted_argv`]: reports a fixed sequence of statuses, then stays alive.
//! - [`TestAgent`]: stays alive and does what the test tells it, one step at a
//!   time ([`TestAgent::report`], [`TestAgent::print`], [`TestAgent::exit`]).
//!
//! Start either one in a test terminal of an [`crate::EngineSpace`], passing
//! [`crate::EngineSpace::terminal_env`] as the terminal's environment.
//!
//! ```no_run
//! # use tenawa_testkit::{EngineSpace, agent::{Report, TestAgent}};
//! # fn main() -> std::io::Result<()> {
//! let space = EngineSpace::start()?;
//! let agent = TestAgent::in_space(&space)?;
//! // ... start `agent.argv()` in a terminal through the engine ...
//! agent.report(&Report::working())?; // the session is now `working`
//! agent.report(&Report::blocked("permission"))?; // `blocked`, and the turn went up
//! # Ok(()) }
//! ```
//!
//! The engine stores what a program reports; it ignores a report whose state
//! is not one of `idle`, `working`, `done`, `blocked`, `error`. The turn
//! counter goes up each time the status leaves `working`.

use crate::EngineSpace;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

static AGENTS: AtomicU64 = AtomicU64::new(0);

/// How often the driven agent looks for its next step, in seconds.
const POLL_SECONDS: &str = "0.05";

/// One status report: what an agent says about itself.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Report {
    /// `idle`, `working`, `done`, `blocked` or `error`.
    pub state: String,
    /// `permission`, `question` or `auth`; the engine keeps it for `blocked`.
    pub kind: Option<String>,
    /// A short message.
    pub msg: Option<String>,
    /// 0..=100; the engine keeps it for `working` and `blocked`.
    pub progress: Option<u8>,
    /// The reporting program's name.
    pub app: Option<String>,
}

impl Report {
    /// A report with this state word and nothing else.
    pub fn new(state: &str) -> Report {
        Report { state: state.to_string(), kind: None, msg: None, progress: None, app: None }
    }

    pub fn idle() -> Report {
        Report::new("idle")
    }

    pub fn working() -> Report {
        Report::new("working")
    }

    pub fn done() -> Report {
        Report::new("done")
    }

    pub fn error() -> Report {
        Report::new("error")
    }

    /// Blocked on a person: `kind` is `permission`, `question` or `auth`.
    pub fn blocked(kind: &str) -> Report {
        Report { kind: Some(kind.to_string()), ..Report::new("blocked") }
    }

    #[must_use]
    pub fn msg(mut self, msg: &str) -> Report {
        self.msg = Some(msg.to_string());
        self
    }

    #[must_use]
    pub fn progress(mut self, percent: u8) -> Report {
        self.progress = Some(percent);
        self
    }

    #[must_use]
    pub fn app(mut self, app: &str) -> Report {
        self.app = Some(app.to_string());
        self
    }

    /// The report's fields as they travel: `state=blocked:kind=permission`.
    /// The message is base64, as the engine expects.
    pub fn body(&self) -> String {
        let mut body = format!("state={}", self.state);
        if let Some(kind) = &self.kind {
            body.push_str(&format!(":kind={kind}"));
        }
        if let Some(progress) = self.progress {
            body.push_str(&format!(":progress={progress}"));
        }
        if let Some(app) = &self.app {
            body.push_str(&format!(":app={app}"));
        }
        if let Some(msg) = &self.msg {
            body.push_str(&format!(":msg={}", base64(msg.as_bytes())));
        }
        body
    }

    /// The bytes a program writes to its terminal to make this report:
    /// `ESC ] 7501 ; <body> ESC \`.
    pub fn sequence(&self) -> String {
        format!("\x1b]7501;{}\x1b\\", self.body())
    }
}

/// The program (argv) of an agent that reports `reports` in order and then
/// stays alive, showing whatever is typed into it.
pub fn scripted_argv(reports: &[Report]) -> Vec<String> {
    let mut script = String::new();
    for report in reports {
        script.push_str(&format!("printf '\\033]7501;%s\\033\\\\' {}; ", quote(&report.body())));
    }
    script.push_str("exec cat");
    vec!["/bin/sh".to_string(), "-c".to_string(), script]
}

/// An agent a test drives step by step.
///
/// Steps are small files in a control folder; the agent, once started, takes
/// them in order (steps given before it starts are taken at its start). Each
/// step is visible through the engine shortly after: wait for it there (the
/// status, the turn, the screen), never with a fixed sleep.
#[derive(Debug)]
pub struct TestAgent {
    dir: PathBuf,
    steps: AtomicU64,
}

impl TestAgent {
    /// An agent controlled through `dir` (created if missing; it must be a
    /// folder of its own).
    pub fn new(dir: impl Into<PathBuf>) -> io::Result<TestAgent> {
        let dir = dir.into();
        fs::create_dir_all(&dir)?;
        Ok(TestAgent { dir, steps: AtomicU64::new(0) })
    }

    /// An agent with its own control folder inside a test space.
    pub fn in_space(space: &EngineSpace) -> io::Result<TestAgent> {
        let id = AGENTS.fetch_add(1, Ordering::Relaxed);
        TestAgent::new(space.root().join(format!("agent-{id}")))
    }

    /// The control folder.
    pub fn dir(&self) -> &Path {
        &self.dir
    }

    /// The program (argv) to start in a test terminal.
    pub fn argv(&self) -> Vec<String> {
        let script = format!(
            r#"dir="$1"; n=1
while :; do
  if [ -f "$dir/$n" ]; then
    verb=; rest=
    read -r verb rest < "$dir/$n"
    n=$((n+1))
    case "$verb" in
      report) printf '\033]7501;%s\033\\' "$rest" ;;
      print) printf '%s\n' "$rest" ;;
      exit) exit "$rest" ;;
    esac
  else
    sleep {POLL_SECONDS}
  fi
done"#
        );
        vec![
            "/bin/sh".to_string(),
            "-c".to_string(),
            script,
            "tenawa-test-agent".to_string(),
            self.dir.display().to_string(),
        ]
    }

    /// Next step: the agent reports this status.
    pub fn report(&self, report: &Report) -> io::Result<()> {
        self.step(&format!("report {}", report.body()))
    }

    /// Next step: the agent prints one line on its screen.
    pub fn print(&self, line: &str) -> io::Result<()> {
        self.step(&format!("print {}", line.replace(['\n', '\r'], " ")))
    }

    /// Next step: the agent ends with this exit code.
    pub fn exit(&self, code: u8) -> io::Result<()> {
        self.step(&format!("exit {code}"))
    }

    fn step(&self, line: &str) -> io::Result<()> {
        let number = self.steps.fetch_add(1, Ordering::SeqCst) + 1;
        // Written under another name first: the agent never sees half a step.
        let pending = self.dir.join(format!("pending-{number}"));
        fs::write(&pending, format!("{line}\n"))?;
        fs::rename(pending, self.dir.join(number.to_string()))
    }
}

fn quote(text: &str) -> String {
    format!("'{}'", text.replace('\'', "'\\''"))
}

fn base64(bytes: &[u8]) -> String {
    const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let group = [chunk[0], *chunk.get(1).unwrap_or(&0), *chunk.get(2).unwrap_or(&0)];
        let bits = (u32::from(group[0]) << 16) | (u32::from(group[1]) << 8) | u32::from(group[2]);
        for (index, shift) in [18u32, 12, 6, 0].into_iter().enumerate() {
            if index <= chunk.len() {
                out.push(char::from(ALPHABET[((bits >> shift) & 0x3f) as usize]));
            } else {
                out.push('=');
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn base64_matches_the_standard_examples() {
        let cases = [
            ("", ""),
            ("f", "Zg=="),
            ("fo", "Zm8="),
            ("foo", "Zm9v"),
            ("foob", "Zm9vYg=="),
            ("fooba", "Zm9vYmE="),
            ("foobar", "Zm9vYmFy"),
            ("hello world", "aGVsbG8gd29ybGQ="),
        ];
        for (plain, encoded) in cases {
            assert_eq!(base64(plain.as_bytes()), encoded, "{plain}");
        }
    }

    #[test]
    fn report_bodies_and_sequences() {
        assert_eq!(Report::working().body(), "state=working");
        assert_eq!(Report::blocked("permission").body(), "state=blocked:kind=permission");
        assert_eq!(
            Report::working().progress(40).app("test-agent").msg("hello world").body(),
            "state=working:progress=40:app=test-agent:msg=aGVsbG8gd29ybGQ="
        );
        assert_eq!(Report::done().sequence(), "\x1b]7501;state=done\x1b\\");
        assert_eq!(Report::idle().state, "idle");
        assert_eq!(Report::error().state, "error");
    }

    #[test]
    fn scripted_program_reports_in_order_and_stays_alive() {
        let argv = scripted_argv(&[Report::working(), Report::blocked("question")]);
        assert_eq!(&argv[..2], ["/bin/sh", "-c"]);
        assert_eq!(
            argv[2],
            "printf '\\033]7501;%s\\033\\\\' 'state=working'; \
             printf '\\033]7501;%s\\033\\\\' 'state=blocked:kind=question'; exec cat"
        );
    }

    #[test]
    fn steps_are_numbered_files_in_the_control_folder() {
        let dir = std::env::temp_dir().join(format!("tenawa-agent-test-{}", std::process::id()));
        let agent = TestAgent::new(&dir).unwrap();
        agent.report(&Report::working()).unwrap();
        agent.print("two\nlines").unwrap();
        agent.exit(3).unwrap();
        assert_eq!(fs::read_to_string(dir.join("1")).unwrap(), "report state=working\n");
        assert_eq!(fs::read_to_string(dir.join("2")).unwrap(), "print two lines\n");
        assert_eq!(fs::read_to_string(dir.join("3")).unwrap(), "exit 3\n");
        assert_eq!(fs::read_dir(&dir).unwrap().count(), 3, "no half-written steps are left");
        let argv = agent.argv();
        assert_eq!(argv.last().unwrap(), &dir.display().to_string());
        fs::remove_dir_all(&dir).unwrap();
    }
}
