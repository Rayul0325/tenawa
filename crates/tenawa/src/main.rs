//! The `tenawa` program.

use std::io::IsTerminal;
use std::path::Path;
use std::process::ExitCode;
use tenawa::Process;
use tenawa::process::{IntegrityReading, LocalZone};

fn main() -> ExitCode {
    // Before anything is started: a service this process starts must not hold the pipes of the one
    // who called (decision 0119).
    #[cfg(windows)]
    tenawa_win::keep_the_standard_handles_from_children();
    // The one place that reads the process: everything below gets these
    // values handed down.
    let text = |value: std::ffi::OsString| value.to_string_lossy().into_owned();
    let process = Process {
        args: std::env::args_os().skip(1).map(text).collect(),
        env: std::env::vars_os()
            .filter_map(|(key, value)| Some((key.into_string().ok()?, value.into_string().ok()?)))
            .collect(),
        cwd: std::env::current_dir().ok(),
        pid: std::process::id(),
        host: host_name(),
        runtime_dir: tenawa_engine::assumed_runtime_dir(Path::new("/")),
        program: std::env::current_exe().ok(),
        uid: user_id(),
        computer: None,
        integrity: process_integrity(),
        display_language: display_language(),
        stdin_terminal: std::io::stdin().is_terminal(),
        // A person is shown times in the local time this computer keeps.
        // Nothing is looked up for it here: a command that has a time to
        // show asks then, so no other command waits for it.
        local_zone: LocalZone::System,
        restart_wait: None,
        service_wait: None,
    };
    ExitCode::from(tenawa::run(&process))
}

/// The name this computer calls itself.
#[cfg(unix)]
fn host_name() -> String {
    rustix::system::uname().nodename().to_string_lossy().into_owned()
}

/// The name this computer calls itself. Windows: its `COMPUTERNAME`.
/// It is the label the service shows and the name the sessions of this computer are listed
/// under; it is not an identity check, and no join or caller check is made on it (a named
/// other computer is `host_unknown` there, whatever it is called; decision 0102).
#[cfg(windows)]
fn host_name() -> String {
    std::env::var("COMPUTERNAME").unwrap_or_default()
}

/// The user id of this process.
#[cfg(unix)]
fn user_id() -> u32 {
    rustix::process::getuid().as_raw()
}

/// Windows has no user id. `u32::MAX` is not the id of the administrator of a
/// Unix computer (0), the only id the program treats as special.
// PLACEHOLDER, not an identity (decision 0097): a constant; it must not feed join or caller checks.
#[cfg(windows)]
fn user_id() -> u32 {
    u32::MAX
}

/// The integrity level of this process. Unix has none.
#[cfg(unix)]
fn process_integrity() -> IntegrityReading {
    IntegrityReading::NotApplicable
}

/// The integrity level of this process, from its access token (`tenawa-win` is the one place that
/// reads it). A level that cannot be read is said so; nothing here decides what that means.
#[cfg(windows)]
fn process_integrity() -> IntegrityReading {
    match tenawa_win::integrity() {
        Ok(level) => IntegrityReading::Level(level),
        Err(why) => IntegrityReading::Unreadable(why),
    }
}

/// The display language of the account. Only Windows has one to read; elsewhere nothing is read (the
/// language there is the one of the settings, and `tenawa setup` is the one command that looks at the
/// environment: decision 0069).
#[cfg(unix)]
fn display_language() -> Option<u16> {
    None
}

/// The display language of the account that runs this process (the language of its Windows screens), as a
/// language id (decision 0108). Nothing is decided here: `Lang::chosen` says what it means, and only when the
/// settings choose no language.
#[cfg(windows)]
fn display_language() -> Option<u16> {
    // SAFETY: `GetUserDefaultUILanguage` takes no argument, reads and writes no memory of this program and
    // returns a plain 16-bit value; it has no condition that the caller has to meet.
    #[allow(unsafe_code)]
    let language = unsafe { windows_sys::Win32::Globalization::GetUserDefaultUILanguage() };
    Some(language)
}
