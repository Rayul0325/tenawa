//! The one line in a shell's start-up file, and the contract between that
//! line and `tenawa capture run`.
//!
//! Everything here is text in, text out: nothing reads or writes a file.
//!
//! # The contract
//!
//! The line runs `<program> capture run --shell <zsh|bash|fish> [--login]`
//! inside a command substitution and looks **only at what the command
//! prints on its standard output**:
//!
//! - a decimal number (0-255) and nothing else: the window was captured and
//!   its session has ended; the shell leaves with that exit code, so the
//!   window ends like the inner shell did (zsh and bash by `exit`; fish by
//!   handing its place over to a program that leaves with the code, because
//!   `exit` inside fish's start-up file ends only the reading of that file);
//! - anything else (nothing at all, a crash, a missing program): the window
//!   was not captured, or no longer is; the shell simply goes on starting,
//!   as if the line were not there.
//!
//! The command talks to the window through the controlling terminal, never
//! through its standard input or output, so the substitution does not get in
//! its way. Its exit status is not looked at (and cannot end a shell that
//! was told to stop at the first failing command).
//!
//! The line does not run the command at all when the shell is not
//! interactive, when the shell was started with a command string
//! (`zsh -i -c '<command>'`: the command must run, in this shell), when
//! zsh was started to run a script file (`zsh -i <file>`: the script must
//! run, in this shell), when the shell's standard input is not a terminal
//! (its commands come from a pipe or a file), when the shell already lives
//! inside an engine session
//! (`HC_TERMINAL_ID` is set), when this shell already tried once (so
//! reading the start-up file again does nothing), or when the program
//! cannot be found.
//!
//! A shell that was captured never comes back to its own command string,
//! script file or standard input: the line ends it with the inner shell's
//! exit code. So a window is captured only when nothing but a person at the
//! terminal is waiting for this shell. zsh and bash say whether they were
//! given a command string (`ZSH_EXECUTION_STRING`, `BASH_EXECUTION_STRING`),
//! and zsh says whether it was given a script file (`ZSH_SCRIPT`; the
//! option `shinstdin` would say the same, but zsh clears it for as long as
//! it reads a start-up file, so the line cannot ask it). bash gives its
//! start-up file no such word, so `bash -i <file>` with a terminal on its
//! standard input is still captured; fish gives its start-up file nothing
//! of either kind, so `fish -i -c '<command>'` there is still captured too
//! (a shell started without `-i` for a command or a script is not
//! interactive and never was).

use tenawa_core::names::PROGRAM;

/// The words after the program name that reach the capture entry:
/// `tenawa capture run`.
pub const RUN_COMMAND: [&str; 2] = ["capture", "run"];

/// The variable the engine sets inside every one of its terminals. A shell
/// that has it is already inside an engine session.
pub const ENGINE_SESSION_VAR: &str = "HC_TERMINAL_ID";

/// The program the fish line puts in fish's place to leave with an exit
/// code (`exec <this> -c "exit <code>"`): the system's shell, which every
/// computer tenawa runs on has at this path.
const LEAVER: &str = "/bin/sh";

/// The shells capture knows a line for.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Shell {
    Zsh,
    Bash,
    Fish,
}

impl Shell {
    /// Every supported shell.
    pub const ALL: [Shell; 3] = [Shell::Zsh, Shell::Bash, Shell::Fish];

    /// The shell's program name (`zsh`), also the word after `--shell`.
    pub fn name(self) -> &'static str {
        match self {
            Shell::Zsh => "zsh",
            Shell::Bash => "bash",
            Shell::Fish => "fish",
        }
    }

    /// The shell for a `--shell` word.
    pub fn parse(word: &str) -> Option<Shell> {
        Shell::ALL.into_iter().find(|shell| shell.name() == word)
    }

    /// The program and arguments of the shell that runs inside a captured
    /// session: the same shell, a login shell when the window's shell was one.
    pub fn argv(self, login: bool) -> Vec<String> {
        let mut argv = vec![self.name().to_string()];
        if login {
            argv.push("-l".to_string());
        }
        argv
    }
}

/// What ends the line: a comment that says whose line it is. A line is the
/// capture line exactly when it holds this, wherever in the line (a note a
/// person added after it does not make it someone else's line).
pub fn line_marker() -> String {
    format!("# {PROGRAM} capture (managed line: `{PROGRAM} capture off` removes it)")
}

