#![cfg(unix)]
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
//! The capture line in real shells, with a stand-in for the tenawa program
//! that only records how it was called and answers what the test tells it
//! to. No engine is involved: this is about what the line itself does and,
//! above all, that every failure leaves an ordinary shell.
//!
//! The line calls the program only in a shell that a person could be sitting
//! at: interactive, started without a command string, its standard input a
//! terminal. So the shell runs in a window of its own here (a
//! pseudo-terminal) and the test types into it.

mod common;

use common::{PATIENCE, Pty, prompt_line, shell_installed, startup_file, without_system_completion};
use std::io::Write;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Output, Stdio};
use std::time::{Duration, Instant};
use tenawa_capture::{Shell, capture_line};
use tenawa_testkit::EngineSpace;

/// The prompt [`prompt_line`] sets.
const PROMPT: &str = "ready> ";

/// What a test types to see that the shell went on: the shell prints
/// `still-here`, which is not what was typed (the window shows that too).
const SAY_STILL_HERE: &str = "echo still''-here";
const STILL_HERE: &str = "still-here";

/// A scratch home whose start-up file holds the capture line, and a
/// stand-in `tenawa` on the `PATH`.
struct Home {
    space: EngineSpace,
    shell: Shell,
}

/// What became of a shell in a window.
struct Seen {
    /// The exit code the shell left with.
    code: u32,
    /// The text on the window's screen at the end.
    screen: String,
    /// Everything that was written to the window.
    drawn: String,
}

impl Home {
    fn new(shell: Shell) -> Home {
        let home = Home { space: EngineSpace::new().unwrap(), shell };
        home.install_stand_in(&home.space.root().join("bin").join("tenawa"));
        home.write_line("tenawa");
        home
    }

    /// The stand-in: appends its arguments to `calls` and prints `answer`.
    fn install_stand_in(&self, path: &Path) {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        let home = self.space.home();
        let script = format!(
            "#!/bin/sh\necho \"$*\" >> '{calls}'\nif [ -f '{answer}' ]; then cat '{answer}'; fi\n\
             if [ -f '{status}' ]; then exit \"$(cat '{status}')\"; fi\n",
            calls = home.join("calls").display(),
            answer = home.join("answer").display(),
            status = home.join("status").display(),
        );
        std::fs::write(path, script).unwrap();
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
    }

    /// The start-up file: the capture line first, then a fixed prompt.
    fn write_line(&self, program: &str) {
        let line = capture_line(self.shell, program).unwrap();
        self.write_startup_file(&format!("{line}\n{}\n", prompt_line(self.shell)));
    }

    fn write_startup_file(&self, text: &str) {
        let file = startup_file(&self.space, self.shell);
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(&file, text).unwrap();
        without_system_completion(&self.space, self.shell);
        if self.shell == Shell::Bash {
            // A login bash reads only this file.
            std::fs::write(self.space.home().join(".bash_profile"), ". ~/.bashrc\n").unwrap();
        }
    }

    fn startup_file(&self) -> PathBuf {
        startup_file(&self.space, self.shell)
    }

    /// What the stand-in prints, and the status it leaves with.
    fn answer(&self, text: &str, status: u8) {
        std::fs::write(self.space.home().join("answer"), text).unwrap();
        std::fs::write(self.space.home().join("status"), status.to_string()).unwrap();
    }

    /// How the stand-in was called, one call per line.
    fn calls(&self) -> Vec<String> {
        std::fs::read_to_string(self.space.home().join("calls"))
            .unwrap_or_default()
            .lines()
            .map(str::to_string)
            .collect()
    }

