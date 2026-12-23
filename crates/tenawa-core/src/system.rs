//! Which operating system's rules a piece of code follows, as a value: every rule that differs by
//! system (how a program is named and found, what a folder name may be, where the home folder is) is
//! a pure function that takes this, so that both sets of rules are tested on every system.

/// A set of rules of an operating system.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum System {
    /// macOS and Linux.
    Unix,
    Windows,
}

impl System {
    /// The system this program was built for.
    pub const THIS: System = if cfg!(windows) { System::Windows } else { System::Unix };
}
