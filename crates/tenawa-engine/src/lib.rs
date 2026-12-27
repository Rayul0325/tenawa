//! tenawa engine connection: talks to herdr-core over its public socket API.
//!
//! The engine (`hc`) owns the terminals; tenawa only talks to it, through the
//! engine's public protocol: JSON-RPC 2.0, one message per line on a Unix
//! socket, or framed after `hello`. No engine code lives here.
//!
//! - [`Engine`] is the engine as the rest of tenawa sees it: a raw
//!   [`Engine::call`], the change subscription and the attach stream.
//!   [`EngineExt`] adds the typed calls (list, get, read, send, ...).
//! - [`SocketEngine`] is the real client. It never starts, stops or restarts
//!   an engine: not being able to connect is `engine_down`, and the functions
//!   in [`NEVER_CALLED`] are refused.
//! - [`ensure_running`] is the one place that may start a stopped engine, and
//!   only when the setting `engine_start` is `self`. On Unix through the login shell; on Windows
//!   by running `herdr-core.exe`, found on `PATH` or in the folder of the engine's own installer, without a
//!   window.
//! - [`fake::FakeEngine`] is a scriptable in-memory engine for the unit tests
//!   of other crates.
//!
//! What the engine says is passed up unchanged: its words are never
//! translated, and its raw JSON stays reachable next to every typed view.
//! Only this computer's terminals appear in lists and change streams;
//! terminals of other computers the engine knows (`machine/t7`) are reachable
//! through the raw call alone.

mod attach;
mod changes;
mod config;
mod engine;
mod error;
pub mod fake;
mod fence;
#[cfg(windows)]
pub mod pipe;
pub mod pipe_trust;
mod socket;
mod start;
mod types;
mod wire;

pub use attach::{
    AttachBackend, AttachCommand, AttachEnd, AttachEvent, AttachInput, AttachRequest, Attachment,
};
pub use changes::{Change, ChangeStream, EngineEvent, SnapshotCause, SubscribeOptions};
pub use config::{
    EngineConfig, EngineStart, NoProgram, ProgramFile, START_ENV_KEYS, WINDOWS_PROGRAM, assumed_runtime_dir,
    environment_for_the_engine, find_on_path, find_on_path_by, find_program, find_windows_engine,
    is_windows_absolute, official_windows_engine, socket_path_from, windows_socket_path_from,
    with_runtime_dir,
};
pub use engine::{
    BoxFuture, Engine, EngineExt, EngineFunction, FunctionArg, LAUNCHER, ListQuery, NEVER_CALLED,
    ProgramKind, RunRequest, SendOptions, WaitOptions, functions_from, program_kind, program_kind_by,
};
pub use error::{EngineError, KIND_FINISHED, KIND_NOT_FOUND, Refusal};
pub use fence::{LOCAL_METHODS, LocalEngine};
pub use socket::{DEFAULT_CALL_TIMEOUT, DEFAULT_CONNECT_TIMEOUT, SocketEngine};
pub use start::{StartOutcome, ensure_running};
pub use types::{
    Foreground, Hello, HelloFacts, Interrupted, InterruptedFacts, Pressed, PressedFacts, Removed,
    RemovedFacts, Screen, ScreenFacts, Sent, SentFacts, Status, Terminal, TerminalFacts, Typed, Waited,
    WaitedFacts, is_local_address,
};