    /// Open a window with the shell in it, started with these arguments
    /// (clean environment plus `env`), and type `lines` into it, each at a
    /// prompt of its own, then `exit`. A shell that ends before a prompt
    /// (the line made it leave) gets nothing typed.
    fn window(&self, args: &[&str], env: &[(&str, &str)], lines: &[&str]) -> Seen {
        let mut argv = vec![self.shell.name().to_string()];
        argv.extend(args.iter().map(|word| (*word).to_string()));
        let mut env = env.to_vec();
        env.push(("BASH_SILENCE_DEPRECATION_WARNING", "1"));
        let mut window = Pty::spawn(&self.space, &argv, &self.space.home(), &env, 80, 24);
        for (typed, line) in lines.iter().chain(&["exit"]).enumerate() {
            if !at_prompt(&mut window, typed + 1) {
                break;
            }
            window.type_line(line);
        }
        let code = window.wait_exit();
        // Everything the shell wrote has been taken once the window is closed.
        let started = Instant::now();
        while !window.closed_by_program() {
            assert!(started.elapsed() < PATIENCE, "the window stayed open after its shell left");
            std::thread::sleep(Duration::from_millis(5));
        }
        Seen { code, screen: window.text(), drawn: String::from_utf8_lossy(&window.raw()).into_owned() }
    }

    /// An interactive shell in a window (it reads the start-up file) that is
    /// then told `lines`.
    fn interactive(&self, lines: &[&str], env: &[(&str, &str)]) -> Seen {
        self.window(&["-i"], env, lines)
    }

    /// Run the shell with these arguments, without a window: its standard
    /// input is `input` (a pipe), its output is collected.
    fn piped(&self, args: &[&str], input: &str) -> Output {
        let mut command = self.space.command(self.shell.name());
        command.args(args).env("BASH_SILENCE_DEPRECATION_WARNING", "1");
        command.current_dir(self.space.home());
        command.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped());
        let mut child = command.spawn().unwrap();
        child.stdin.take().unwrap().write_all(input.as_bytes()).unwrap();
        child.wait_with_output().unwrap()
    }
}

/// Wait until the window shows its `count`-th prompt. `false`: the shell
/// ended first.
fn at_prompt(window: &mut Pty, count: usize) -> bool {
    let started = Instant::now();
    loop {
        if window.text().matches(PROMPT).count() >= count {
            return true;
        }
        if window.exited().is_some() {
            return false;
        }
        assert!(
            started.elapsed() < PATIENCE,
            "timed out waiting for prompt {count}\n--- screen ---\n{}",
            window.text()
        );
        std::thread::sleep(Duration::from_millis(5));
    }
}

fn stdout(output: &Output) -> String {
    String::from_utf8_lossy(&output.stdout).into_owned()
}

fn stderr(output: &Output) -> String {
    String::from_utf8_lossy(&output.stderr).into_owned()
}

fn shells() -> Vec<Shell> {
    Shell::ALL.into_iter().filter(|shell| shell_installed(*shell)).collect()
}

#[test]
fn an_exit_code_from_the_command_ends_the_shell_with_it() {
    for shell in shells() {
        let home = Home::new(shell);
        for code in [0u8, 7, 255] {
            home.answer(&format!("{code}\n"), 0);
            let seen = home.interactive(&[SAY_STILL_HERE], &[]);
            assert_eq!(seen.code, u32::from(code), "{}: {}", shell.name(), seen.drawn);
            assert!(
                !seen.drawn.contains(PROMPT),
                "the shell left before doing anything else: {}",
                seen.drawn
            );
        }
        assert_eq!(home.calls(), vec![format!("capture run --shell {}", shell.name()); 3]);
    }
}

