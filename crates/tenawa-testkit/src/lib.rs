//! Isolated engine space for tests.
//!
//! Every test that needs a real engine or a real terminal uses [`EngineSpace`]
//! and nothing else. A space is one scratch folder holding:
//!
//! - its own engine session (own socket, state and config), started and
//!   stopped by the space;
//! - a scratch home folder for tenawa processes and for programs inside test
//!   terminals;
//! - scratch tenawa config and data folders;
//! - an `hc` shim, first on the test `PATH`, that forces every engine command
//!   into this space and refuses any other session.
//!
//! Dropping the space stops its engine and deletes the folder. Nothing in a
//! test may reach the engine session a person is really using.
//!
//! [`tls::TlsFront`] is a test-only encrypted front for a service that
//! listens on loopback (what a tunnel is in real use), with a certificate
//! authority made for the test.
//!
//! Environment a developer machine may set (never required):
//! - `TENAWA_TEST_HC`: the engine program to use (default: `hc` on `PATH`).
//! - `TENAWA_TEST_ENGINE_ENV`: extra `KEY=VALUE` pairs, comma separated,
//!   exported only for engine commands of the isolated space.
//! - `TENAWA_TEST_TMP`: where scratch folders go (default `/tmp`).
//!
//! Two spaces, one name ([`EngineSpace`]):
//!
//! - Unix: a Unix socket, a shell shim `hc` (first on the test `PATH`) and a
//!   process group, in `/tmp`.
//! - Windows (decision 0100): a folder under `%TEMP%`, the engine's named pipe,
//!   and a compiled stand-in `tnw-engine-guard` (a program of this crate) that
//!   every engine command goes through. It refuses another session or pipe with
//!   exit code 97 and runs the real `herdr-core.exe` only with every folder the
//!   engine writes in (XDG folders, `APPDATA`, `LOCALAPPDATA`) inside the space
//!   (`USERPROFILE` is not moved: the shape the probe proved). The space finds the guard next to the test programs
//!   (`target/<profile>/`); when it is not there it fails at once and says which
//!   command builds it, and it never calls the engine without it. The guard's
//!   decision is [`guard::decide`], a pure function that is tested everywhere.
//!   tenawa's own connections to the engine's pipe in a test are kept off the
//!   default pipe by the environment the space gives (`HC_SESSION`, which names
//!   the pipe to look for), not by the guard.
//!
//! The agent stand-in, the encrypted front and the window helper are Unix only.

pub mod guard;
pub mod refuse;
pub mod rig;
pub mod scrub;
pub mod serve_judge;

#[cfg(windows)]
pub mod system_facts;

#[cfg(unix)]
pub mod agent;
#[cfg(unix)]
pub mod tls;
#[cfg(unix)]
pub mod window;

#[cfg(unix)]
mod unix_space;
#[cfg(unix)]
pub use unix_space::*;

#[cfg(windows)]
mod windows_space;
#[cfg(windows)]
pub use windows_space::*;