/// The line for `shell`'s start-up file. `program` is how the line calls
/// tenawa: the bare name ([`tenawa_core::names::PROGRAM`], found through
/// `PATH`) or an absolute path (needed when `PATH` is only completed later
/// in the same start-up file). One line, no line break, ending with
/// [`line_marker`]. `None` when `program` is empty or holds a control
/// character (a line break in it would split the line).
pub fn capture_line(shell: Shell, program: &str) -> Option<String> {
    if program.is_empty() || program.chars().any(char::is_control) {
        return None;
    }
    let name = shell.name();
    let marker = line_marker();
    let [capture, run] = RUN_COMMAND;
    let inside = ENGINE_SESSION_VAR;
    // Holds the command's answer; afterwards the word `tried`, so that
    // reading the start-up file again in the same shell does nothing.
    let var = format!("__{PROGRAM}_capture");
    // Each line asks, before it calls the program: an interactive shell,
    // started without a command string (zsh and bash; fish cannot tell) and
    // without a script file (zsh; bash and fish cannot tell), whose standard
    // input is a terminal, outside any engine session, that has not tried
    // yet. A captured shell never runs its own command string or script and
    // never reads its own standard input: it leaves with the inner shell's
    // exit code.
    let line = match shell {
        Shell::Zsh => {
            let program = quote_sh(program);
            format!(
                "if [[ -o interactive && -z ${{ZSH_EXECUTION_STRING+x}} && -z ${{ZSH_SCRIPT+x}} && -t 0 && -z ${{{inside}-}}${{{var}-}} ]] \
                 && command -v {program} >/dev/null 2>&1; then \
                 {var}=$({program} {capture} {run} --shell {name} $([[ -o login ]] && echo --login)) || :; \
                 [[ ${var} == <-> ]] && exit ${var}; {var}=tried; fi {marker}"
            )
        }
        Shell::Bash => {
            let program = quote_sh(program);
            format!(
                "if [[ $- == *i* && -z ${{BASH_EXECUTION_STRING+x}} && -t 0 && -z ${{{inside}-}}${{{var}-}} ]] \
                 && command -v {program} >/dev/null 2>&1; then \
                 {var}=$({program} {capture} {run} --shell {name} $(shopt -q login_shell && echo --login)) || :; \
                 [[ ${var} =~ ^[0-9]+$ ]] && exit \"${var}\"; {var}=tried; fi {marker}"
            )
        }
        Shell::Fish => {
            // fish reads its start-up file with `source`, and `exit` inside
            // a sourced file only skips the rest of it: fish would go on to
            // its own prompt, in the window whose session has just ended. So
            // the line does not `exit`: it puts a program in fish's place
            // that leaves with the code. Should that program not be there,
            // fish says so and goes on with the line and the rest of the
            // file, as an ordinary shell.
            let program = quote_fish(program);
            format!(
                "if status is-interactive; and test -t 0; and test -z \"${inside}${var}\"; and command -sq {program}; \
                 set -g {var} ({program} {capture} {run} --shell {name} (status is-login; and echo --login)); \
                 string match -qr '^[0-9]+$' -- \"${var}\"; and exec {LEAVER} -c \"exit ${var}\"; \
                 set -g {var} tried; end {marker}"
            )
        }
    };
    Some(line)
}

/// Characters that mean nothing special to any of the three shells.
fn is_plain(program: &str) -> bool {
    program.chars().all(|c| c.is_ascii_alphanumeric() || "_@%+=:,./-".contains(c))
}

/// `program` as one word for zsh and bash.
fn quote_sh(program: &str) -> String {
    if is_plain(program) { program.to_string() } else { format!("'{}'", program.replace('\'', "'\\''")) }
}

/// `program` as one word for fish.
fn quote_fish(program: &str) -> String {
    if is_plain(program) {
        program.to_string()
    } else {
        format!("'{}'", program.replace('\\', "\\\\").replace('\'', "\\'"))
    }
}

/// Whether this one line of a start-up file is the capture line: it holds
/// [`line_marker`].
pub fn is_capture_line(line: &str) -> bool {
    is_capture_line_bytes(line.as_bytes())
}

/// [`is_capture_line`] for a line that need not be text (a start-up file
/// that is not UTF-8): the marker is plain ASCII.
pub fn is_capture_line_bytes(line: &[u8]) -> bool {
    let marker = line_marker();
    line.windows(marker.len()).any(|window| window == marker.as_bytes())
}

/// Whether a start-up file's text holds the capture line.
pub fn has_capture_line(text: &str) -> bool {
    has_capture_line_bytes(text.as_bytes())
}

