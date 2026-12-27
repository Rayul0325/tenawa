//! tenawa setup: preparation, outside address, auto-start and removal
//!
//! The rules and the file and program work behind `tenawa setup`,
//! `tenawa capture on|off`, `tenawa address set` and `tenawa uninstall`.
//! The commands themselves (their options, their questions, their wording)
//! are in the `tenawa` crate; this crate is what they call.
//!
//! # Every input is explicit
//!
//! Everything here works on a [`Place`]: the home folder, an environment
//! lookup, tenawa's folders, the full path of the `tenawa` program, the
//! kind of computer, and a [`Boundary`] for running other programs and
//! fetching addresses. Nothing reads the process environment or the real
//! home by itself, and **a program is only ever found through the `PATH`
//! of the place** ([`find_program`]), never through a path written into
//! the code. A test passes a scratch home and a `PATH` that holds only
//! stand-ins, and so cannot reach the real `launchctl`, `systemctl`,
//! `tailscale`, `cloudflared` or engine.
//!
//! # The pieces
//!
//! | Module | Does |
//! |---|---|
//! | [`engine`] | finds the engine, refuses one that is too old, installs the tested version after checking what was downloaded (its SHA-256, and on macOS the signature of its app bundle); picks `engine_start` from whether the Herdr app is there |
//! | [`autostart`] | the launchd user agent (macOS) or systemd user unit (Linux) that runs `tenawa serve` |
//! | [`run_value`] | Windows: the account's `Run` value that starts `tenawa serve --detach` at sign-in, written through `reg.exe` |
//! | [`shellfile`] | the one capture line in the shell's start-up files |
//! | [`address`] | the outside address: the `https://` rule, Tailscale Funnel, Cloudflare Tunnel, and turning off only what was turned on |
//! | [`remove`] | deleting tenawa's own folders, never the engine |
//! | [`made`] | remembers which start-up files and folders setup created, so that only those are deleted again |
//!
//! Each piece can be run twice with the same result, and each has its
//! exact opposite: [`shellfile::capture_off`], [`autostart::unregister`],
//! [`address::turn_off`].

pub mod address;
pub mod autostart;
pub mod boundary;
pub mod engine;
mod files;
pub mod made;
pub mod npm_path;
pub mod place;
pub mod remove;
pub mod run_value;
pub mod shellfile;

pub use address::{
    AddressError, Forwards, LeftOn, Made, NoAddress, OffAgain, OffFailure, Shared443, TurnedOff, Withheld,
    ended, outside_address,
};
pub use autostart::{
    AutoStartError, Entry, EntryKind, Linger, Load, LoaderProblem, Registered, Unregistered,
};
pub use boundary::{Boundary, Call, FetchError, Ran, RunError, System, find_program};
pub use engine::{
    EngineError, EngineThere, HerdrApp, NotPlaced, Signature, drop_stale_placed, engine_cannot_be_placed,
    engine_there, ensure_engine, look_for_herdr_app, pick_engine_start, still_placed,
};
pub use made::{Unreadable, UnreadableWhy};
pub use npm_path::{CommandFolder, command_folder, npm_folder_off_path};
pub use place::{Arch, Os, Place, Platform};
pub use remove::{PurgeError, purge};
pub use shellfile::{
    CaptureOff, CaptureOn, Change, FileChange, Harm, ShellFileError, capture_off, capture_on, default_shell,
    line_for,
};
