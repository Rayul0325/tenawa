//! The helper programs of the rig that keeps a child running (phase S1-가 of the tenth plan). One program
//! with a word for each, built for every platform and run only on Windows; it is not the product.
//!
//! - `facts`: say what the token of this process is like (the `RIG-FACTS` line) and end.
//! - `sleep`: wait for ten minutes (a process that only has to be there).
//! - `tree <folder>`: start a `sleep` and write its process id in `<folder>/grandchild.pid`, then end
//!   at once: a child that dies and leaves a grandchild behind, for the test of the job.
//! - `tree-facts`: say its own token, start a `facts` with plain `std::process::Command`, and say what the
//!   grandchild said (`GRANDCHILD-FACTS <line>`).
//! - `stand-in`: a stand-in for a service: wait, and when a console break reaches it say `STAND-IN=break-seen`
//!   and end with the code [`STAND_IN_EXIT`]; ended by nothing for two minutes, end with [`STAND_IN_LATE`].
//! - `server start`: the stand-in for the engine program `herdr-core.exe server start` of a test that
//!   looks at what reaches the engine program: it writes the NAMES of its environment variables, never a
//!   value, into the file that the variable [`rig::ENV_NAMES_FILE`] names, says nothing and ends with 0. It
//!   starts no engine and nothing else, and does nothing at all when the variable is not set.
//! - `break <pid>`: attach to the console of the process `pid`, ignore control events itself, and send a
//!   console break to the process group `pid` (the one that process leads). It does nothing unless the rig of
//!   a test in this very scratch folder started it (`tenawa_testkit::rig::require_parent`), because it sends a
//!   signal to whatever it is told to; it is started without a console of its own, so that the console of the
//!   test is never touched.

use std::process::ExitCode;

#[cfg(windows)]
fn main() -> ExitCode {
    windows::main()
}

#[cfg(not(windows))]
fn main() -> ExitCode {
    use std::io::Write;
    let _ = writeln!(std::io::stderr(), "tnw-rig-helper: only on Windows");
    ExitCode::from(2)
}

#[cfg(windows)]
mod windows {
    use std::io::Write;
    use std::path::PathBuf;
    use std::process::{Command, ExitCode, Stdio};
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::time::{Duration, Instant};
    use tenawa_testkit::rig::{self, STAND_IN_EXIT, STAND_IN_LATE};
    use windows_sys::Win32::System::Console::{
        AttachConsole, CTRL_BREAK_EVENT, FreeConsole, GenerateConsoleCtrlEvent, SetConsoleCtrlHandler,
    };

    /// The name the rig writes in its marker for the `break` word.
    pub const BREAK_TEST: &str = "tnw-rig-helper-break";
    /// The variable that names the file the sender of the break writes its report in (a file of the scratch
    /// folder of the test, checked like the folders of a child): attaching to another console may take the
    /// standard handles of this process away, so what it did is not told on them alone.
    pub const BREAK_REPORT: &str = "TNW_RIG_BREAK_REPORT";
    static BREAK_SEEN: AtomicBool = AtomicBool::new(false);

    fn say(text: &str) {
        let mut out = std::io::stdout();
        let _ = writeln!(out, "{text}");
        let _ = out.flush();
    }

    /// Say `text` on the standard output and, when the report file is known, in it (one line, added at the end,
    /// closed at once).
    fn say_in(report: Option<&std::path::Path>, text: &str) {
        say(text);
        if let Some(file) = report
            && let Ok(mut open) = std::fs::OpenOptions::new().create(true).append(true).open(file)
        {
            let _ = writeln!(open, "{text}");
        }
    }

    pub fn main() -> ExitCode {
        let args: Vec<String> = std::env::args().skip(1).collect();
        match args.first().map(String::as_str) {
            Some("facts") => {
                rig::lowered::print_own_facts();
                ExitCode::SUCCESS
            }
            Some("sleep") => {
                std::thread::sleep(Duration::from_secs(600));
                ExitCode::SUCCESS
            }
            Some("tree") => tree(args.get(1)),
            Some("tree-facts") => tree_facts(),
            Some("stand-in") => stand_in(),
            Some("break") => send_break(args.get(1)),
            Some("server") if args.get(1).map(String::as_str) == Some("start") => write_environment_names(),
            other => {
                say(&format!("tnw-rig-helper: unknown word {other:?}"));
                ExitCode::from(2)
            }
        }
    }

    fn me() -> Option<PathBuf> {
        std::env::current_exe().ok()
    }

    /// The stand-in for `herdr-core.exe server start`: the names of the environment variables, one on each
    /// line, into the file that the test named in [`rig::ENV_NAMES_FILE`]. Never a value; no engine.
    fn write_environment_names() -> ExitCode {
        let Some(file) = std::env::var_os(rig::ENV_NAMES_FILE).filter(|file| !file.is_empty()) else {
            return ExitCode::from(2);
        };
        let names =
            rig::environment_names(std::env::vars_os().map(|(name, _)| name.to_string_lossy().into_owned()));
        match std::fs::write(PathBuf::from(file), names) {
            Ok(()) => ExitCode::SUCCESS,
            Err(_) => ExitCode::from(3),
        }
    }