/// [`has_capture_line`] for a file that need not be text.
pub fn has_capture_line_bytes(bytes: &[u8]) -> bool {
    bytes.split(|byte| *byte == b'\n').any(is_capture_line_bytes)
}

/// A start-up file's text with the capture line in it exactly once.
///
/// A capture line already there is replaced where it stands (so a changed
/// program path is updated, a note added after it is dropped, and writing
/// twice changes nothing); further copies are dropped. Otherwise the line
/// becomes the first line: the rest of the file then runs once, inside the
/// captured session, instead of twice. Every other line is kept byte for
/// byte.
pub fn with_capture_line(text: &str, line: &str) -> String {
    String::from_utf8_lossy(&with_capture_line_bytes(text.as_bytes(), line)).into_owned()
}

/// [`with_capture_line`] for a file that need not be text: every byte that
/// is not part of a capture line stays as it is.
pub fn with_capture_line_bytes(bytes: &[u8], line: &str) -> Vec<u8> {
    if !has_capture_line_bytes(bytes) {
        return [line.as_bytes(), b"\n", bytes].concat();
    }
    let mut written = false;
    let mut out = Vec::with_capacity(bytes.len() + line.len());
    for piece in bytes.split_inclusive(|byte| *byte == b'\n') {
        let (content, ending) = split_ending(piece);
        if !is_capture_line_bytes(content) {
            out.extend_from_slice(piece);
        } else if !written {
            written = true;
            out.extend_from_slice(line.as_bytes());
            out.extend_from_slice(ending);
        }
    }
    out
}

/// One line of a file as (its bytes, its line break: `\r\n`, `\n` or none).
fn split_ending(piece: &[u8]) -> (&[u8], &[u8]) {
    let content = piece.strip_suffix(b"\n").unwrap_or(piece);
    let content = content.strip_suffix(b"\r").unwrap_or(content);
    piece.split_at(content.len())
}

/// A start-up file's text without any capture line. Every other line is kept
/// byte for byte.
pub fn without_capture_line(text: &str) -> String {
    String::from_utf8_lossy(&without_capture_line_bytes(text.as_bytes())).into_owned()
}

/// [`without_capture_line`] for a file that need not be text.
pub fn without_capture_line_bytes(bytes: &[u8]) -> Vec<u8> {
    bytes
        .split_inclusive(|byte| *byte == b'\n')
        .filter(|piece| !is_capture_line_bytes(split_ending(piece).0))
        .flatten()
        .copied()
        .collect()
}

/// What follows `capture run` on the command line.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RunArgs {
    /// The shell whose start-up file called.
    pub shell: Shell,
    /// That shell is a login shell.
    pub login: bool,
}

/// Why the arguments of `capture run` could not be read.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ArgsError {
    #[error("`--shell <zsh|bash|fish>` is missing")]
    NoShell,
    #[error("`{0}` is not a shell capture knows")]
    UnknownShell(String),
    #[error("unknown argument `{0}`")]
    Unknown(String),
}

