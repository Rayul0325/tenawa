//! What the program knows about its own process.
//!
//! `main` reads these once, at its top, and hands the value down. Nothing
//! else in this crate looks at the process environment, the current folder
//! or the host name.
//!
//! One thing is asked later, and here: which local time this computer
//! keeps ([`LocalZone::offset_s`]). `main` only says that it is this
//! computer's, and the operating system is asked when a command has a time
//! to show a person, so that every other command (the capture line at the
//! start of each shell, the service) reads nothing for it.

use crate::lang::Words;
use std::path::PathBuf;
use std::sync::Arc;
use tenawa_core::System;
use tenawa_core::descriptor::Integrity;
use tenawa_core::names::{Dirs, dirs_from};
use tenawa_engine::with_runtime_dir;
use tenawa_setup::Boundary;
use tenawa_store::chrono::{DateTime, Local, TimeZone, Utc};

/// The variable the engine sets inside a terminal it runs: that terminal's
/// address. `tenawa hide` without an id means this session.
pub const ENGINE_TERMINAL_VAR: &str = tenawa_capture::ENGINE_SESSION_VAR;

/// The variable the engine sets inside a terminal it runs: the socket of
/// the engine that terminal belongs to.
pub const ENGINE_TERMINAL_SOCKET_VAR: &str = "HC_TERMINAL_SOCKET";

/// The local time in which the text for a person shows a time.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LocalZone {
    /// A clock that is this many seconds east of UTC at every moment. A
    /// test says the one it wants; `Fixed(0)`, UTC, is what a process has
    /// that says nothing.
    Fixed(i32),
    /// The local time this computer keeps. `main` says so; the operating
    /// system is asked only once a command has a time to show.
    System,
}

impl Default for LocalZone {
    fn default() -> LocalZone {
        LocalZone::Fixed(0)
    }
}

impl LocalZone {
    /// How many seconds east of UTC this local time is at `moment`.
    ///
    /// For [`LocalZone::System`] this is the one place that asks which
    /// local time this computer keeps (its time zone, as the operating
    /// system has it): the offset that held at that moment, so a time from
    /// the other side of a change of the clocks is shown as the clock then
    /// had it.
    pub fn offset_s(self, moment: DateTime<Utc>) -> i32 {
        match self {
            LocalZone::Fixed(offset_s) => offset_s,
            LocalZone::System => Local.offset_from_utc_datetime(&moment.naive_utc()).local_minus_utc(),
        }
    }
}

/// The integrity level of this process, as `main` read it from the process's access token.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum IntegrityReading {
    /// Not applicable: this operating system has no such level (Unix), or nothing has read it
    /// (a process that a test makes up).
    #[default]
    NotApplicable,
    /// The level that was read.
    Level(Integrity),
    /// The level could not be read; the string says why, for a log and not for a person.
    Unreadable(String),
}

/// What the integrity of the process decides about running the service (decision 0102).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ServiceMay {
    /// It may.
    Run,
    /// It may not, and the reason says why.
    NotRun(IntegrityRefusal),
}

/// Why a process at this integrity may not run the service.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IntegrityRefusal {
    /// High or above: an administrator window, an elevated SSH session, the system's own.
    TooHigh,
    /// Below medium: a sandbox, or a process that was lowered further.
    TooLow,
    /// The level could not be read, and a service does not run on a guess.
    Unreadable,
}

/// May a service run at this integrity? The service runs only at the medium level (decision 0102):
/// the objects a high process makes are owned by the Administrators group, an engine that a high
/// service is attached to cannot be opened by the programs of the person's screen (seen on a
/// runner, in the plan of the service), and a level below medium is a sandbox that a service is
/// not meant to run in. Medium, and the "medium plus" that Windows also has, is the level of an
/// ordinary process of a person. Where there is no such level (Unix) nothing is asked.
///
/// The level, not the elevation flag of the token: the two disagree (a restricted token without
/// the flag that marks it as lowered reads medium and elevated at once; with it, medium and not
/// elevated, as decision 0100 and 0101 saw on a runner).
///
/// On Windows `serve_after_the_integrity_rule` (`service_body.rs`; `service_windows.rs` hands it the pieces of Windows) calls this first, before anything
/// is made, and refuses to serve when the reading says no; on Unix nothing is asked.
pub fn may_serve(reading: &IntegrityReading) -> ServiceMay {
    match reading {
        IntegrityReading::NotApplicable => ServiceMay::Run,
        IntegrityReading::Unreadable(_) => ServiceMay::NotRun(IntegrityRefusal::Unreadable),
        IntegrityReading::Level(Integrity::Medium) => ServiceMay::Run,
        IntegrityReading::Level(Integrity::High | Integrity::System) => {
            ServiceMay::NotRun(IntegrityRefusal::TooHigh)
        }
        IntegrityReading::Level(Integrity::Untrusted | Integrity::Low) => {
            ServiceMay::NotRun(IntegrityRefusal::TooLow)
        }
    }
}