/// fish cannot leave from its start-up file with `exit` (that only skips the
/// rest of the file), so its line puts the system's shell in fish's place to
/// leave with the code. Every failure must leave an ordinary shell, this one
/// too: where that program is not there, fish goes on, reads the rest of its
/// start-up file and works.
#[test]
fn a_fish_that_cannot_hand_its_place_over_goes_on_as_an_ordinary_shell() {
    if !shell_installed(Shell::Fish) {
        return;
    }
    let home = Home::new(Shell::Fish);
    home.answer("7\n", 0);
    // The line as it is, but for the program it hands over to.
    let line = capture_line(Shell::Fish, "tenawa").unwrap();
    assert_eq!(line.matches("exec /bin/sh ").count(), 1, "{line}");
    let line = line.replace("exec /bin/sh ", "exec /nowhere/sh ");
    home.write_startup_file(&format!("{line}\n{}\n", prompt_line(Shell::Fish)));
    // The prompt is set below the line: it shows only if the rest was read.
    let seen = home.interactive(&[SAY_STILL_HERE], &[]);
    assert_eq!(seen.code, 0, "{}", seen.drawn);
    assert!(seen.screen.contains(STILL_HERE), "{}", seen.drawn);
    assert_eq!(home.calls(), ["capture run --shell fish"]);
}

#[test]
fn no_answer_means_the_shell_simply_goes_on() {
    for shell in shells() {
        let home = Home::new(shell);
        // Not captured, whatever status the command leaves with (a crash included).
        for status in [0u8, 1, 139] {
            home.answer("", status);
            let seen = home.interactive(&[SAY_STILL_HERE], &[]);
            assert_eq!(seen.code, 0, "{}: {}", shell.name(), seen.drawn);
            assert!(seen.screen.contains(STILL_HERE), "{}: {}", shell.name(), seen.drawn);
        }
        assert_eq!(home.calls().len(), 3);
    }
}

#[test]
fn an_answer_that_is_not_an_exit_code_is_ignored() {
    for shell in shells() {
        let home = Home::new(shell);
        for answer in
            ["oops\n", "7 up\n", "-1\n", "7x\n", "x7\n", "1\n2\n", " \n", "$(echo 9)\n", "; exit 9\n"]
        {
            home.answer(answer, 0);
            let seen = home.interactive(&[SAY_STILL_HERE], &[]);
            assert_eq!(seen.code, 0, "{} with {answer:?}: {}", shell.name(), seen.drawn);
            assert!(seen.screen.contains(STILL_HERE), "{} with {answer:?}: {}", shell.name(), seen.drawn);
        }
    }
}

/// A script in a window: no command string, the window on its standard
/// input, and still nothing to capture, because the shell is not interactive.
#[test]
fn a_shell_that_is_not_interactive_never_runs_the_command() {
    for shell in shells() {
        let home = Home::new(shell);
        home.answer("7\n", 0);
        let file = home.startup_file().display().to_string();
        // Reading the start-up file from a script must do nothing at all.
        let script = home.space.home().join("script");
        std::fs::write(&script, format!("source '{file}'\necho {STILL_HERE}\n")).unwrap();
        let seen = home.window(&[&script.display().to_string()], &[], &[]);
        assert_eq!(seen.code, 0, "{}: {}", shell.name(), seen.drawn);
        assert!(seen.screen.contains(STILL_HERE), "{}: {}", shell.name(), seen.drawn);
        assert!(home.calls().is_empty(), "{:?}", home.calls());
    }
}

/// `zsh -i -c '<command>'` reads the start-up file as an interactive shell
/// (`ssh -t host 'zsh -ic …'`, a tool that starts its shell with `-i`). The
/// command must run, in that shell: captured, the window would sit at the
/// inner shell's prompt and the command would never run.
#[test]
fn a_shell_started_with_a_command_never_runs_the_capture_command() {
    for shell in shells() {
        if shell == Shell::Fish {
            // fish gives its start-up file no way to see the command string
            // (see the `line` module): `fish -i -c` in a window is captured.
            continue;
        }
        let home = Home::new(shell);
        home.answer("7\n", 0);
        // In a window: only the command string keeps the line from calling.
        let seen = home.window(&["-i", "-c", "echo the-command-ran; exit 9"], &[], &[]);
        assert_eq!(seen.code, 9, "{}: the command's own exit code: {}", shell.name(), seen.drawn);
        assert!(seen.screen.contains("the-command-ran"), "{}: {}", shell.name(), seen.drawn);
        assert!(home.calls().is_empty(), "{:?}", home.calls());
    }
}

