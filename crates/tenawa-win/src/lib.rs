//! What the operating system says about this process, on Windows (decision 0104).
//!
//! It also holds the one call that changes something of the process: [`keep_the_standard_handles_from_children`]
//! (decision 0119).
//!
//! This is the one place that opens the access token of the running process, and the one place that reads
//! the owner and the access list of an object that a handle is open on (`security_descriptor`). It reads three
//! things from it, each once per process: the account (its SID), whether the process runs
//! elevated, and its integrity level. The bytes are turned into values by the pure functions of
//! `tenawa_core::descriptor` (`sid_from_token_user`, `elevated_from_token_elevation`,
//! `integrity_from_token_label`), which are tested on every operating system; what is here is
//! only the calls that fill the buffers.
//!
//! The store (its folders and files, decision 0101) and the engine's pipe (decision 0100) read
//! the account and the elevation here, and `tenawa` reads the integrity level into its `Process`
//! (decision 0102). Before this crate each of the first two had a copy of the same code.
//!
//! Nothing here has a Unix counterpart: on every other operating system this crate is empty, and
//! it must not grow Unix code. Every `unsafe` in it is one call with a `// SAFETY:` comment.

#[cfg(windows)]
mod handles;
#[cfg(windows)]
mod security;
#[cfg(windows)]
mod token;

#[cfg(windows)]
pub use handles::keep_the_standard_handles_from_children;
#[cfg(windows)]
pub use security::{Wording, security_descriptor};
#[cfg(windows)]
pub use token::{caller, integrity};