impl IntegrityRefusal {
    /// What to tell a person. It says what the code knows (the level that was read, or that none
    /// could be) and not how the process came to have it; the way out is the same for every
    /// cause.
    pub fn words(self) -> Words {
        match self {
            IntegrityRefusal::TooHigh => Words::new(
                "The tenawa service does not run with administrator rights: this process runs at a high integrity level, as a process does that was started from an administrator window or from an elevated SSH session. Start `tenawa serve` again from a window that is not elevated.",
                "tenawa 서비스는 관리자 권한으로 돌지 않습니다. 이 프로세스는 높은 무결성 수준으로 돌고 있습니다(관리자 창이나 높은 권한으로 연 SSH 세션에서 시작한 프로세스가 그렇습니다). 높은 권한이 아닌 창에서 `tenawa serve` 를 다시 시작하세요.",
            ),
            IntegrityRefusal::TooLow => Words::new(
                "The tenawa service does not run at a lower integrity level than an ordinary window has: this process runs at a low one, as a process does that runs in a sandbox. Start `tenawa serve` again from an ordinary window.",
                "tenawa 서비스는 보통 창보다 낮은 무결성 수준으로는 돌지 않습니다. 이 프로세스는 낮은 수준으로 돌고 있습니다(샌드박스 안의 프로세스가 그렇습니다). 보통 창에서 `tenawa serve` 를 다시 시작하세요.",
            ),
            IntegrityRefusal::Unreadable => Words::new(
                "The tenawa service does not run when it cannot tell at which integrity level this process runs, and that could not be read. Start `tenawa serve` again from an ordinary window.",
                "이 프로세스가 어느 무결성 수준으로 도는지 읽지 못해서 tenawa 서비스를 켜지 않습니다. 보통 창에서 `tenawa serve` 를 다시 시작하세요.",
            ),
        }
    }
}

/// One process, as `main` found it.
///
/// `Debug` never prints a value of the environment (it may hold secrets) nor a word of the command line (it may
/// hold a text or a key): it names the variables and counts the words.
#[derive(Clone, PartialEq, Eq, Default)]
pub struct Process {
    /// The words after the program name.
    pub args: Vec<String>,
    /// The process environment.
    pub env: Vec<(String, String)>,
    /// The current folder.
    pub cwd: Option<PathBuf>,
    /// The process id.
    pub pid: u32,
    /// The computer's own host name, as the operating system has it.
    pub host: String,
    /// The runtime folder the engine uses when `XDG_RUNTIME_DIR` is not set
    /// (`tenawa_engine::assumed_runtime_dir`).
    pub runtime_dir: Option<PathBuf>,
    /// The program file this process runs, as the operating system names it.
    pub program: Option<PathBuf>,
    /// The id of the user this process runs as.
    pub uid: u32,
    /// The computer this is taken for. `None`, as the program leaves it: the one it was built for and runs
    /// on. A test names another, to run the branches of `setup` and `uninstall` for that system on the
    /// computer it runs on; it cannot name one without saying what its programs and addresses are
    /// ([`Pretend`]).
    pub computer: Option<Pretend>,
    /// The integrity level of this process (Windows; "not applicable" elsewhere). Nothing reads
    /// it yet: the service's rule ([`may_serve`]) is waiting for the phase that runs the service
    /// there.
    pub integrity: IntegrityReading,
    /// The display language of the account that runs this process, as Windows names it (a language id,
    /// `GetUserDefaultUILanguage`; decision 0108). `None`: not read, which is what every other operating
    /// system gives, and what a process that a test makes up gives unless the test says one. Only
    /// [`crate::lang::Lang::chosen`] reads it.
    pub display_language: Option<u16>,
    /// Whether standard input is a terminal: somebody can be asked.
    pub stdin_terminal: bool,
    /// The local time in which a command shows a person a time: this
    /// computer's own for the program, UTC for a process that says nothing.
    pub local_zone: LocalZone,
    /// How long a command waits before it asks the service again after the
    /// service said it is starting over. `None`: [`crate::channel::RESTART_WAIT`].
    pub restart_wait: Option<std::time::Duration>,
    /// The longest `tenawa setup` waits for the service it has just started
    /// (and the engine the service starts) before it reports. `None`:
    /// ten seconds. A test says a short one.
    pub service_wait: Option<std::time::Duration>,
}

