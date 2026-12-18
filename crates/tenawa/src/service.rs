//! The background service (`tenawa serve`) on Unix: the body is
//! [`crate::service_body`], and what this file gives it is the Unix [`Seam`]: an
//! owner-only socket in the data folder, the signals SIGTERM, SIGINT and SIGHUP,
//! a lock file made with mode 0600, and the removal of the socket at the end.

use crate::channel::SOCKET_FILE;
use crate::process::Process;
use crate::profile::Profile;
pub use crate::service_body::{LOCK_FILE, ServeError};
use crate::service_body::{Seam, serve as serve_body};
use crate::upkeep::Log;
use std::fs::{self, File, OpenOptions};
use std::io;
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::Path;
use tokio::net::{UnixListener, UnixStream};
use tokio::signal::unix::{Signal, SignalKind, signal};

/// Only the owner may use the socket and the lock.
const OWNER_ONLY: u32 = 0o600;

/// Run the service until it is told to stop. See [`crate::service_body`].
pub async fn serve(process: &Process, log: Log) -> Result<(), ServeError> {
    serve_body(process, log, &UnixSeam, Profile::Full).await
}

/// The Unix seam of the service's body.
struct UnixSeam;

impl Seam for UnixSeam {
    type Stream = UnixStream;
    type Listener = UnixListener;
    type Signals = Signals;

    fn create_lock_file(&self, path: &Path) -> io::Result<File> {
        OpenOptions::new().write(true).create(true).truncate(false).mode(OWNER_ONLY).open(path)
    }

    fn signals(&self) -> io::Result<Signals> {
        Signals::new()
    }

    async fn next_signal(signals: &mut Signals) -> &'static str {
        signals.next().await
    }

    fn listen(&self, data: &Path) -> Result<UnixListener, ServeError> {
        listen(&data.join(SOCKET_FILE))
    }

    async fn accept(listener: &UnixListener) -> io::Result<UnixStream> {
        listener.accept().await.map(|(stream, _)| stream)
    }

    fn endpoint(&self, data: &Path) -> String {
        data.join(SOCKET_FILE).display().to_string()
    }

    fn remove_endpoint(&self, data: &Path) {
        let _ = fs::remove_file(data.join(SOCKET_FILE));
    }
}

/// Take the service lock of a data folder (the body's, with the Unix seam).
#[cfg(test)]
fn take_lock(data: &Path) -> Result<File, ServeError> {
    crate::service_body::take_lock(&UnixSeam, data)
}

/// Listen on the inside channel. The caller holds the service lock, so a
/// socket file that is already there was left behind by a service that died.
///
/// The socket is made under another name, made owner-only there, and only
/// then given its real name: at the name a client connects to there is
/// never a socket that is wider than the owner's, and never one that is
/// not ready.
fn listen(socket: &Path) -> Result<UnixListener, ServeError> {
    let making = socket.with_extension("sock.new");
    let io = |path: &Path| {
        let path = path.to_path_buf();
        move |source| ServeError::Io { path, source }
    };
    match fs::remove_file(&making) {
        Err(error) if error.kind() != io::ErrorKind::NotFound => return Err(io(&making)(error)),
        _ => {}
    }
    let listener = UnixListener::bind(&making).map_err(io(&making))?;
    fs::set_permissions(&making, fs::Permissions::from_mode(OWNER_ONLY)).map_err(io(&making))?;
    // Takes the place of a socket a dead service left behind.
    fs::rename(&making, socket).map_err(io(socket))?;
    Ok(listener)
}

/// The signals that tell the service to stop.
struct Signals {
    terminate: Signal,
    interrupt: Signal,
    hangup: Signal,
}

impl Signals {
    fn new() -> io::Result<Signals> {
        Ok(Signals {
            terminate: signal(SignalKind::terminate())?,
            interrupt: signal(SignalKind::interrupt())?,
            hangup: signal(SignalKind::hangup())?,
        })
    }

    /// The name of the next signal that arrives.
    async fn next(&mut self) -> &'static str {
        tokio::select! {
            _ = self.terminate.recv() => "SIGTERM",
            _ = self.interrupt.recv() => "SIGINT",
            _ = self.hangup.recv() => "SIGHUP",
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    fn scratch(name: &str) -> PathBuf {
        let folder = std::env::temp_dir().join(format!("tenawa-service-{}-{name}", std::process::id()));
        let _ = fs::remove_dir_all(&folder);
        fs::create_dir_all(&folder).unwrap();
        folder
    }

    #[test]
    fn the_lock_is_held_by_one_and_free_again_when_it_lets_go() {
        let folder = scratch("lock");
        let first = take_lock(&folder).unwrap();
        assert!(matches!(take_lock(&folder), Err(ServeError::AlreadyRunning(data)) if data == folder));
        drop(first);
        let again = take_lock(&folder).unwrap();
        let mode = fs::metadata(folder.join(LOCK_FILE)).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600);
        drop(again);
        let _ = fs::remove_dir_all(&folder);
    }

    #[tokio::test]
    async fn the_socket_is_owner_only_and_replaces_one_left_behind() {
        let folder = scratch("socket");
        let socket = folder.join(SOCKET_FILE);
        fs::write(&socket, "left behind by a service that died").unwrap();
        let listener = listen(&socket).unwrap();
        let mode = fs::metadata(&socket).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600);
        assert!(UnixStream::connect(&socket).await.is_ok());
        // Nothing of the making is left next to it.
        let left: Vec<_> = fs::read_dir(&folder).unwrap().map(|entry| entry.unwrap().file_name()).collect();
        assert_eq!(left, [std::ffi::OsString::from(SOCKET_FILE)]);
        drop(listener);
        let _ = fs::remove_dir_all(&folder);
    }
}
