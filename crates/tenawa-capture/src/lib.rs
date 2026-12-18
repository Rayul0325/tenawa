//! tenawa capture: turns an ordinary terminal window into an engine session.
//!
//! With capture switched on, one line in the shell's start-up file (zsh,
//! bash, fish) makes every new interactive terminal window an engine session
//! and attaches the window to it. The screen flows both ways unchanged; the
//! session inherits the window's folder, environment and size; when the
//! shell inside ends, the window ends with the same exit code; when the
//! window goes away the session ends at once, unless it was marked "keep".
//!
//! **Capture never breaks the shell.** If the engine is not running, if the
//! tenawa service is not running (its inside channel takes no connection),
//! if capture is switched off, if anything at all goes wrong, the ordinary
//! shell opens, at the latest when the time limit from the settings is
//! reached (one second unless changed). Capture never starts an engine.
//!
//! # The pieces
//!
//! - The line: [`capture_line`] gives the text for a shell, with a marker
//!   ([`line_marker`]) by which [`has_capture_line`], [`with_capture_line`]
//!   and [`without_capture_line`] find, write and remove it (and their
//!   `_bytes` forms, for a start-up file that is not UTF-8). These are pure
//!   functions: nothing here touches a start-up file.
//! - The command: [`run_command`] is `tenawa capture run`. The entry point
//!   reads its own process once ([`ProcessFacts`], [`controlling_terminal`]),
//!   calls it, prints [`Outcome::stdout`] and leaves. [`capture`] is the same
//!   thing with every input explicit (an engine, a plan, a window).
//! - The relay: [`attach_window`] attaches a window to any session until the
//!   session ends, this side detaches or the window goes away. It is what
//!   `tenawa attach <id>` and `tenawa run <command>` use as well.
//! - The holder: the process that keeps a window attached writes itself into
//!   the session's `tenawa.holder` label ([`Holder`]). When it is killed
//!   before it can end the session, the service finds the session with the
//!   pure decision [`sessions_without_holder`].
//!
//! # The contract between the line and the command
//!
//! The line runs `<program> capture run --shell <zsh|bash|fish> [--login]`
//! ([`RUN_COMMAND`], [`parse_run_args`]) inside a command substitution and
//! looks only at what the command prints on its standard output
//! ([`Outcome::stdout`]):
//!
//! - a decimal number (0-255) and nothing else: the window was captured and
//!   its session has ended; the shell leaves with that exit code;
//! - anything else (nothing, a crash, a missing program): the window is not
//!   captured, or no longer is; the shell goes on starting as if the line
//!   were not there.
//!
//! The command talks to the window through the controlling terminal, never
//! through its standard input or output. Its exit status is not looked at.
//! The line does not run the command at all in a shell that is not
//! interactive, that already lives inside an engine session
//! ([`ENGINE_SESSION_VAR`]), that already tried once, or that cannot find
//! the program.
//!
//! # What a captured session inherits
//!
//! The window's folder, its size and its whole environment, except the
//! terminal identity (`TERM`, `COLORTERM`, `TERM_PROGRAM`,
//! `TERM_PROGRAM_VERSION`): the program inside talks to the engine's
//! terminal, which has an identity of its own. The shell inside is the same
//! shell as the window's, a login shell when that one was.
//!
//! # Limits
//!
//! - Only terminals opened after capture was switched on are captured;
//!   switching it off applies to windows opened afterwards (a window that is
//!   captured stays so until it is closed).
//! - A program an application starts directly, without a shell, is not
//!   captured: start such programs with `tenawa run`.
//! - A window is captured when its shell starts, or not at all: a shell that
//!   opened as an ordinary one (the engine was down) stays ordinary.
//! - Variables the engine itself was started with and the window lacks are
//!   still set inside the session (the engine adds the window's variables on
//!   top of its own).

mod capture;
mod holder;
mod line;
mod relay;
mod window;

pub use capture::{
    CapturePlan, Failure, Outcome, ProcessFacts, Skip, capture, run_command, should_capture,
    window_environment,
};
pub use holder::{
    Holder, KEPT_VALUE, captured_labels, is_captured, is_kept, records_without_holder,
    sessions_without_holder,
};
pub use line::{
    ArgsError, ENGINE_SESSION_VAR, RUN_COMMAND, RunArgs, Shell, capture_line, has_capture_line,
    has_capture_line_bytes, is_capture_line, is_capture_line_bytes, line_marker, parse_run_args,
    with_capture_line, with_capture_line_bytes, without_capture_line, without_capture_line_bytes,
};
pub use relay::{RelayEnd, RelayError, RelayOptions, attach_window, exit_code_for, relay};
pub use window::{Window, WindowNote, WindowNotifier, controlling_terminal};