/// `zsh -i <script file>` in a window is an interactive shell with the
/// window on its standard input and no command string, and it reads the
/// start-up file. The script must run, in that shell: captured, the window
/// would sit at the inner shell's prompt and the script would never run.
/// (bash and fish give their start-up file no way to see the script file:
/// see the `line` module.)
#[test]
fn a_zsh_started_with_a_script_file_never_runs_the_capture_command() {
    if !shell_installed(Shell::Zsh) {
        return;
    }
    let home = Home::new(Shell::Zsh);
    home.answer("7\n", 0);
    // By its full path: a login shell may rebuild `PATH` before it reads the line.
    home.write_line(&home.space.root().join("bin").join("tenawa").display().to_string());
    let script = home.space.home().join("script");
    std::fs::write(&script, "echo the-script''-ran with $1\nexit 9\n").unwrap();
    let script = script.display().to_string();
    // In a window: only the script file keeps the line from calling.
    for args in [vec!["-i", script.as_str(), "its-word"], vec!["-l", "-i", script.as_str(), "its-word"]] {
        let seen = home.window(&args, &[], &[]);
        assert_eq!(seen.code, 9, "{args:?}: the script's own exit code: {}", seen.drawn);
        assert!(seen.screen.contains("the-script-ran with its-word"), "{args:?}: {}", seen.drawn);
        assert!(home.calls().is_empty(), "{args:?}: {:?}", home.calls());
    }
    // The same home does capture a window that runs no script.
    let seen = home.interactive(&[SAY_STILL_HERE], &[]);
    assert_eq!(seen.code, 7, "{}", seen.drawn);
    assert_eq!(home.calls(), ["capture run --shell zsh"]);
}

/// An interactive shell that reads its commands from a pipe (`… | zsh -i`):
/// captured, it would leave with the inner shell's exit code and never read
/// them.
#[test]
fn a_shell_whose_standard_input_is_not_a_terminal_never_runs_the_capture_command() {
    for shell in shells() {
        let home = Home::new(shell);
        home.answer("7\n", 0);
        // No command string: only the standard input keeps the line from calling.
        let output = home.piped(&["-i"], &format!("echo {STILL_HERE}\n"));
        assert_eq!(output.status.code(), Some(0), "{}: {}", shell.name(), stderr(&output));
        assert!(stdout(&output).contains(STILL_HERE), "{}: {}", shell.name(), stderr(&output));
        assert!(home.calls().is_empty(), "{:?}", home.calls());
    }
}

#[test]
fn a_shell_inside_an_engine_session_never_runs_the_command() {
    for shell in shells() {
        let home = Home::new(shell);
        home.answer("7\n", 0);
        let seen = home.interactive(&[SAY_STILL_HERE], &[("HC_TERMINAL_ID", "t3")]);
        assert_eq!(seen.code, 0, "{}: {}", shell.name(), seen.drawn);
        assert!(seen.screen.contains(STILL_HERE), "{}: {}", shell.name(), seen.drawn);
        assert!(home.calls().is_empty(), "{:?}", home.calls());
    }
}

#[test]
fn a_missing_program_leaves_an_ordinary_silent_shell() {
    for shell in shells() {
        let home = Home::new(shell);
        std::fs::remove_file(home.space.root().join("bin").join("tenawa")).unwrap();
        let seen = home.interactive(&[SAY_STILL_HERE], &[]);
        assert_eq!(seen.code, 0, "{}: {}", shell.name(), seen.drawn);
        assert!(seen.screen.contains(STILL_HERE), "{}: {}", shell.name(), seen.drawn);
        assert!(!seen.drawn.contains("tenawa"), "no complaint about the missing program: {}", seen.drawn);

        // The same for a line that names a path where nothing is.
        home.write_line("/nowhere/at all/tenawa");
        let seen = home.interactive(&[SAY_STILL_HERE], &[]);
        assert_eq!(seen.code, 0, "{}: {}", shell.name(), seen.drawn);
        assert!(seen.screen.contains(STILL_HERE), "{}: {}", shell.name(), seen.drawn);
        assert!(!seen.drawn.contains("nowhere"), "{}", seen.drawn);
    }
}

