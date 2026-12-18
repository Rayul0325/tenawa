//! Test-only stand-in for the `tenawa` program's `capture run` command. It
//! calls the library entry exactly as the real program will, so that the
//! end-to-end tests exercise the real thing in a real terminal. Not shipped.

use std::io::Write;
use std::process::ExitCode;
use tenawa_capture::{ProcessFacts, RUN_COMMAND, controlling_terminal, run_command};
use tenawa_core::names::dirs_from;

/// The service's inside-channel socket in the data folder, as the `tenawa`
/// program names it (`channel::SOCKET_FILE` there).
const SERVICE_SOCKET: &str = "service.sock";

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let Some(args) = args.strip_prefix(&RUN_COMMAND.map(str::to_string)) else {
        return ExitCode::from(2);
    };
    let facts = ProcessFacts {
        env: std::env::vars_os()
            .filter_map(|(key, value)| Some((key.into_string().ok()?, value.into_string().ok()?)))
            .collect(),
        cwd: std::env::current_dir().ok(),
        pid: std::process::id(),
    };
    let lookup = |key: &str| facts.env.iter().find(|(name, _)| name == key).map(|(_, value)| value.clone());
    let service = dirs_from(lookup).map(|dirs| dirs.data.join(SERVICE_SOCKET));
    let outcome = run_command(args, &facts, controlling_terminal().ok(), service.as_deref());
    let mut stdout = std::io::stdout();
    let _ = stdout.write_all(outcome.stdout().as_bytes());
    let _ = stdout.flush();
    // For the tests only: say what happened where they can read it.
    if let Some(path) = std::env::var_os("TENAWA_CAPTURE_HELPER_LOG")
        && let Ok(mut log) = std::fs::OpenOptions::new().create(true).append(true).open(path)
    {
        let _ = writeln!(log, "{outcome:?}");
    }
    ExitCode::SUCCESS
}