/// A computer that a test makes up for the commands that change one (`setup`, `uninstall`, `capture`,
/// `address`): its kind, and the only thing through which they run a program or fetch an address there.
#[derive(Clone)]
pub struct Pretend {
    /// As `std::env::consts::OS` words it.
    pub os: &'static str,
    /// As `std::env::consts::ARCH` words it.
    pub arch: &'static str,
    /// Stands in for every program and every address of this computer.
    pub boundary: Arc<dyn Boundary + Send + Sync>,
}

impl PartialEq for Pretend {
    fn eq(&self, other: &Pretend) -> bool {
        (self.os, self.arch) == (other.os, other.arch)
            && std::ptr::addr_eq(Arc::as_ptr(&self.boundary), Arc::as_ptr(&other.boundary))
    }
}

impl Eq for Pretend {}

impl std::fmt::Debug for Pretend {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(formatter, "Pretend({} {})", self.os, self.arch)
    }
}

impl std::fmt::Debug for Process {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("Process")
            .field("args", &format_args!("<{} words>", self.args.len()))
            .field("env_names", &self.env.iter().map(|(name, _)| name).collect::<Vec<_>>())
            .field("cwd", &self.cwd)
            .field("pid", &self.pid)
            .field("host", &self.host)
            .field("runtime_dir", &self.runtime_dir)
            .field("program", &self.program)
            .field("uid", &self.uid)
            .field("computer", &self.computer)
            .field("integrity", &self.integrity)
            .field("display_language", &self.display_language)
            .field("stdin_terminal", &self.stdin_terminal)
            .field("local_zone", &self.local_zone)
            .field("restart_wait", &self.restart_wait)
            .field("service_wait", &self.service_wait)
            .finish()
    }
}

impl Process {
    /// One variable of the environment. An empty value counts as unset.
    pub fn var(&self, key: &str) -> Option<String> {
        self.env
            .iter()
            .find(|(name, _)| name == key)
            .map(|(_, value)| value.clone())
            .filter(|v| !v.is_empty())
    }

    /// One variable as Windows names it, without regard to case: what a `%NAME%` of a stored `PATH`
    /// stands for.
    pub fn var_of_any_case(&self, key: &str) -> Option<String> {
        self.env
            .iter()
            .find(|(name, _)| name.eq_ignore_ascii_case(key))
            .map(|(_, value)| value.clone())
            .filter(|v| !v.is_empty())
    }

