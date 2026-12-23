//! The shape of a service (decision 0102): what it brings up.
//!
//! The body of the service ([`crate::service_body`]) is the same on every operating system and
//! takes a [`Profile`]. [`Profile::Full`] is what Unix serves: every tool, the alerts, the
//! meeting of the bridges, the line between computers, the outside entrance. [`Profile::Local`]
//! is the service of a computer that serves only itself (decisions 0102 and 0116):
//!
//! - it brings up the store, the lock, the signals, the three jobs of the upkeep (`sessions`,
//!   `retention`, `engine`), the alert watcher, the four operations `call`, `hide`, `unhide` and
//!   `status`, and the outside entrance with its operations (decision 0118);
//! - the dispatcher lets through only the calls of the Windows table of `tenawa-core`;
//! - alerts go to webhooks and to sessions of this computer; it does not bring up the meeting and
//!   its operations (no `channel` alerts), the line to other computers (the hub is empty: it
//!   opens, starts and writes nothing, and the entrance takes no request to join), `leave`;
//! - the one engine handle sits behind a fence ([`tenawa_engine::LocalEngine`], put on by
//!   [`crate::assemble::assemble_local`]): the listed methods and the change subscription;
//! - no holder of a captured window is ever judged gone, so no round ends a session on that
//!   account. The fence lets `terminal.kill` through (for `end_session`), so this is what
//!   keeps the rounds from ending sessions.
//!
//! Neither shape decides whether the engine is started: that is the setting `engine_start` alone
//! (`self`, on every shape). Starting the engine is no call through the fence of the engine handle: it is
//! a program that the service runs, and the fence does not see it.
//!
//! `tenawa serve` on Windows chooses [`Profile::Local`] (`service_windows.rs`); Unix passes
//! [`Profile::Full`]. Tests construct both.

use tenawa_capture::Holder;

/// What a service brings up.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Profile {
    /// Everything: what Unix serves.
    Full,
    /// This computer only: its sessions are read and changed, nothing is created.
    Local,
}

impl Profile {
    /// Whether a computer that is joined to a main computer is served. (Not by a service
    /// that serves only itself: it would serve it as another computer than it is.)
    pub fn serves_a_joined_computer(self) -> bool {
        matches!(self, Profile::Full)
    }

    /// Whether the person chooses who starts the engine by a line in the settings file, because there is
    /// no setup command that asks it: the service that serves only this computer is the one of Windows,
    /// and setup is not there (`tenawa setup --engine-start self` is refused). It is about what is said
    /// when the engine is down and nothing was chosen, never about whether the engine is started.
    pub fn engine_choice_is_a_line_in_the_settings_file(self) -> bool {
        matches!(self, Profile::Local)
    }

    /// Whether the holder of a captured window is still there. The full shape asks the
    /// operating system; the local shape never says a holder is gone, so that the session
    /// rounds end no session and remove no record on that account (and the check that is a
    /// placeholder on Windows is never asked).
    pub fn holder_alive(self, holder: &Holder) -> bool {
        match self {
            Profile::Full => holder.is_alive(),
            Profile::Local => true,
        }
    }
}