#[test]
fn reading_the_startup_file_again_does_not_try_again() {
    for shell in shells() {
        let home = Home::new(shell);
        home.answer("", 0);
        let file = home.startup_file().display().to_string();
        let again = format!("source '{file}'; source '{file}'; {SAY_STILL_HERE}");
        let seen = home.interactive(&[&again], &[]);
        assert!(seen.screen.contains(STILL_HERE), "{}: {}", shell.name(), seen.drawn);
        assert_eq!(home.calls().len(), 1, "one try per shell: {:?}", home.calls());
        // A shell started from that shell is a new shell and tries for itself.
        let nested = format!("{} -i", shell.name());
        let seen = home.interactive(&[&nested, SAY_STILL_HERE, "exit"], &[]);
        assert!(seen.screen.contains(STILL_HERE), "{}: {}", shell.name(), seen.drawn);
        assert_eq!(home.calls().len(), 3, "{:?}", home.calls());
    }
}

#[test]
fn a_login_shell_says_so() {
    for shell in shells() {
        let home = Home::new(shell);
        home.answer("", 0);
        // A login shell may rebuild `PATH` from the system's files before it
        // reads the line, so the line names the program by its full path.
        home.write_line(&home.space.root().join("bin").join("tenawa").display().to_string());
        let seen = home.window(&["-l", "-i"], &[], &[SAY_STILL_HERE]);
        assert!(seen.screen.contains(STILL_HERE), "{}: {}", shell.name(), seen.drawn);
        let seen = home.interactive(&[SAY_STILL_HERE], &[]);
        assert!(seen.screen.contains(STILL_HERE), "{}: {}", shell.name(), seen.drawn);
        assert_eq!(
            home.calls(),
            [
                format!("capture run --shell {} --login", shell.name()),
                format!("capture run --shell {}", shell.name())
            ]
        );
    }
}

#[test]
fn a_program_path_with_spaces_and_quotes_is_called_as_one_word() {
    for shell in shells() {
        let home = Home::new(shell);
        std::fs::remove_file(home.space.root().join("bin").join("tenawa")).unwrap();
        let odd = home.space.root().join("an odd folder").join("it's here").join("tenawa");
        home.install_stand_in(&odd);
        home.write_line(&odd.display().to_string());
        home.answer("9\n", 0);
        let seen = home.interactive(&[SAY_STILL_HERE], &[]);
        assert_eq!(seen.code, 9, "{}: {}", shell.name(), seen.drawn);
        assert_eq!(home.calls(), [format!("capture run --shell {}", shell.name())]);
    }
}

#[test]
fn the_line_survives_strict_shell_options() {
    for shell in shells() {
        if shell == Shell::Fish {
            continue; // fish has no such options
        }
        let home = Home::new(shell);
        let line = capture_line(shell, "tenawa").unwrap();
        // Unset variables are errors, and a failing command ends the shell.
        home.write_startup_file(&format!("set -u\nset -e\n{line}\nset +e\n{}\n", prompt_line(shell)));
        home.answer("", 1);
        let seen = home.interactive(&[SAY_STILL_HERE], &[]);
        assert_eq!(seen.code, 0, "{}: {}", shell.name(), seen.drawn);
        assert!(seen.screen.contains(STILL_HERE), "{}: {}", shell.name(), seen.drawn);
        assert_eq!(home.calls().len(), 1);
    }
}