/// Read the arguments after `capture run`: `--shell <name>` (or
/// `--shell=<name>`) and an optional `--login`.
pub fn parse_run_args<S: AsRef<str>>(args: &[S]) -> Result<RunArgs, ArgsError> {
    let shell_named =
        |word: &str| Shell::parse(word).ok_or_else(|| ArgsError::UnknownShell(word.to_string()));
    let (mut shell, mut login) = (None, false);
    let mut words = args.iter().map(AsRef::as_ref);
    while let Some(word) = words.next() {
        match word {
            "--login" => login = true,
            "--shell" => shell = Some(shell_named(words.next().ok_or(ArgsError::NoShell)?)?),
            other => match other.strip_prefix("--shell=") {
                Some(name) => shell = Some(shell_named(name)?),
                None => return Err(ArgsError::Unknown(other.to_string())),
            },
        }
    }
    Ok(RunArgs { shell: shell.ok_or(ArgsError::NoShell)?, login })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shell_words_and_inner_programs() {
        for shell in Shell::ALL {
            assert_eq!(Shell::parse(shell.name()), Some(shell));
            assert_eq!(shell.argv(false), [shell.name()]);
            assert_eq!(shell.argv(true), [shell.name(), "-l"]);
        }
        assert_eq!(Shell::parse("sh"), None);
        assert_eq!(Shell::parse("ZSH"), None);
    }

    #[test]
    fn every_line_is_one_marked_line_that_calls_capture_run() {
        assert_eq!(line_marker(), "# tenawa capture (managed line: `tenawa capture off` removes it)");
        for shell in Shell::ALL {
            let line = capture_line(shell, PROGRAM).unwrap();
            assert!(!line.contains('\n') && !line.contains('\r'), "{line}");
            assert!(line.ends_with(&line_marker()), "{line}");
            assert!(is_capture_line(&line));
            let call = format!("tenawa capture run --shell {} ", shell.name());
            assert_eq!(line.matches(&call).count(), 1, "{line}");
            assert!(line.contains("--login"), "{line}");
            assert!(line.contains("HC_TERMINAL_ID"), "{line}");
            assert!(line.contains("__tenawa_capture"), "{line}");
        }
    }

    #[test]
    fn the_line_text_for_each_shell() {
        assert_eq!(
            capture_line(Shell::Zsh, "tenawa").unwrap(),
            "if [[ -o interactive && -z ${ZSH_EXECUTION_STRING+x} && -z ${ZSH_SCRIPT+x} && -t 0 && -z ${HC_TERMINAL_ID-}${__tenawa_capture-} ]] \
             && command -v tenawa >/dev/null 2>&1; then \
             __tenawa_capture=$(tenawa capture run --shell zsh $([[ -o login ]] && echo --login)) || :; \
             [[ $__tenawa_capture == <-> ]] && exit $__tenawa_capture; __tenawa_capture=tried; fi \
             # tenawa capture (managed line: `tenawa capture off` removes it)"
        );
        assert_eq!(
            capture_line(Shell::Bash, "tenawa").unwrap(),
            "if [[ $- == *i* && -z ${BASH_EXECUTION_STRING+x} && -t 0 && -z ${HC_TERMINAL_ID-}${__tenawa_capture-} ]] \
             && command -v tenawa >/dev/null 2>&1; then \
             __tenawa_capture=$(tenawa capture run --shell bash $(shopt -q login_shell && echo --login)) || :; \
             [[ $__tenawa_capture =~ ^[0-9]+$ ]] && exit \"$__tenawa_capture\"; __tenawa_capture=tried; fi \
             # tenawa capture (managed line: `tenawa capture off` removes it)"
        );
        assert_eq!(
            capture_line(Shell::Fish, "tenawa").unwrap(),
            "if status is-interactive; and test -t 0; and test -z \"$HC_TERMINAL_ID$__tenawa_capture\"; and command -sq tenawa; \
             set -g __tenawa_capture (tenawa capture run --shell fish (status is-login; and echo --login)); \
             string match -qr '^[0-9]+$' -- \"$__tenawa_capture\"; and exec /bin/sh -c \"exit $__tenawa_capture\"; \
             set -g __tenawa_capture tried; end \
             # tenawa capture (managed line: `tenawa capture off` removes it)"
        );
    }

    #[test]
    fn a_program_path_is_quoted_for_its_shell() {
        // Plain names and paths are written as they are.
        let line = capture_line(Shell::Zsh, "/opt/tenawa/bin/tenawa").unwrap();
        assert!(line.contains("$(/opt/tenawa/bin/tenawa capture run"), "{line}");
        // Anything else is one quoted word, in both places it appears.
        let path = "/Users/a b/it's/tenawa";
        let line = capture_line(Shell::Bash, path).unwrap();
        assert_eq!(line.matches(r"'/Users/a b/it'\''s/tenawa'").count(), 2, "{line}");
        let line = capture_line(Shell::Zsh, path).unwrap();
        assert_eq!(line.matches(r"'/Users/a b/it'\''s/tenawa'").count(), 2, "{line}");
        let line = capture_line(Shell::Fish, r"/Users/a b/it's\x/tenawa").unwrap();
        assert_eq!(line.matches(r"'/Users/a b/it\'s\\x/tenawa'").count(), 2, "{line}");
        // A line break can never get into the line, and there is no line without a program.
        for shell in Shell::ALL {
            assert_eq!(capture_line(shell, "/a\nb/tenawa"), None);
            assert_eq!(capture_line(shell, "/a\tb/tenawa"), None);
            assert_eq!(capture_line(shell, ""), None);
        }
    }

    #[test]
    fn a_line_that_holds_the_marker_is_the_capture_line() {
        let line = capture_line(Shell::Zsh, "tenawa").unwrap();
        assert!(is_capture_line(&line));
        assert!(is_capture_line(&format!("  {line}  \r")));
        // A note somebody added after the marker does not make it another line.
        assert!(is_capture_line(&format!("{line} && echo more")));
        assert!(is_capture_line(&format!("{line}  # mine")));
        assert!(!is_capture_line("export PATH=$HOME/bin:$PATH"));
        assert!(!is_capture_line("# tenawa capture"));
        assert!(!is_capture_line(""));

        // Such a line is replaced (switching on again leaves one line, the current
        // one, where it stood) and removed like the line itself.
        let line = capture_line(Shell::Bash, "tenawa").unwrap();
        let noted = format!("{line} # my note");
        let file = format!("export A=1\n{noted}\nexport B=2\n");
        assert_eq!(with_capture_line(&file, &line), format!("export A=1\n{line}\nexport B=2\n"));
        assert_eq!(without_capture_line(&format!("{file}{noted}\n")), "export A=1\nexport B=2\n");
    }

    #[test]
    fn a_file_that_is_not_text_keeps_every_byte_but_the_line() {
        let line = capture_line(Shell::Zsh, "tenawa").unwrap();
        let latin1: &[u8] = b"# caf\xe9 prompt\r\nexport A=1\n";
        assert!(!has_capture_line_bytes(latin1));
        let with = with_capture_line_bytes(latin1, &line);
        assert_eq!(with, [line.as_bytes(), b"\n", latin1].concat());
        assert!(has_capture_line_bytes(&with));
        assert_eq!(with_capture_line_bytes(&with, &line), with, "writing twice changes nothing");
        assert_eq!(without_capture_line_bytes(&with), latin1);
        let middle = [b"a\xff\n".as_slice(), line.as_bytes(), b"\r\nb\xfe"].concat();
        assert_eq!(without_capture_line_bytes(&middle), b"a\xff\nb\xfe");
    }

    #[test]
    fn writing_the_line_puts_it_first_once() {
        let line = capture_line(Shell::Zsh, "tenawa").unwrap();
        assert_eq!(with_capture_line("", &line), format!("{line}\n"));
        let file = "export A=1\n\nalias l='ls -la'   \n";
        let written = with_capture_line(file, &line);
        assert_eq!(written, format!("{line}\n{file}"));
        assert!(has_capture_line(&written) && !has_capture_line(file));
        // Writing it again changes nothing.
        assert_eq!(with_capture_line(&written, &line), written);
        // A file whose last line has no line break keeps it that way.
        assert_eq!(with_capture_line("export A=1", &line), format!("{line}\nexport A=1"));
    }

    #[test]
    fn an_existing_line_is_replaced_where_it_stands() {
        let old = capture_line(Shell::Zsh, "/old/place/tenawa").unwrap();
        let new = capture_line(Shell::Zsh, "tenawa").unwrap();
        let file = format!("export A=1\r\n{old}\r\nexport B=2\n{old}\nlast");
        assert_eq!(with_capture_line(&file, &new), format!("export A=1\r\n{new}\r\nexport B=2\nlast"));
    }

    #[test]
    fn removing_takes_exactly_the_capture_lines() {
        let line = capture_line(Shell::Bash, "tenawa").unwrap();
        let file = "export A=1\n\n# tenawa capture\nalias l='ls -la'   \n";
        assert_eq!(without_capture_line(&with_capture_line(file, &line)), file);
        assert_eq!(without_capture_line(file), file);
        assert_eq!(without_capture_line(&format!("a\r\n{line}\r\nb")), "a\r\nb");
        assert_eq!(without_capture_line(&format!("a\n{line}")), "a\n");
        assert_eq!(without_capture_line(&format!("{line}\n{line}\n")), "");
        assert_eq!(without_capture_line(""), "");
    }

    #[test]
    fn run_arguments() {
        let parse = |args: &[&str]| parse_run_args(args);
        assert_eq!(parse(&["--shell", "zsh"]), Ok(RunArgs { shell: Shell::Zsh, login: false }));
        assert_eq!(parse(&["--shell", "bash", "--login"]), Ok(RunArgs { shell: Shell::Bash, login: true }));
        assert_eq!(parse(&["--login", "--shell=fish"]), Ok(RunArgs { shell: Shell::Fish, login: true }));
        assert_eq!(parse(&[]), Err(ArgsError::NoShell));
        assert_eq!(parse(&["--login"]), Err(ArgsError::NoShell));
        assert_eq!(parse(&["--shell"]), Err(ArgsError::NoShell));
        assert_eq!(parse(&["--shell", "tcsh"]), Err(ArgsError::UnknownShell("tcsh".to_string())));
        assert_eq!(parse(&["--shell", "zsh", "--fast"]), Err(ArgsError::Unknown("--fast".to_string())));
        assert_eq!(parse(&["zsh"]), Err(ArgsError::Unknown("zsh".to_string())));
    }
}