    fn tree(folder: Option<&String>) -> ExitCode {
        let (Some(folder), Some(me)) = (folder, me()) else {
            say("tnw-rig-helper tree: needs a folder");
            return ExitCode::from(2);
        };
        let grandchild = Command::new(me)
            .arg("sleep")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn();
        let Ok(grandchild) = grandchild else {
            say("tnw-rig-helper tree: the grandchild did not start");
            return ExitCode::from(3);
        };
        let target = PathBuf::from(folder).join("grandchild.pid");
        let part = PathBuf::from(folder).join("grandchild.pid.part");
        if std::fs::write(&part, grandchild.id().to_string())
            .and_then(|()| std::fs::rename(&part, &target))
            .is_err()
        {
            say("tnw-rig-helper tree: the process id could not be written");
            return ExitCode::from(4);
        }
        // The child ends here, with the grandchild still running: only the job can end the grandchild.
        ExitCode::from(5)
    }

    fn tree_facts() -> ExitCode {
        rig::lowered::print_own_facts();
        let Some(me) = me() else {
            return ExitCode::from(2);
        };
        match Command::new(me).arg("facts").stdin(Stdio::null()).output() {
            Ok(output) => {
                let said = String::from_utf8_lossy(&output.stdout);
                match said.lines().find(|line| line.starts_with(rig::FACTS_PREFIX)) {
                    Some(line) => say(&format!("GRANDCHILD-FACTS {line}")),
                    None => say(&format!("GRANDCHILD-FACTS-ERROR it said no facts: {}", said.trim())),
                }
                ExitCode::SUCCESS
            }
            Err(error) => {
                say(&format!("GRANDCHILD-FACTS-ERROR it did not start: {error}"));
                ExitCode::from(3)
            }
        }
    }

    /// The handler of console control events: a break is noted, and the main loop ends the program.
    #[allow(unsafe_code)]
    unsafe extern "system" fn on_control_event(kind: u32) -> i32 {
        if kind == CTRL_BREAK_EVENT {
            BREAK_SEEN.store(true, Ordering::SeqCst);
            1
        } else {
            0
        }
    }

    fn stand_in() -> ExitCode {
        // SAFETY: the handler is a function with the signature the call asks for that lives as long as the
        // program; adding it changes how this process answers console events, nothing else.
        #[allow(unsafe_code)]
        let installed = unsafe { SetConsoleCtrlHandler(Some(on_control_event), 1) };
        if installed == 0 {
            say("STAND-IN=no-handler");
            return ExitCode::from(6);
        }
        say("STAND-IN=ready");
        let began = Instant::now();
        while began.elapsed() < Duration::from_secs(120) {
            if BREAK_SEEN.load(Ordering::SeqCst) {
                say("STAND-IN=break-seen");
                return ExitCode::from(u8::try_from(STAND_IN_EXIT).unwrap_or(1));
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        say("STAND-IN=no-break");
        ExitCode::from(u8::try_from(STAND_IN_LATE).unwrap_or(1))
    }

    fn last() -> u32 {
        std::io::Error::last_os_error().raw_os_error().and_then(|code| u32::try_from(code).ok()).unwrap_or(0)
    }

    fn send_break(target: Option<&String>) -> ExitCode {
        // It does nothing for anybody but the rig of a test in this scratch folder; the report file is one of the
        // paths that check holds to be inside that folder.
        let scope = match rig::require_parent(BREAK_TEST, &[BREAK_REPORT]) {
            Ok(scope) => scope,
            Err(why) => {
                say(&format!("BREAK=refused {why}"));
                return ExitCode::from(3);
            }
        };
        let report = scope.folder(BREAK_REPORT).map(std::path::Path::to_path_buf);
        let report = report.as_deref();
        let Some(pid) = target.and_then(|text| text.parse::<u32>().ok()) else {
            say_in(report, "BREAK=no-pid");
            return ExitCode::from(2);
        };
        // SAFETY: no arguments; this process gives up the console it may have (it was started without one).
        #[allow(unsafe_code)]
        let _ = unsafe { FreeConsole() };
        // SAFETY: the process id of the process whose console is attached to; the call changes only this process's console.
        #[allow(unsafe_code)]
        let attached = unsafe { AttachConsole(pid) };
        if attached == 0 {
            say_in(report, &format!("BREAK=attach-failed error {}", last()));
            return ExitCode::from(4);
        }
        // SAFETY: no handler and `TRUE` means this process ignores console control events, so that what it sends does not stop it.
        #[allow(unsafe_code)]
        let ignored = unsafe { SetConsoleCtrlHandler(None, 1) };
        if ignored == 0 {
            say_in(report, &format!("BREAK=ignore-failed error {}", last()));
            return ExitCode::from(5);
        }
        // SAFETY: the event is `CTRL_BREAK_EVENT` and the group is the one the target process leads (it was started
        // as the leader of a new process group); the console that receives it is the one attached above.
        #[allow(unsafe_code)]
        let sent = unsafe { GenerateConsoleCtrlEvent(CTRL_BREAK_EVENT, pid) };
        if sent == 0 {
            say_in(report, &format!("BREAK=send-failed error {}", last()));
            return ExitCode::from(6);
        }
        say_in(report, "BREAK=sent");
        std::thread::sleep(Duration::from_millis(300));
        // SAFETY: no arguments; gives the attached console back.
        #[allow(unsafe_code)]
        let _ = unsafe { FreeConsole() };
        ExitCode::SUCCESS
    }
}
