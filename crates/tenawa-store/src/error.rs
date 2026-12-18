//! The errors of the store.

use std::io;
use std::path::PathBuf;

/// Why a store operation failed. No variant ever carries a secret: damaged
/// data files are described by position only, never by content.
#[derive(Debug, thiserror::Error)]
pub enum StoreError {
    /// The operating system refused a file operation.
    #[error("{}: {source}", .path.display())]
    Io {
        path: PathBuf,
        #[source]
        source: io::Error,
    },
    /// The settings file has a mistake in it. It is left exactly as it is.
    #[error("settings file {} has a mistake: {problem}", .path.display())]
    Settings { path: PathBuf, problem: String },
    /// A file the store wrote itself cannot be read back. It is left as it is.
    #[error("stored file {} is damaged ({problem}); it was left untouched", .path.display())]
    Damaged { path: PathBuf, problem: String },
    /// A joined computer with this host name already exists.
    #[error("a joined computer named `{host}` already exists")]
    HostTaken { host: String },
    /// A joined computer (`member`) has no level to change.
    #[error("a joined computer has no level")]
    MemberHasNoLevel,
}

/// The result of a store operation.
pub type Result<T> = std::result::Result<T, StoreError>;
