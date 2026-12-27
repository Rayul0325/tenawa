//! The background service on Windows (decision 0103): the seam of the body of the service
//! ([`crate::service_body`]) given a named pipe that only this account may open, and the signals
//! of the console.
//!
//! The service serves one shape only here, "this computer only" ([`Profile::Local`], decision 0116),
//! and only at the medium integrity level (decision 0102). In order, [`serve`]:
//!
//! 1. applies the integrity rule: anything but the medium level is refused with its sentence, and
//!    nothing is made;
//! 2. runs the body, which opens the store (protected), refuses a place that is joined, takes the
//!    lock of the data folder (made protected, [`Seam::create_lock_file`]) and says "already
//!    running" when it is held, puts the service together and runs the first engine round;
//! 3. reads (or makes) the value that names the pipe, and makes the FIRST instance of the pipe
//!    ([`Seam::listen`]): a name that is taken stops the start, and so does a first instance that
//!    does not read back as this account's alone. The value is read here and not before the first
//!    engine round because the body hands the seam the data folder only when it listens: nothing
//!    that could be seen from outside differs.
//!
//! The pipe itself is [`ServicePipe`] over the rules of [`crate::pipe_listener`]. Every instance
//! is made with the one descriptor the store gives what is the account's alone (the owner is the
//! account; the list is protected and holds SYSTEM and the account with full control, nothing
//! inherited); the first one with the flag that fails when the name exists; remote clients are
//! rejected on all of them; and each one is read back from its open handle and judged by the rule
//! of `tenawa_core::service_pipe` before it is offered. The service does not ask who the client
//! is: the access list is the credential.
//!
//! The stop event is the console's: Ctrl+C, Ctrl+Break, the console window closing, logoff and
//! shutdown. A service started with `tenawa serve --detach` ([`serve_detached`], decision 0119) has a
//! console without a window, which nobody can close: it takes one more, the `stop` request of the inside
//! channel ([`crate::ops::stop_ops`]). The body finishes the calls that are open, the instances close with their handles
//! (there is nothing to remove for a pipe), and the lock is released. A last source is the
//! listener itself: an instance that does not read back, or a pipe that cannot be kept up, stops
//! the service, and it then ends with a failure ([`serve_with`]).
//!
//! What the body gets as the stream of a call is [`Settled`] over the instance: a write on it is
//! reported done only when the system has taken the bytes (see the impl of [`Settle`] below), so
//! that the answer the body has finished writing is not lost when the service stops in order.

use crate::channel::Op;
use crate::pipe_listener::{CreateError, Listener, Pipe, Settle, Settled, StartError, end_of, note_stop};
use crate::process::Process;
use crate::profile::Profile;
pub use crate::service_body::{LOCK_FILE, ServeError};
use crate::service_body::{Seam, serve_after_the_integrity_rule};
use std::fs::File;
use std::io;
use std::os::windows::io::AsRawHandle;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll};
use tenawa_core::descriptor::read_descriptor;
use tenawa_core::names::Dirs;
use tenawa_core::service_pipe::{ServicePipeName, Verdict, judge_service_pipe, service_pipe_name};
use tenawa_store::Store;
use tenawa_win::{Wording, caller, security_descriptor};
use tokio::net::windows::named_pipe::{NamedPipeServer, PipeMode, ServerOptions};
use tokio::signal::windows::{
    CtrlBreak, CtrlC, CtrlClose, CtrlLogoff, CtrlShutdown, ctrl_break, ctrl_c, ctrl_close, ctrl_logoff,
    ctrl_shutdown,
};
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel};

/// How many instances of the pipe may exist at once: every client that is connected holds one, and
/// the next one is waiting. A client of the command line asks one short question and goes, so 64
/// is far more than a person's commands and a chat app's tools ever hold at the same moment, and
/// it is a limit on what a loop of connections can take of the computer. (Every instance has to
/// be made with the same number, or the system refuses it.) A client that finds all of them in
/// use is told the pipe is busy and waits.
pub const MAX_INSTANCES: usize = 64;

/// Run the service until it is told to stop. See the module documentation.
pub async fn serve(process: &Process, log: crate::upkeep::Log) -> Result<(), ServeError> {
    let seam = WindowsSeam::new(process.dirs());
    serve_with(process, log, &seam).await
}

/// [`serve`] for the service that `tenawa serve --detach` starts: the same, and it takes the stop
/// request of the inside channel.
pub async fn serve_detached(process: &Process, log: crate::upkeep::Log) -> Result<(), ServeError> {
    let seam = WindowsSeam::new(process.dirs()).detached();
    serve_with(process, log, &seam).await
}

/// [`serve`] over a seam the caller made (a test keeps its stop event). A service that stopped
/// because its own pipe could not be kept ends with [`StartError::PipeLost`], after the calls
/// that were open were answered: not with the clean end of a request to stop.
pub async fn serve_with(
    process: &Process,
    log: crate::upkeep::Log,
    seam: &WindowsSeam,
) -> Result<(), ServeError> {
    let ended = serve_after_the_integrity_rule(process, log, seam, Profile::Local).await;
    end_of(ended, seam.pipe_lost(), || ServeError::Pipe(StartError::PipeLost))
}