    /// The operating system of this computer (the one named in `computer`, or the one the program was built
    /// for).
    pub fn os(&self) -> &'static str {
        self.computer.as_ref().map_or(std::env::consts::OS, |computer| computer.os)
    }

    /// Its architecture, the same way.
    pub fn arch(&self) -> &'static str {
        self.computer.as_ref().map_or(std::env::consts::ARCH, |computer| computer.arch)
    }

    /// The environment as a lookup function.
    pub fn lookup(&self) -> impl Fn(&str) -> Option<String> + '_ {
        |key| self.var(key)
    }

    /// The lookup that finds the engine where it really listens.
    pub fn engine_lookup(&self) -> impl Fn(&str) -> Option<String> + '_ {
        with_runtime_dir(self.lookup(), self.runtime_dir.clone())
    }

    /// tenawa's folders on this computer; `None` when nothing names them.
    pub fn dirs(&self) -> Option<Dirs> {
        dirs_from(self.lookup())
    }

    /// The owner's home folder, when the environment names one: `HOME`, on
    /// Windows `USERPROFILE`.
    pub fn home(&self) -> Option<PathBuf> {
        self.home_on(System::THIS)
    }

    /// [`Process::home`] by the rules of `system`.
    fn home_on(&self, system: System) -> Option<PathBuf> {
        let variable = match system {
            System::Unix => "HOME",
            System::Windows => "USERPROFILE",
        };
        self.var(variable).map(PathBuf::from)
    }

    /// The engine session this process runs inside, if it does.
    pub fn engine_terminal(&self) -> Option<String> {
        self.var(ENGINE_TERMINAL_VAR)
    }

    /// The socket of the engine the terminal this process runs in belongs
    /// to, if it runs in one.
    pub fn engine_terminal_socket(&self) -> Option<String> {
        self.var(ENGINE_TERMINAL_SOCKET_VAR)
    }

    /// The name this computer goes by when the settings give none: the
    /// operating system's host name without its domain.
    pub fn short_host(&self) -> String {
        let name = self.host.split('.').next().unwrap_or_default().trim();
        if name.is_empty() { "local".to_string() } else { name.to_string() }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn process(env: &[(&str, &str)]) -> Process {
        Process {
            env: env.iter().map(|(key, value)| ((*key).to_string(), (*value).to_string())).collect(),
            ..Process::default()
        }
    }

    #[test]
    fn the_debug_of_a_process_never_prints_a_value_of_the_environment_or_a_word_of_the_command() {
        let mut process =
            process(&[("HOME", "/h"), ("API_TOKEN", "value-that-must-not-show-1"), ("Path", "x")]);
        process.args = vec!["say".to_string(), "word-that-must-not-show-2".to_string()];
        for shown in [format!("{process:?}"), format!("{process:#?}"), format!("{:?}", Some(&process))] {
            assert!(!shown.contains("must-not-show"), "{shown}");
            assert!(shown.contains("API_TOKEN") && shown.contains("<2 words>"), "{shown}");
        }
        // The other fields are still said.
        let shown = format!("{:?}", Process { pid: 4242, ..process });
        assert!(shown.contains("4242") && shown.contains("Process"), "{shown}");
    }

    #[test]
    fn an_empty_variable_counts_as_unset() {
        let process = process(&[("HOME", "/h"), ("HC_TERMINAL_ID", ""), ("LANG", "ko")]);
        assert_eq!(process.var("HOME").as_deref(), Some("/h"));
        assert_eq!(process.var("HC_TERMINAL_ID"), None);
        assert_eq!(process.engine_terminal(), None);
        assert_eq!(process.var("NOPE"), None);
    }

    #[test]
    fn the_home_folder_is_home_and_on_windows_the_profile_folder() {
        let both = process(&[("HOME", "/h"), ("USERPROFILE", "/profile")]);
        assert_eq!(both.home_on(System::Unix), Some(PathBuf::from("/h")));
        assert_eq!(both.home_on(System::Windows), Some(PathBuf::from("/profile")));
        // Neither stands in for the other.
        assert_eq!(process(&[("HOME", "/h")]).home_on(System::Windows), None);
        assert_eq!(process(&[("USERPROFILE", "/profile")]).home_on(System::Unix), None);
    }

    // Unix only: `home()` reads `HOME` there; the rule of each system is tested above.
    #[cfg(unix)]
    #[test]
    fn folders_and_the_engine_session_come_from_the_environment() {
        let inside = process(&[("HOME", "/h"), ("TENAWA_DATA_DIR", "/d"), ("HC_TERMINAL_ID", "t7")]);
        let dirs = inside.dirs().unwrap();
        assert_eq!(dirs.data, PathBuf::from("/d"));
        assert_eq!(dirs.config, PathBuf::from("/h/.config/tenawa"));
        assert_eq!(inside.engine_terminal().as_deref(), Some("t7"));
        assert_eq!(process(&[]).dirs(), None);
        assert_eq!(inside.home(), Some(PathBuf::from("/h")));
        assert_eq!(process(&[("HOME", "")]).home(), None);
    }

    #[test]
    fn the_engine_lookup_fills_a_missing_runtime_folder_only() {
        let mut found = process(&[("HOME", "/h")]);
        found.runtime_dir = Some(PathBuf::from("/run/user/7"));
        assert_eq!(found.engine_lookup()("XDG_RUNTIME_DIR").as_deref(), Some("/run/user/7"));
        assert_eq!(found.lookup()("XDG_RUNTIME_DIR"), None);
        assert_eq!(found.engine_lookup()("HOME").as_deref(), Some("/h"));
    }

    #[test]
    fn a_process_that_says_nothing_shows_times_in_utc_and_a_fixed_zone_has_its_offset_at_every_moment() {
        assert_eq!(Process::default().local_zone, LocalZone::Fixed(0));
        let at = |text: &str| DateTime::parse_from_rfc3339(text).unwrap().with_timezone(&Utc);
        for moment in [at("2026-01-15T12:00:00Z"), at("2026-07-15T12:00:00Z")] {
            assert_eq!(LocalZone::default().offset_s(moment), 0);
            assert_eq!(LocalZone::Fixed(9 * 3600).offset_s(moment), 9 * 3600);
            assert_eq!(LocalZone::Fixed(-5 * 3600).offset_s(moment), -5 * 3600);
        }
    }

    #[test]
    fn the_short_host_name_has_no_domain() {
        let named = |host: &str| Process { host: host.to_string(), ..Process::default() }.short_host();
        assert_eq!(named("studio.local"), "studio");
        assert_eq!(named("studio"), "studio");
        assert_eq!(named(""), "local");
        assert_eq!(named(".local"), "local");
    }

    #[test]
    fn a_service_may_run_at_the_medium_level_alone() {
        let at = |level| may_serve(&IntegrityReading::Level(level));
        assert_eq!(at(Integrity::Medium), ServiceMay::Run);
        assert_eq!(at(Integrity::High), ServiceMay::NotRun(IntegrityRefusal::TooHigh));
        assert_eq!(at(Integrity::System), ServiceMay::NotRun(IntegrityRefusal::TooHigh));
        assert_eq!(at(Integrity::Low), ServiceMay::NotRun(IntegrityRefusal::TooLow));
        assert_eq!(at(Integrity::Untrusted), ServiceMay::NotRun(IntegrityRefusal::TooLow));
        // A level that could not be read is no leave to run; where there is no level, none is asked.
        assert_eq!(
            may_serve(&IntegrityReading::Unreadable("no token".to_string())),
            ServiceMay::NotRun(IntegrityRefusal::Unreadable)
        );
        assert_eq!(may_serve(&IntegrityReading::NotApplicable), ServiceMay::Run);
        assert_eq!(may_serve(&Process::default().integrity), ServiceMay::Run, "a process that says nothing");
    }

    /// The sentences are pinned word for word, in both languages.
    #[test]
    fn the_refusals_say_what_to_do_in_both_languages() {
        let high = IntegrityRefusal::TooHigh.words();
        assert_eq!(
            high.en,
            "The tenawa service does not run with administrator rights: this process runs at a high integrity level, as a process does that was started from an administrator window or from an elevated SSH session. Start `tenawa serve` again from a window that is not elevated."
        );
        assert_eq!(
            high.ko,
            "tenawa 서비스는 관리자 권한으로 돌지 않습니다. 이 프로세스는 높은 무결성 수준으로 돌고 있습니다(관리자 창이나 높은 권한으로 연 SSH 세션에서 시작한 프로세스가 그렇습니다). 높은 권한이 아닌 창에서 `tenawa serve` 를 다시 시작하세요."
        );
        let low = IntegrityRefusal::TooLow.words();
        assert_eq!(
            low.en,
            "The tenawa service does not run at a lower integrity level than an ordinary window has: this process runs at a low one, as a process does that runs in a sandbox. Start `tenawa serve` again from an ordinary window."
        );
        assert_eq!(
            low.ko,
            "tenawa 서비스는 보통 창보다 낮은 무결성 수준으로는 돌지 않습니다. 이 프로세스는 낮은 수준으로 돌고 있습니다(샌드박스 안의 프로세스가 그렇습니다). 보통 창에서 `tenawa serve` 를 다시 시작하세요."
        );
        let unread = IntegrityRefusal::Unreadable.words();
        assert_eq!(
            unread.en,
            "The tenawa service does not run when it cannot tell at which integrity level this process runs, and that could not be read. Start `tenawa serve` again from an ordinary window."
        );
        assert_eq!(
            unread.ko,
            "이 프로세스가 어느 무결성 수준으로 도는지 읽지 못해서 tenawa 서비스를 켜지 않습니다. 보통 창에서 `tenawa serve` 를 다시 시작하세요."
        );
        // The way out is the same for all three: a window that is not elevated and not lowered.
        for refusal in [IntegrityRefusal::TooHigh, IntegrityRefusal::TooLow, IntegrityRefusal::Unreadable] {
            let words = refusal.words();
            assert!(words.en.contains("`tenawa serve`") && words.ko.contains("`tenawa serve`"));
        }
    }
}