/// The Windows seam of the service's body.
pub struct WindowsSeam {
    /// Where the folders are: the pipe's value is read from the data folder when the service
    /// listens. `None` when the process names no folders: the body then says so before it listens.
    dirs: Option<Dirs>,
    /// The stop event: the listener sends into it when an instance does not read back.
    stop: UnboundedSender<&'static str>,
    /// The other end of it, taken once by [`Seam::signals`].
    stops: Mutex<Option<UnboundedReceiver<&'static str>>>,
    /// The stop was the listener's own: the pipe was no longer the service's.
    lost: Arc<AtomicBool>,
    /// The service was started detached: it takes the stop request.
    detached: bool,
}

impl WindowsSeam {
    pub fn new(dirs: Option<Dirs>) -> WindowsSeam {
        let (stop, stops) = unbounded_channel();
        WindowsSeam {
            dirs,
            stop,
            stops: Mutex::new(Some(stops)),
            lost: Arc::new(AtomicBool::new(false)),
            detached: false,
        }
    }

    /// The seam of a service that was started detached.
    #[must_use]
    pub fn detached(mut self) -> WindowsSeam {
        self.detached = true;
        self
    }

    /// Whether the service was stopped by its own pipe (not by a request to stop).
    pub fn pipe_lost(&self) -> bool {
        self.lost.load(Ordering::SeqCst)
    }

    /// A way to raise the stop event from the process itself (what a console signal does). For the
    /// tests that run the service in their own process, which cannot send themselves a signal.
    pub fn stopper(&self) -> UnboundedSender<&'static str> {
        self.stop.clone()
    }
}

/// The signals that tell the service to stop, and the listener's own stop event.
pub struct Signals {
    ctrl_c: CtrlC,
    ctrl_break: CtrlBreak,
    ctrl_close: CtrlClose,
    ctrl_logoff: CtrlLogoff,
    ctrl_shutdown: CtrlShutdown,
    own: UnboundedReceiver<&'static str>,
    lost: Arc<AtomicBool>,
}

impl Seam for WindowsSeam {
    type Stream = Settled<NamedPipeServer>;
    type Listener = Listener<ServicePipe>;
    type Signals = Signals;

    fn create_lock_file(&self, path: &Path) -> io::Result<File> {
        tenawa_store::open_private_lock_file(path)
    }

    fn signals(&self) -> io::Result<Signals> {
        let own = self
            .stops
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take()
            .ok_or_else(|| io::Error::other("the stop event was taken twice"))?;
        Ok(Signals {
            ctrl_c: ctrl_c()?,
            ctrl_break: ctrl_break()?,
            ctrl_close: ctrl_close()?,
            ctrl_logoff: ctrl_logoff()?,
            ctrl_shutdown: ctrl_shutdown()?,
            own,
            lost: self.lost.clone(),
        })
    }

    async fn next_signal(signals: &mut Signals) -> &'static str {
        tokio::select! {
            _ = signals.ctrl_c.recv() => "Ctrl+C",
            _ = signals.ctrl_break.recv() => "Ctrl+Break",
            _ = signals.ctrl_close.recv() => "the console window closing",
            _ = signals.ctrl_logoff.recv() => "logoff",
            _ = signals.ctrl_shutdown.recv() => "shutdown",
            own = signals.own.recv() => match own {
                // The mark that a stop is the listener's own is `note_stop`'s (tested everywhere).
                Some(name) => note_stop(name, &signals.lost),
                // The sender is the seam's own and lives as long as it does.
                None => std::future::pending().await,
            },
        }
    }

    fn listen(&self, _data: &Path) -> Result<Listener<ServicePipe>, ServeError> {
        let dirs = self.dirs.as_ref().ok_or(ServeError::NoFolders)?;
        // The value that names the pipe: the one in the data folder, made now when there is none.
        let value = Store::open(dirs)?.service_pipe()?;
        let name = service_pipe_name(value.expose()).ok_or_else(|| {
            ServeError::Pipe(crate::pipe_listener::StartError::Os(io::Error::other(
                "the value that names the service's pipe cannot be a name",
            )))
        })?;
        Listener::start(ServicePipe::new(name), self.stop.clone()).map_err(ServeError::Pipe)
    }

    async fn accept(listener: &Listener<ServicePipe>) -> io::Result<Settled<NamedPipeServer>> {
        listener.accept().await
    }

    fn endpoint(&self, _data: &Path) -> String {
        // The name of the pipe is not said: the log is read by others than the account.
        "its pipe".to_string()
    }

    fn remove_endpoint(&self, _data: &Path) {
        // Nothing to remove: the instances vanish with their handles when the listener is dropped.
    }

    fn own_ops(&self) -> Vec<Op> {
        crate::ops::stop_ops(self.detached, self.stop.clone())
    }
}

/// The pipe of the service, as the operating system gives it.
pub struct ServicePipe {
    name: ServicePipeName,
}

impl ServicePipe {
    pub fn new(name: ServicePipeName) -> ServicePipe {
        ServicePipe { name }
    }
}

/// What the system says to a first instance that finds the name taken (`ERROR_ACCESS_DENIED`), a
/// pipe whose instances are all in use (`ERROR_PIPE_BUSY`) or a name that exists
/// (`ERROR_ALREADY_EXISTS`).
fn means_the_name_is_taken(error: &io::Error) -> bool {
    matches!(error.raw_os_error(), Some(5 | 231 | 183))
}

/// What the system says to a later instance when the pipe has the most instances it may have
/// (`MAX_INSTANCES`) and all of them are in use: `ERROR_PIPE_BUSY` (231) from `CreateNamedPipe`.
/// That is the one number mapped to [`CreateError::AllInUse`] (the listener waits and tries again,
/// with no error and no line in the log). The system's own word for the 65th instance is what the
/// runner has to show (`windows_service_pipe.rs`, `BUSY=`); until then the mapping is read from
/// the documentation of `CreateNamedPipe`, not seen.
fn means_every_instance_is_in_use(error: &io::Error) -> bool {
    error.raw_os_error() == Some(231)
}

impl Pipe for ServicePipe {
    type Instance = NamedPipeServer;

    fn create(&self, first: bool) -> Result<NamedPipeServer, CreateError> {
        let made = tenawa_store::with_the_accounts_alone_attributes(|attributes| {
            let mut options = ServerOptions::new();
            options
                .access_inbound(true)
                .access_outbound(true)
                .pipe_mode(PipeMode::Byte)
                .max_instances(MAX_INSTANCES)
                .first_pipe_instance(first)
                .reject_remote_clients(true);
            // SAFETY: `attributes` is the address of a valid SECURITY_ATTRIBUTES that points at a valid
            // descriptor and that the store keeps alive until this closure returns; the call copies
            // what it needs and keeps neither.
            #[allow(unsafe_code)]
            unsafe {
                options.create_with_security_attributes_raw(self.name.expose(), attributes)
            }
        });
        match made {
            Ok(Ok(instance)) => Ok(instance),
            Ok(Err(error)) if first && means_the_name_is_taken(&error) => Err(CreateError::NameTaken),
            Ok(Err(error)) if !first && means_every_instance_is_in_use(&error) => Err(CreateError::AllInUse),
            Ok(Err(error)) | Err(error) => Err(CreateError::Other(error)),
        }
    }

    fn read_back(&self, instance: &NamedPipeServer) -> Result<(), String> {
        let wording = Wording { what: "the security of the service's pipe", first_bytes: false };
        let (bytes, trace) = security_descriptor(instance.as_raw_handle(), wording)?;
        let caller = caller()?;
        let read = read_descriptor(&bytes, caller).map_err(|why| format!("{why} ({trace})"))?;
        match judge_service_pipe(&read) {
            Verdict::Trust => Ok(()),
            Verdict::Refuse(why) => Err(why.describe().to_string()),
        }
    }

    async fn wait_for_a_client(instance: &NamedPipeServer) -> io::Result<()> {
        instance.connect().await
    }
}

/// How a write of the service's pipe is asked whether the system has taken it.
///
/// The I/O layer copies the whole buffer of a write into its own and starts one overlapped write
/// for it, then returns `Ok(len)` at once (`mio-1.2.5/src/sys/windows/named_pipe.rs`, `write_bufs`
/// :654-681, `schedule_write` :853-865: "the kernel owns the `Op`, and so its buffer, until the
/// write completes"). While that write is in flight another write is refused with `WouldBlock`
/// (:664-667), and when it completes `write_done` (:961-1010) makes the pipe writable again
/// (`notify_writable`, :1124-1135), or records the failure for the next write (:1006).
/// `tokio` gives both ends of that: `NamedPipeServer::try_write` (`tokio-1.54.1/src/net/windows/
/// named_pipe.rs`:753-757) runs the write through `Registration::try_io`
/// (`src/runtime/io/registration.rs`:194-213), which clears the readiness when the write says
/// `WouldBlock`, and `poll_write_ready` (:699-701) waits for the next event of writability, which
/// is that completion. So: a write of NO bytes is refused while a write is in flight (this says
/// "not yet" and clears the readiness, so that the next wait is a real one) and, when none is in
/// flight, starts an empty overlapped write that completes at once. No new dependency, and no
/// `unsafe`.
///
/// **A premise, not a fact seen on Windows:** that an empty write on a pipe in byte mode completes
/// no read at the other end (decision 0103, 7, says what speaks for it and what happens if it is
/// false). It is decided by the runner: `SETTLE-SENDS-NOTHING=seen` in
/// `the_check_that_a_write_was_taken_sends_nothing_to_the_client` and `CARRIES=` in
/// `the_listener_hands_the_body_a_stream_that_carries_a_call_and_its_answer`.
impl Settle for NamedPipeServer {
    fn try_settled(&self) -> io::Result<()> {
        self.try_write(&[]).map(|_| ())
    }

    fn poll_progress(&self, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        self.poll_write_ready(cx)
    }
}
