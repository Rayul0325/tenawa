//! The listener of a service whose inside channel is a pipe (decision 0103): which instance is
//! waiting, how the next one is made, and what is checked of each before it may be offered to a
//! client. The calls of the operating system are behind [`Pipe`], so that all of it is tested on
//! every operating system; `service_windows.rs` gives it the real pipe.
//!
//! **The invariant.** From the first instance until the service ends, the name has at least one
//! instance that this service made, read back and judged. When that cannot be kept, the service
//! stops with [`StartError::PipeLost`] (it fails closed) after a bounded number of tries, and says
//! its sentence once: `accept` never returns an error that is not followed by the stop event, and
//! after it `accept` stays pending (so the body logs it once, and the stop event wins its wait).
//!
//! What follows from it, in order:
//!
//! 1. **The first instance** is made with the flag that makes a name that is taken fail
//!    ([`Pipe::create`] with `first`). That it fails is [`StartError::NameTaken`]: the lock of the
//!    data folder is this service's, so what holds the name is not this service. No other name is
//!    tried and nothing is retried.
//! 2. **Every instance, as soon as it is made, is read back** ([`Pipe::read_back`]): one that does
//!    not read back as this account's alone is closed (dropped) and never offered. The first one
//!    refuses the start ([`StartError::NotTheAccountsAlone`]); a later one stops the service
//!    through the stop event of the seam, after its sentence has been given to the log by the
//!    body.
//! 3. **The slot holds one instance, in one of four states** ([`Slot`]): waiting for a client;
//!    connected to by a client whose successor does not exist yet; one on which waiting failed
//!    and whose replacement does not exist yet; or (the one narrow case, 5 below) none. **A
//!    connected instance is handed to the body only after its successor was made, read back and
//!    put in the slot**, so that a client finds no instance missing for longer than one creation,
//!    and the name is never held by an instance the body already has alone. Everything is
//!    cancel safe: the body drops the future of `accept` whenever another of its branches wins,
//!    and the slot stays as it was (the counters of tries are in the state, not in the future).
//! 4. **A successor that cannot be made because every instance is in use**
//!    ([`CreateError::AllInUse`]) is not a failure: the name is held by the connected instance
//!    and by the conversations. `accept` keeps the connected instance in the slot and tries
//!    again after a short wait ([`RETRY_WAIT`]), with no error and no log line per try, and
//!    without counting it against any bound. **A successor that cannot be made for any other
//!    reason** is tried again [`MAX_MAKE_FAILURES`] times in a row with the same wait and no log
//!    line per try; then the service stops through [`Listener::give_up`].
//! 5. **An instance on which waiting failed** (a client that connected and closed before the
//!    service was waiting leaves its instance in a state in which waiting fails for good) is not
//!    reused through a disconnect (a disconnect discards what the other end has not read yet;
//!    nothing here may discard an answer). Its replacement is made, read back and put in the
//!    slot **before the failed instance is dropped**, so that the name is never without an
//!    instance the service made. The one case in which that cannot be: the replacement cannot be
//!    made because every instance is in use. Then the failed one is dropped first (it frees a
//!    place) and the creation is tried again at once: the name is held, for that moment, only
//!    by the conversations that run, and the replacement (made without the first-instance flag,
//!    as the name may still exist) is read back and judged like any other, so that a name taken
//!    in that moment ends the service. [`MAX_WAIT_FAILURES`] failed waits in a row (no wait
//!    that went well between them) stop the service.
//!
//! What `accept` hands over is [`Settled`]: a write on it is reported done only when the
//! system has taken the bytes, so that an answer the body has finished writing is not lost when
//! the service then stops in order.
//!
//! The listener does not ask who the client is: the access list of the instance is the credential,
//! as the mode 0600 of the Unix socket is.
//!
//! Nothing here holds or prints the name of the pipe: the name is the [`Pipe`]'s own.

use std::future::Future;
use std::io;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, Ordering};
use std::task::{Context, Poll, ready};
use std::time::Duration;
use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};
use tokio::sync::Mutex;
use tokio::sync::mpsc::UnboundedSender;

/// What the stop event says when an instance of the pipe is not the account's alone.
pub const STOP_NAME: &str = "an instance of the service's pipe that is not this account's alone";

/// What the stop event says when the pipe cannot be kept up (waiting for a client failed and no new
/// instance could be made, or waiting failed again and again).
pub const STOP_NAME_UNKEPT: &str = "the service's pipe could not be kept up";

/// How many times in a row waiting for a client may fail (each time on a new instance) before the
/// service stops.
pub const MAX_WAIT_FAILURES: usize = 8;

/// How many times in a row the next instance may fail to be made, for any other reason than that
/// every instance is in use, before the service stops.
pub const MAX_MAKE_FAILURES: usize = MAX_WAIT_FAILURES;

/// How long to wait between two tries to make the next instance.
pub const RETRY_WAIT: Duration = Duration::from_millis(50);

/// Whether a stop event is the listener's own (the pipe is no longer the service's): the service
/// then ends with a failure and not as after a request to stop.
pub fn is_the_listeners_stop(name: &str) -> bool {
    name == STOP_NAME || name == STOP_NAME_UNKEPT
}

/// What the seam does with every stop event it takes from the event of the service: when it is
/// the listener's own, the stop is marked in `lost` (read when the body is through, by
/// [`end_of`]). The name goes on to the body, which says it in the log.
pub fn note_stop(name: &'static str, lost: &AtomicBool) -> &'static str {
    if is_the_listeners_stop(name) {
        lost.store(true, Ordering::SeqCst);
    }
    name
}

/// What a service ends with: when it stopped because its own pipe could not be kept, an end that
/// looks clean is turned into `lost` (a person or a script reading the exit code would take a
/// silent end for an ordinary stop); an error of the service stays what it is.
pub fn end_of<E>(ended: Result<(), E>, pipe_lost: bool, lost: impl FnOnce() -> E) -> Result<(), E> {
    match ended {
        Ok(()) if pipe_lost => Err(lost()),
        other => other,
    }
}

/// Why an instance could not be made.
#[derive(Debug)]
pub enum CreateError {
    /// The name exists already: the first instance cannot be made with the flag that says it must
    /// be the first.
    NameTaken,
    /// Every instance that the pipe may have is in use (on Windows `ERROR_PIPE_BUSY`, 231, from
    /// `CreateNamedPipe` for an instance beyond the maximum). Not a failure: see the module
    /// documentation, 4. The runner has to show that the system says this for the 65th instance.
    AllInUse,
    /// Anything else, as the operating system said it.
    Other(io::Error),
}

/// A stream whose writes can be asked whether the system has taken them. The system takes a write
/// asynchronously: a call that wrote everything may return while the system still holds the bytes
/// (the I/O layer has copied them, and the write goes on in the process). [`Settled`] uses this to
/// report a write as done only when it is.
pub trait Settle {
    /// Ask, without waiting: `Ok(())` when no write of this stream is still being carried out,
    /// `Err` of kind `WouldBlock` when one is ([`Settle::poll_progress`] says when to ask again),
    /// any other `Err` when that write failed (as the system said it).
    fn try_settled(&self) -> io::Result<()>;

    /// Ready when it is worth asking again after a `WouldBlock`.
    fn poll_progress(&self, cx: &mut Context<'_>) -> Poll<io::Result<()>>;
}

/// The pipe, as the operating system gives it.
pub trait Pipe: Send + Sync + 'static {
    /// One instance of the pipe.
    type Instance: AsyncRead + AsyncWrite + Settle + Unpin + Send + 'static;

    /// Make an instance. `first` is the first one: it is made so that it fails when the name exists.
    fn create(&self, first: bool) -> Result<Self::Instance, CreateError>;

    /// Whether `instance` reads back (from its open handle) as this account's alone. `Err` says
    /// why, in words that carry no name and no account.
    fn read_back(&self, instance: &Self::Instance) -> Result<(), String>;

    /// Wait until a client has connected to `instance`. Cancel safe.
    fn wait_for_a_client(instance: &Self::Instance) -> impl Future<Output = io::Result<()>> + Send;
}

/// A stream whose writes are reported done only when the system has taken the bytes: `write`
/// returns after the wrapped stream accepted the bytes AND [`Settle`] says no write is still being
/// carried out. What the body then drops (the stream, with its handle) holds nothing that the
/// process still has to deliver.
///
/// A write future that is dropped while it settles leaves the bytes with the wrapped stream; the
/// next call (write, flush or shutdown) finishes settling first. A re-polled write is told from a
/// new one only by the address and the length of its buffer. **The known hole:** after a write was
/// dropped mid-settle, a LATER write from a different buffer that has the same address and length
/// (the same array reused, say) is taken for the dropped one and reported as written without
/// being written. The body never does that: its writes (`service_body.rs:615` in `converse`,
/// `:635` in `refuse`) are awaited inline, never inside a `select!` and never under a timeout,
/// and a conversation that is aborted (the end of the grace, `job.rs` `finish_calls`) drops the
/// stream with the write, so no later write meets a dropped one. The way out is in
/// `docs/tracking/findings.md`.
pub struct Settled<S> {
    inner: S,
    /// A write the wrapped stream accepted that has not been reported yet.
    taken: Option<Taken>,
}

#[derive(Clone, Copy)]
struct Taken {
    /// What the wrapped stream said it wrote.
    bytes: usize,
    /// Which call: the address and the length of the buffer it was given.
    at: usize,
    len: usize,
}

impl<S> Settled<S> {
    pub fn new(inner: S) -> Settled<S> {
        Settled { inner, taken: None }
    }

    /// The wrapped stream.
    pub fn get_ref(&self) -> &S {
        &self.inner
    }
}

/// Wait until the system holds no write of `inner` any more.
fn poll_settled<S: Settle>(inner: &S, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
    loop {
        match inner.try_settled() {
            Ok(()) => return Poll::Ready(Ok(())),
            Err(error) if error.kind() == io::ErrorKind::WouldBlock => ready!(inner.poll_progress(cx))?,
            Err(error) => return Poll::Ready(Err(error)),
        }
    }
}

impl<S: AsyncRead + Unpin> AsyncRead for Settled<S> {
    fn poll_read(self: Pin<&mut Self>, cx: &mut Context<'_>, buf: &mut ReadBuf<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.get_mut().inner).poll_read(cx, buf)
    }
}

impl<S: AsyncWrite + Settle + Unpin> AsyncWrite for Settled<S> {
    fn poll_write(self: Pin<&mut Self>, cx: &mut Context<'_>, buf: &[u8]) -> Poll<io::Result<usize>> {
        let this = self.get_mut();
        let this_call = (buf.as_ptr().addr(), buf.len());
        if this.taken.is_some_and(|earlier| (earlier.at, earlier.len) != this_call) {
            // A call that was dropped while it settled: finish it, and report nothing for it.
            let settled = ready!(poll_settled(&this.inner, cx));
            this.taken = None;
            settled?;
        }
        if this.taken.is_none() {
            let bytes = ready!(Pin::new(&mut this.inner).poll_write(cx, buf))?;
            if bytes == 0 {
                return Poll::Ready(Ok(0));
            }
            this.taken = Some(Taken { bytes, at: this_call.0, len: this_call.1 });
        }
        let settled = ready!(poll_settled(&this.inner, cx));
        let taken = this.taken.take();
        settled?;
        Poll::Ready(Ok(taken.map_or(0, |taken| taken.bytes)))
    }

    fn poll_flush(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        let this = self.get_mut();
        if this.taken.is_some() {
            let settled = ready!(poll_settled(&this.inner, cx));
            this.taken = None;
            settled?;
        }
        Pin::new(&mut this.inner).poll_flush(cx)
    }

    fn poll_shutdown(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        let this = self.get_mut();
        ready!(Pin::new(&mut *this).poll_flush(cx))?;
        Pin::new(&mut this.inner).poll_shutdown(cx)
    }
}

/// Why the service could not start on its pipe. The words carry no name of the pipe.
#[derive(Debug)]
pub enum StartError {
    /// A pipe with the service's name exists already.
    NameTaken,
    /// The first instance did not read back as this account's alone (the reason, in words).
    NotTheAccountsAlone(String),
    /// The first instance could not be made.
    Os(io::Error),
    /// Not a start: the service stopped because an instance of its pipe did not read back as this
    /// account's alone, or the pipe could not be kept up. The calls that were open were answered
    /// first; the reason is in the log.
    PipeLost,
}

impl StartError {
    /// The sentence, in English.
    pub fn en(&self) -> String {
        match self {
            StartError::NameTaken => "The name of the tenawa service's pipe is in use already, and this service did not make that pipe: it holds the lock of its data folder, so no other tenawa service of this account runs here. Most likely a command (a tenawa command, or a chat app's call) is still connected to the service that has just stopped: wait for it to end, then start the service again. Otherwise something else holds the name: stop it; if you cannot find it, delete the file `service-pipe` in the data folder while no tenawa service runs, so that the next start makes a new name. Nothing was started and no other name was tried.".to_string(),
            StartError::NotTheAccountsAlone(why) => format!(
                "The first instance of the service's pipe was made, but it does not read back as this account's alone ({why}), so it was closed and nothing is served."
            ),
            StartError::Os(error) => format!("The service's pipe could not be made: {error}."),
            StartError::PipeLost => "The service stopped because its pipe was no longer its own: an instance of it did not read back as this account's alone, or it could not be kept up (the reason is in the log lines above). The calls that were open were answered first.".to_string(),
        }
    }

    /// The sentence, in Korean.
    pub fn ko(&self) -> String {
        match self {
            StartError::NameTaken => "tenawa 서비스의 파이프 이름이 이미 쓰이고 있고, 그 파이프는 이 서비스가 만든 것이 아닙니다. 이 서비스는 자료 폴더의 잠금을 쥐고 있으므로 이 계정의 다른 tenawa 서비스가 여기서 돌고 있지 않습니다. 방금 멈춘 서비스에 아직 이어져 있는 명령(tenawa 명령이나 챗 앱의 호출)이 있을 가능성이 가장 큽니다. 그 명령이 끝나기를 기다린 뒤 서비스를 다시 시작하세요. 그렇지 않다면 다른 것이 그 이름을 쥐고 있습니다. 그것을 끄세요. 찾을 수 없으면 tenawa 서비스가 돌지 않는 동안 자료 폴더의 `service-pipe` 파일을 지우세요. 다음 시작이 새 이름을 만듭니다. 아무것도 시작하지 않았고 다른 이름을 시도하지도 않았습니다.".to_string(),
            StartError::NotTheAccountsAlone(why) => format!(
                "서비스 파이프의 첫 인스턴스는 만들어졌지만 이 계정 하나의 것으로 읽히지 않아({why}) 닫았고, 아무것도 서비스하지 않습니다."
            ),
            StartError::Os(error) => format!("서비스의 파이프를 만들지 못했습니다: {error}."),
            StartError::PipeLost => "서비스의 파이프가 더는 서비스의 것이 아니게 되어 멈췄습니다. 파이프의 인스턴스가 이 계정 하나의 것으로 읽히지 않았거나 파이프를 이어 둘 수 없었습니다(까닭은 위의 기록 줄에 있습니다). 열려 있던 호출에는 먼저 답했습니다.".to_string(),
        }
    }
}

/// What the slot holds. See the module documentation, 3 and 5.
enum Slot<I> {
    /// Waits for a client.
    Waiting(I),
    /// A client has connected to it; its successor does not exist yet.
    Connected(I),
    /// Waiting failed on it; it stays (it holds the name) until its replacement is in the slot.
    Replacing(I),
    /// None: only after a failed instance was dropped first because every instance was in use.
    Empty,
}

/// The slot and the counters of tries. They live here and not in the future of `accept`, which the
/// body drops whenever another of its branches wins.
struct State<I> {
    slot: Slot<I>,
    /// Waits that failed in a row (none went well between them).
    wait_failures: usize,
    /// Tries in a row to make the next instance that failed for any other reason than "in use".
    make_failures: usize,
}

/// What a try to make the next instance came to.
enum Made<I> {
    /// Made, and read back as this account's alone.
    Instance(I),
    /// Every instance is in use.
    AllInUse,
    /// Could not be made (for any other reason).
    Failed(io::Error),
    /// Made but not read back as this account's alone: it was closed, the stop event was raised.
    Unreadable(io::Error),
}

/// The listener: the instance that waits for a client, and what makes the next one.
pub struct Listener<P: Pipe> {
    pipe: P,
    /// The slot, held while it is waited on so that a dropped future of `accept` leaves it where
    /// it is.
    state: Mutex<State<P::Instance>>,
    /// The stop event of the seam.
    stop: UnboundedSender<&'static str>,
    /// The service is stopping (an instance did not read back, or the pipe was given up): nothing
    /// more is offered.
    broken: AtomicBool,
}

impl<P: Pipe> Listener<P> {
    /// Make the first instance: refused when the name is taken, and when it does not read back.
    pub fn start(pipe: P, stop: UnboundedSender<&'static str>) -> Result<Listener<P>, StartError> {
        let first = match pipe.create(true) {
            Ok(instance) => instance,
            Err(CreateError::NameTaken) => return Err(StartError::NameTaken),
            Err(CreateError::AllInUse) => {
                return Err(StartError::Os(io::Error::other(
                    "the first instance of the service's pipe could not be made",
                )));
            }
            Err(CreateError::Other(error)) => return Err(StartError::Os(error)),
        };
        // Closed (dropped) when it does not read back: it was never offered.
        pipe.read_back(&first).map_err(StartError::NotTheAccountsAlone)?;
        let state = State { slot: Slot::Waiting(first), wait_failures: 0, make_failures: 0 };
        Ok(Listener { pipe, state: Mutex::new(state), stop, broken: AtomicBool::new(false) })
    }

    /// Make the next instance and read it back. One that does not read back is closed, and the
    /// service is told to stop.
    fn make(&self) -> Made<P::Instance> {
        let instance = match self.pipe.create(false) {
            Ok(instance) => instance,
            Err(CreateError::AllInUse) => return Made::AllInUse,
            Err(CreateError::NameTaken) => {
                return Made::Failed(io::Error::other(
                    "the next instance of the service's pipe could not be made",
                ));
            }
            Err(CreateError::Other(error)) => return Made::Failed(error),
        };
        if let Err(why) = self.pipe.read_back(&instance) {
            self.broken.store(true, Ordering::SeqCst);
            let _ = self.stop.send(STOP_NAME);
            return Made::Unreadable(io::Error::other(format!(
                "an instance of the service's pipe does not read back as this account's alone ({why}): it was closed and the service stops"
            )));
        }
        Made::Instance(instance)
    }

    /// The service stops because its pipe cannot be kept up: nothing more is offered. The error
    /// that `accept` returns for it is always this one's, with the stop event raised.
    fn give_up(&self, why: String) -> io::Error {
        self.broken.store(true, Ordering::SeqCst);
        let _ = self.stop.send(STOP_NAME_UNKEPT);
        io::Error::other(why)
    }

    /// The next client: its instance, with the next instance already made and waiting. An `Err`
    /// is returned only together with the stop event, and after it this stays pending.
    pub async fn accept(&self) -> io::Result<Settled<P::Instance>> {
        if self.broken.load(Ordering::SeqCst) {
            // The service is stopping; the stop event wins the body's wait.
            return std::future::pending().await;
        }
        let mut state = self.state.lock().await;
        let State { slot, wait_failures, make_failures } = &mut *state;
        loop {
            // Nothing awaits between taking an instance out of the slot and putting the next one
            // in: a dropped future never leaves the slot half changed.
            match slot {
                Slot::Waiting(waiting) => {
                    let waited = P::wait_for_a_client(waiting).await;
                    match waited {
                        Ok(()) => {
                            *wait_failures = 0;
                            if let Slot::Waiting(instance) = std::mem::replace(slot, Slot::Empty) {
                                *slot = Slot::Connected(instance);
                            }
                        }
                        Err(error) => {
                            // Waiting failed on this instance (a client that connected and closed
                            // before it was waited on, for one): not reused, replaced.
                            *wait_failures += 1;
                            if *wait_failures >= MAX_WAIT_FAILURES {
                                return Err(self.give_up(format!(
                                    "waiting for a client of the service's pipe failed {wait_failures} times in a row ({error}): the service stops"
                                )));
                            }
                            if let Slot::Waiting(instance) = std::mem::replace(slot, Slot::Empty) {
                                *slot = Slot::Replacing(instance);
                            }
                        }
                    }
                }
                Slot::Connected(_) | Slot::Replacing(_) | Slot::Empty => match self.make() {
                    Made::Instance(next) => {
                        *make_failures = 0;
                        match std::mem::replace(slot, Slot::Waiting(next)) {
                            Slot::Connected(connected) => return Ok(Settled::new(connected)),
                            // The failed instance (or none) goes only now, after its replacement
                            // is in the slot.
                            other => drop(other),
                        }
                    }
                    Made::AllInUse => {
                        if matches!(slot, Slot::Replacing(_)) {
                            // The one narrow case: the failed instance is dropped first (it frees
                            // a place) and the creation is tried again at once.
                            *slot = Slot::Empty;
                        } else {
                            // The name is held by the connected instance and the conversations:
                            // not a failure, not counted, no line in the log.
                            tokio::time::sleep(RETRY_WAIT).await;
                        }
                    }
                    Made::Failed(made) => {
                        *make_failures += 1;
                        if *make_failures >= MAX_MAKE_FAILURES {
                            return Err(self.give_up(format!(
                                "a new instance of the service's pipe could not be made {make_failures} times in a row ({made}): the service stops"
                            )));
                        }
                        tokio::time::sleep(RETRY_WAIT).await;
                    }
                    Made::Unreadable(error) => return Err(error),
                },
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;
    use std::sync::Mutex as StdMutex;
    use std::task::Waker;
    use tokio::io::{AsyncReadExt, AsyncWriteExt, DuplexStream};
    use tokio::sync::Notify;
    use tokio::sync::mpsc::unbounded_channel;

    /// A name that must be in no sentence.
    const NAME: &str = r"\\.\pipe\tenawa-SECRETVALUE";

    /// An instance of the fake pipe: a stream, and the word that a client has connected.
    struct Fake {
        number: usize,
        script: Arc<StdMutex<Script>>,
        stream: DuplexStream,
        connected: Arc<Notify>,
        /// Waiting for a client fails on this instance.
        fails: bool,
    }

    impl Drop for Fake {
        fn drop(&mut self) {
            if let Ok(mut script) = self.script.lock() {
                script.dropped.push(self.number);
            }
        }
    }

    impl AsyncRead for Fake {
        fn poll_read(
            mut self: Pin<&mut Self>,
            cx: &mut Context<'_>,
            buf: &mut ReadBuf<'_>,
        ) -> Poll<io::Result<()>> {
            Pin::new(&mut self.stream).poll_read(cx, buf)
        }
    }

    impl AsyncWrite for Fake {
        fn poll_write(mut self: Pin<&mut Self>, cx: &mut Context<'_>, buf: &[u8]) -> Poll<io::Result<usize>> {
            Pin::new(&mut self.stream).poll_write(cx, buf)
        }
        fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
            Pin::new(&mut self.stream).poll_flush(cx)
        }
        fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
            Pin::new(&mut self.stream).poll_shutdown(cx)
        }
    }

    impl Settle for Fake {
        fn try_settled(&self) -> io::Result<()> {
            Ok(())
        }
        fn poll_progress(&self, _cx: &mut Context<'_>) -> Poll<io::Result<()>> {
            Poll::Ready(Ok(()))
        }
    }

    /// What the fake pipe was asked, and what it answers.
    #[derive(Default)]
    struct Script {
        /// `first` of each instance made, in order.
        created: Vec<bool>,
        /// The `Notify` of each instance made, in order; the other end of its stream.
        made: Vec<(Arc<Notify>, DuplexStream)>,
        /// Instances that do not read back, by number (0 is the first).
        unreadable: Vec<usize>,
        /// The number of the instances that are read back so far.
        read_back: usize,
        /// The name is taken.
        taken: bool,
        /// `create` fails with this for the instances from this number on.
        failing_from: Option<usize>,
        /// The next this many tries to make a later instance say that every instance is in use.
        busy_for: usize,
        /// Every call of `create`, made or not.
        create_calls: usize,
        /// Waiting for a client fails on the instances with these numbers.
        wait_fails: Vec<usize>,
        /// Waiting for a client fails on every instance.
        wait_fails_always: bool,
        /// The numbers of the instances dropped so far, in order.
        dropped: Vec<usize>,
        /// What had been dropped when each instance was made, in order.
        dropped_when_made: Vec<Vec<usize>>,
    }

    struct FakePipe(Arc<StdMutex<Script>>);

    impl Pipe for FakePipe {
        type Instance = Fake;

        fn create(&self, first: bool) -> Result<Fake, CreateError> {
            let mut script = self.0.lock().unwrap();
            script.create_calls += 1;
            if script.taken && first {
                return Err(CreateError::NameTaken);
            }
            if !first && script.busy_for > 0 {
                script.busy_for -= 1;
                return Err(CreateError::AllInUse);
            }
            if script.failing_from.is_some_and(|from| script.created.len() >= from) {
                return Err(CreateError::Other(io::Error::other("no more instances")));
            }
            let number = script.created.len();
            let fails = script.wait_fails_always || script.wait_fails.contains(&number);
            script.created.push(first);
            let dropped = script.dropped.clone();
            script.dropped_when_made.push(dropped);
            let (mine, theirs) = tokio::io::duplex(1024);
            let connected = Arc::new(Notify::new());
            script.made.push((connected.clone(), theirs));
            Ok(Fake { number, script: self.0.clone(), stream: mine, connected, fails })
        }

        fn read_back(&self, _instance: &Fake) -> Result<(), String> {
            let mut script = self.0.lock().unwrap();
            let number = script.read_back;
            script.read_back += 1;
            if script.unreadable.contains(&number) {
                return Err("its access list names somebody besides SYSTEM and this account".to_string());
            }
            Ok(())
        }

        async fn wait_for_a_client(instance: &Fake) -> io::Result<()> {
            if instance.fails {
                return Err(io::Error::other("the pipe is being closed"));
            }
            instance.connected.notified().await;
            Ok(())
        }
    }

    fn start(script: Script) -> (Arc<StdMutex<Script>>, Result<Listener<FakePipe>, StartError>, StopWatch) {
        let script = Arc::new(StdMutex::new(script));
        let (stop, stops) = unbounded_channel();
        let listener = Listener::start(FakePipe(script.clone()), stop);
        (script, listener, StopWatch(stops))
    }

    struct StopWatch(tokio::sync::mpsc::UnboundedReceiver<&'static str>);

    impl StopWatch {
        fn raised(&mut self) -> Vec<&'static str> {
            let mut all = Vec::new();
            while let Ok(name) = self.0.try_recv() {
                all.push(name);
            }
            all
        }
    }

    /// `accept`, with a time limit: a listener that does not do what it should is a failed test,
    /// not one that never ends.
    async fn accepted(listener: &Listener<FakePipe>) -> io::Result<Settled<Fake>> {
        tokio::time::timeout(Duration::from_secs(5), listener.accept())
            .await
            .expect("accept did not come back although a client was connected")
    }

    /// `accept` stays pending for `long`: no error, no instance.
    async fn stays_pending(listener: &Listener<FakePipe>, long: Duration) -> bool {
        tokio::time::timeout(long, listener.accept()).await.is_err()
    }

    fn connect(script: &Arc<StdMutex<Script>>, number: usize) {
        script.lock().unwrap().made[number].0.notify_one();
    }

    #[tokio::test]
    async fn the_first_instance_is_made_first_and_read_back_and_no_other_is_made_before_a_client_comes() {
        let (script, listener, mut stops) = start(Script::default());
        let listener = listener.unwrap();
        assert_eq!(script.lock().unwrap().created, [true]);
        assert_eq!(script.lock().unwrap().read_back, 1);
        assert!(stops.raised().is_empty());
        drop(listener);
    }

    #[tokio::test]
    async fn a_name_that_is_taken_stops_the_start_and_the_sentence_holds_no_name() {
        let (script, listener, _stops) = start(Script { taken: true, ..Script::default() });
        let Err(error) = listener else { panic!("the start went on although the name was taken") };
        assert!(matches!(error, StartError::NameTaken));
        // No other name was tried and nothing was retried: one try, none read back.
        assert_eq!(script.lock().unwrap().created, Vec::<bool>::new());
        assert_eq!(script.lock().unwrap().create_calls, 1);
        assert_eq!(script.lock().unwrap().read_back, 0);
        for sentence in [error.en(), error.ko(), format!("{error:?}")] {
            assert!(!sentence.contains("SECRETVALUE") && !sentence.contains(NAME), "{sentence}");
        }
        // The light cause comes first, the heavy one after it, in both languages.
        let words = error.en();
        assert!(words.contains("is in use already") && words.contains("did not make that pipe"), "{words}");
        assert!(words.contains("still connected to the service that has just stopped"), "{words}");
        assert!(words.contains("delete the file `service-pipe`"), "{words}");
        assert!(words.find("still connected").unwrap() < words.find("delete the file").unwrap(), "{words}");
        let korean = error.ko();
        assert!(korean.contains("방금 멈춘 서비스에 아직 이어져 있는 명령"), "{korean}");
        assert!(
            korean.find("아직 이어져 있는").unwrap() < korean.find("`service-pipe`").unwrap(),
            "{korean}"
        );
    }

    #[tokio::test]
    async fn the_sentence_of_a_pipe_that_was_lost_is_pinned_and_holds_no_name() {
        let error = StartError::PipeLost;
        assert!(error.en().contains("no longer its own") && error.en().contains("answered first"));
        assert!(error.ko().contains("더는 서비스의 것이 아니게") && error.ko().contains("먼저 답했습니다"));
        for sentence in [error.en(), error.ko(), format!("{error:?}")] {
            assert!(!sentence.contains("SECRETVALUE") && !sentence.contains(NAME), "{sentence}");
        }
    }

    #[test]
    fn a_stop_for_the_pipe_is_not_a_clean_end_but_an_error_of_the_service_stays_what_it_is() {
        let lost = || "lost";
        assert_eq!(end_of(Ok(()), true, lost), Err("lost"));
        assert_eq!(end_of(Ok(()), false, lost), Ok(()));
        assert_eq!(end_of(Err("other"), true, lost), Err("other"));
        assert!(is_the_listeners_stop(STOP_NAME) && is_the_listeners_stop(STOP_NAME_UNKEPT));
        assert!(!is_the_listeners_stop("Ctrl+C"));
    }

    #[test]
    fn the_seam_marks_the_stop_of_the_listener_as_the_loss_of_the_pipe_and_no_other_stop() {
        for own in [STOP_NAME, STOP_NAME_UNKEPT] {
            let lost = AtomicBool::new(false);
            assert_eq!(note_stop(own, &lost), own, "the name goes on to the body");
            assert!(lost.load(Ordering::SeqCst), "{own}");
        }
        for signal in ["Ctrl+C", "Ctrl+Break", "logoff", "a stop event of the test"] {
            let lost = AtomicBool::new(false);
            assert_eq!(note_stop(signal, &lost), signal);
            assert!(!lost.load(Ordering::SeqCst), "{signal}");
        }
        // The mark is read when the body is through, and it turns a clean end into a failure.
        let lost = AtomicBool::new(false);
        note_stop(STOP_NAME, &lost);
        assert_eq!(end_of(Ok(()), lost.load(Ordering::SeqCst), || "lost"), Err("lost"));
    }

    #[tokio::test]
    async fn an_instance_on_which_waiting_failed_is_replaced_and_the_new_one_serves_the_next_client() {
        let (script, listener, mut stops) = start(Script { wait_fails: vec![0], ..Script::default() });
        let listener = listener.unwrap();
        // Waiting fails on the first instance (a client came and went): no error goes up, a new
        // instance is made and read back, and it is the one that waits.
        let waited = tokio::time::timeout(Duration::from_millis(50), listener.accept()).await;
        assert!(waited.is_err(), "accept came back although no client is connected");
        assert_eq!(script.lock().unwrap().created, [true, false]);
        assert_eq!(script.lock().unwrap().read_back, 2);
        // The old one is dropped (its other end sees the end), not kept and not reused.
        let mut old = script.lock().unwrap().made.remove(0).1;
        let mut buffer = [0u8; 1];
        let seen = tokio::time::timeout(Duration::from_secs(5), old.read(&mut buffer)).await;
        assert!(seen.is_ok_and(|read| read.is_ok_and(|count| count == 0)), "the old instance was kept");
        // A client that comes to the new one is served, with the next one made behind it.
        connect(&script, 0);
        assert!(accepted(&listener).await.is_ok());
        assert_eq!(script.lock().unwrap().created, [true, false, false]);
        assert!(stops.raised().is_empty());
    }

    #[tokio::test]
    async fn the_replacement_of_an_instance_on_which_waiting_failed_exists_before_that_instance_is_dropped() {
        let (script, listener, mut stops) = start(Script { wait_fails: vec![0], ..Script::default() });
        let listener = listener.unwrap();
        assert!(stays_pending(&listener, Duration::from_millis(50)).await);
        let script = script.lock().unwrap();
        assert_eq!(script.created, [true, false]);
        // When the replacement was made nothing had been dropped: the name was never without an
        // instance that the service made. The failed one went after it.
        assert_eq!(script.dropped_when_made, [Vec::<usize>::new(), Vec::<usize>::new()]);
        assert_eq!(script.dropped, [0]);
        assert!(stops.raised().is_empty());
    }

    #[tokio::test(start_paused = true)]
    async fn only_when_every_instance_is_in_use_is_the_failed_instance_dropped_first_and_the_creation_tried_at_once()
     {
        let (script, listener, mut stops) =
            start(Script { wait_fails: vec![0], busy_for: 1, ..Script::default() });
        let listener = listener.unwrap();
        assert!(stays_pending(&listener, Duration::from_millis(10)).await);
        {
            let script = script.lock().unwrap();
            assert_eq!(script.created, [true, false]);
            // Two tries, no wait between them (the time is stopped: a wait would show), and the
            // failed instance was dropped before the second one.
            assert_eq!(
                script.create_calls, 3,
                "the first, the one that said `in use`, the one that was made"
            );
            assert_eq!(script.dropped_when_made[1], [0]);
        }
        assert!(stops.raised().is_empty());
        // The replacement waits like any other: a client that comes is served.
        connect(&script, 1);
        assert!(accepted(&listener).await.is_ok());
    }

    #[tokio::test(start_paused = true)]
    async fn the_replacement_made_when_every_instance_was_in_use_is_read_back_and_a_name_taken_then_ends_the_service()
     {
        // Instance 1 is the replacement: it does not read back (something else made the name in
        // the moment in which the service held none).
        let (script, listener, mut stops) =
            start(Script { wait_fails: vec![0], busy_for: 1, unreadable: vec![1], ..Script::default() });
        let listener = listener.unwrap();
        let error = accepted(&listener).await.err().expect("an instance that does not read back was offered");
        assert!(error.to_string().contains("does not read back as this account's alone"), "{error}");
        assert_eq!(stops.raised(), [STOP_NAME]);
        assert!(stays_pending(&listener, Duration::from_secs(60)).await);
        assert_eq!(script.lock().unwrap().created, [true, false]);
    }

    #[tokio::test(start_paused = true)]
    async fn when_a_replacement_cannot_be_made_it_is_tried_a_few_times_with_no_error_and_then_the_service_stops()
     {
        let (script, listener, mut stops) =
            start(Script { wait_fails: vec![0], failing_from: Some(1), ..Script::default() });
        let listener = listener.unwrap();
        let error = accepted(&listener).await.err().expect("accept went on without an instance");
        assert!(error.to_string().contains("could not be made 8 times in a row"), "{error}");
        assert!(error.to_string().contains("the service stops"), "{error}");
        assert_eq!(stops.raised(), [STOP_NAME_UNKEPT]);
        {
            let script = script.lock().unwrap();
            // The first, then eight tries, and no more.
            assert_eq!(script.create_calls, 1 + MAX_MAKE_FAILURES);
            // The failed instance held the name all the time: it was not dropped for the tries.
            assert_eq!(script.dropped, Vec::<usize>::new());
        }
        // After the error accept stays pending and tries nothing more.
        assert!(stays_pending(&listener, Duration::from_secs(60)).await);
        assert_eq!(script.lock().unwrap().create_calls, 1 + MAX_MAKE_FAILURES);
    }

    #[tokio::test]
    async fn waiting_that_fails_again_and_again_stops_the_service_after_a_few_instances() {
        // (A listener without the limit would end here at the hundredth instance and not run on.)
        let (script, listener, mut stops) =
            start(Script { wait_fails_always: true, failing_from: Some(100), ..Script::default() });
        let listener = listener.unwrap();
        let error = accepted(&listener).await.err().expect("accept went on");
        assert!(error.to_string().contains("failed 8 times in a row"), "{error}");
        assert_eq!(stops.raised(), [STOP_NAME_UNKEPT]);
        assert_eq!(script.lock().unwrap().created.len(), MAX_WAIT_FAILURES);
        assert!(stays_pending(&listener, Duration::from_millis(50)).await);
        assert_eq!(script.lock().unwrap().created.len(), MAX_WAIT_FAILURES);
    }

    #[tokio::test]
    async fn a_new_instance_after_a_failed_wait_is_read_back_like_any_other() {
        let (script, listener, mut stops) =
            start(Script { wait_fails: vec![0], unreadable: vec![1], ..Script::default() });
        let listener = listener.unwrap();
        let error = accepted(&listener).await.err().expect("an instance that does not read back was offered");
        assert!(error.to_string().contains("does not read back as this account's alone"), "{error}");
        assert_eq!(stops.raised(), [STOP_NAME]);
        assert_eq!(script.lock().unwrap().created, [true, false]);
        assert!(stays_pending(&listener, Duration::from_millis(50)).await);
    }

    #[tokio::test]
    async fn a_first_instance_that_does_not_read_back_refuses_the_start_and_says_why() {
        let (script, listener, _stops) = start(Script { unreadable: vec![0], ..Script::default() });
        let Err(error) = listener else {
            panic!("the start went on with an instance that does not read back")
        };
        let StartError::NotTheAccountsAlone(why) = &error else { panic!("{error:?}") };
        assert!(why.contains("SYSTEM and this account"), "{why}");
        assert!(error.en().contains("does not read back as this account's alone"), "{}", error.en());
        assert!(error.ko().contains("이 계정 하나의 것으로 읽히지 않아"), "{}", error.ko());
        assert_eq!(script.lock().unwrap().created, [true]);
    }

    #[tokio::test]
    async fn another_failure_to_make_the_first_instance_is_said_as_the_system_said_it() {
        let (_script, listener, _stops) = start(Script { failing_from: Some(0), ..Script::default() });
        let Err(error) = listener else { panic!("started") };
        assert!(matches!(error, StartError::Os(_)));
        assert!(error.en().contains("could not be made") && error.en().contains("no more instances"));
    }

    #[tokio::test]
    async fn a_client_that_connects_gets_the_next_instance_ready_before_accept_returns() {
        let (script, listener, _stops) = start(Script::default());
        let listener = listener.unwrap();
        connect(&script, 0);
        let mut first = accepted(&listener).await.unwrap();
        // The next one is made, second, not first, and read back.
        assert_eq!(script.lock().unwrap().created, [true, false]);
        assert_eq!(script.lock().unwrap().read_back, 2);
        // The instance handed over is the one the client connected to: bytes go through it.
        let mut theirs = script.lock().unwrap().made.remove(0).1;
        theirs.write_all(b"call\n").await.unwrap();
        let mut got = [0u8; 5];
        first.read_exact(&mut got).await.unwrap();
        assert_eq!(&got, b"call\n");
        // And so on, one instance behind the clients.
        connect(&script, 0);
        let _second = accepted(&listener).await.unwrap();
        assert_eq!(script.lock().unwrap().created, [true, false, false]);
    }

    #[tokio::test]
    async fn a_wait_that_is_dropped_leaves_the_instance_waiting_and_a_client_that_came_meanwhile_is_not_lost()
    {
        let (script, listener, _stops) = start(Script::default());
        let listener = listener.unwrap();
        // The body drops the wait whenever another of its branches wins.
        for _ in 0..3 {
            let waited = tokio::time::timeout(Duration::from_millis(20), listener.accept()).await;
            assert!(waited.is_err());
        }
        assert_eq!(script.lock().unwrap().created, [true], "a dropped wait made or lost an instance");
        // A client that connected between two waits is found by the next one.
        connect(&script, 0);
        let handed = tokio::time::timeout(Duration::from_secs(5), listener.accept()).await;
        assert!(handed.is_ok_and(|result| result.is_ok()));
    }

    #[tokio::test]
    async fn a_later_instance_that_does_not_read_back_stops_the_service_with_a_sentence_and_offers_nothing_more()
     {
        let (script, listener, mut stops) = start(Script { unreadable: vec![1], ..Script::default() });
        let listener = listener.unwrap();
        connect(&script, 0);
        let error = accepted(&listener).await.err().expect("an instance that does not read back was offered");
        assert!(error.to_string().contains("does not read back as this account's alone"), "{error}");
        assert!(error.to_string().contains("the service stops"), "{error}");
        assert_eq!(stops.raised(), [STOP_NAME]);
        // Nothing more is offered: the wait never ends (the stop event wins the body's wait).
        assert!(stays_pending(&listener, Duration::from_millis(50)).await, "an instance was offered");
        assert_eq!(script.lock().unwrap().created, [true, false], "another instance was made");
    }

    #[tokio::test(start_paused = true)]
    async fn a_client_is_not_handed_over_while_its_successor_does_not_exist_and_is_when_it_does() {
        // Every instance is in use: not a failure. The connected one stays in the slot, nothing
        // goes up as an error, nothing is counted (an hour is far over any bound), and the stop
        // event is not raised.
        let (script, listener, mut stops) = start(Script { busy_for: usize::MAX, ..Script::default() });
        let listener = listener.unwrap();
        connect(&script, 0);
        assert!(stays_pending(&listener, Duration::from_secs(3600)).await, "the client was handed over");
        assert!(script.lock().unwrap().create_calls > MAX_MAKE_FAILURES + 1, "the tries were not repeated");
        assert!(stops.raised().is_empty());
        assert_eq!(script.lock().unwrap().created, [true]);
        // A place is free: the next try makes the successor, and the same client is handed over
        // (the waits that were dropped left the connected instance where it was).
        script.lock().unwrap().busy_for = 0;
        let mut handed = accepted(&listener).await.unwrap();
        assert_eq!(script.lock().unwrap().created, [true, false]);
        let mut theirs = script.lock().unwrap().made.remove(0).1;
        theirs.write_all(b"call\n").await.unwrap();
        let mut got = [0u8; 5];
        handed.read_exact(&mut got).await.unwrap();
        assert_eq!(&got, b"call\n");
        assert!(stops.raised().is_empty());
    }

    #[tokio::test(start_paused = true)]
    async fn a_successor_that_cannot_be_made_for_another_reason_is_tried_a_few_times_and_then_the_service_stops()
     {
        let (script, listener, mut stops) = start(Script { failing_from: Some(1), ..Script::default() });
        let listener = listener.unwrap();
        connect(&script, 0);
        let error = accepted(&listener).await.err().expect("the client was handed over without a successor");
        assert!(error.to_string().contains("could not be made 8 times in a row"), "{error}");
        assert_eq!(stops.raised(), [STOP_NAME_UNKEPT]);
        // The first, then eight tries, and no more; and nothing was handed over.
        assert_eq!(script.lock().unwrap().create_calls, 1 + MAX_MAKE_FAILURES);
        assert!(stays_pending(&listener, Duration::from_secs(60)).await);
        assert_eq!(script.lock().unwrap().create_calls, 1 + MAX_MAKE_FAILURES);
    }

    #[tokio::test(start_paused = true)]
    async fn the_count_of_failed_tries_is_not_lost_when_the_body_drops_the_wait() {
        let (script, listener, mut stops) = start(Script { failing_from: Some(1), ..Script::default() });
        let listener = listener.unwrap();
        connect(&script, 0);
        // The body drops `accept` whenever another of its branches wins: here in the middle of the
        // wait between two tries. The tries add up all the same.
        let mut gave_up = false;
        for _ in 0..(2 * MAX_MAKE_FAILURES) {
            match tokio::time::timeout(RETRY_WAIT / 2, listener.accept()).await {
                Err(_) => {}
                Ok(Err(_)) => {
                    gave_up = true;
                    break;
                }
                Ok(Ok(_)) => panic!("a client was handed over without a successor"),
            }
        }
        assert!(gave_up, "the count started again with every call");
        assert_eq!(stops.raised(), [STOP_NAME_UNKEPT]);
        assert_eq!(script.lock().unwrap().create_calls, 1 + MAX_MAKE_FAILURES);
    }

    #[tokio::test(start_paused = true)]
    async fn an_instance_that_does_not_read_back_while_a_client_waits_for_its_successor_stops_the_service() {
        let (script, listener, mut stops) =
            start(Script { busy_for: 3, unreadable: vec![1], ..Script::default() });
        let listener = listener.unwrap();
        connect(&script, 0);
        let error = accepted(&listener).await.err().expect("an instance that does not read back was offered");
        assert!(error.to_string().contains("does not read back"), "{error}");
        assert_eq!(stops.raised(), [STOP_NAME]);
    }

    #[tokio::test]
    async fn waits_that_failed_with_a_good_one_between_them_do_not_add_up_to_the_limit() {
        // Seven failed waits, one that went well, seven more: 14 in all, but never more than seven
        // in a row.
        let mut wait_fails: Vec<usize> = (0..7).collect();
        wait_fails.extend(8..15);
        let (script, listener, mut stops) = start(Script { wait_fails, ..Script::default() });
        let listener = listener.unwrap();
        // The seven failures are passed (seven replacements), the eighth instance waits.
        assert!(stays_pending(&listener, Duration::from_millis(50)).await);
        assert_eq!(script.lock().unwrap().created.len(), 8);
        connect(&script, 7);
        assert!(accepted(&listener).await.is_ok());
        // The next seven failures are passed too: the count started again at the good one.
        assert!(stays_pending(&listener, Duration::from_millis(50)).await);
        assert_eq!(script.lock().unwrap().created.len(), 16);
        assert!(stops.raised().is_empty(), "the failed waits were added up across a good one");
    }

    #[tokio::test(start_paused = true)]
    async fn failed_tries_to_make_the_next_instance_are_not_counted_with_those_after_a_success() {
        let (script, listener, mut stops) = start(Script { failing_from: Some(1), ..Script::default() });
        let listener = listener.unwrap();
        // Five failed tries (the wait is dropped in the middle of the sixth), then it can be made.
        connect(&script, 0);
        assert!(stays_pending(&listener, RETRY_WAIT * 5 - RETRY_WAIT / 2).await);
        assert_eq!(script.lock().unwrap().create_calls, 1 + 5);
        script.lock().unwrap().failing_from = None;
        assert!(accepted(&listener).await.is_ok());
        // Five failed tries again: ten in all, but not ten in a row.
        script.lock().unwrap().failing_from = Some(2);
        connect(&script, 1);
        assert!(stays_pending(&listener, RETRY_WAIT * 5 - RETRY_WAIT / 2).await);
        script.lock().unwrap().failing_from = None;
        assert!(accepted(&listener).await.is_ok());
        assert!(stops.raised().is_empty(), "the failed tries were added up across a success");
    }

    /// A stream that takes a write the way a pipe does: the bytes are accepted at once, and the
    /// system holds the write until the other end is through with it (`finish`).
    #[derive(Clone, Default)]
    struct Slow(Arc<StdMutex<Wire>>);

    #[derive(Default)]
    struct Wire {
        /// What the stream accepted, in order.
        accepted: Vec<u8>,
        /// A write is still being carried out.
        in_flight: bool,
        /// How the write that was carried out ended, when it failed (said once).
        failed: Option<io::ErrorKind>,
        waker: Option<Waker>,
    }

    impl Slow {
        fn finish(&self, failed: Option<io::ErrorKind>) {
            let mut wire = self.0.lock().unwrap();
            wire.in_flight = false;
            wire.failed = failed;
            if let Some(waker) = wire.waker.take() {
                waker.wake();
            }
        }

        fn accepted(&self) -> Vec<u8> {
            self.0.lock().unwrap().accepted.clone()
        }
    }

    impl AsyncRead for Slow {
        fn poll_read(
            self: Pin<&mut Self>,
            _cx: &mut Context<'_>,
            _buf: &mut ReadBuf<'_>,
        ) -> Poll<io::Result<()>> {
            Poll::Ready(Ok(()))
        }
    }

    impl AsyncWrite for Slow {
        fn poll_write(self: Pin<&mut Self>, cx: &mut Context<'_>, buf: &[u8]) -> Poll<io::Result<usize>> {
            let mut wire = self.0.lock().unwrap();
            if wire.in_flight {
                // As the real one: a write is refused (and waited for) while one is carried out.
                wire.waker = Some(cx.waker().clone());
                return Poll::Pending;
            }
            wire.accepted.extend_from_slice(buf);
            wire.in_flight = !buf.is_empty();
            Poll::Ready(Ok(buf.len()))
        }
        fn poll_flush(self: Pin<&mut Self>, _cx: &mut Context<'_>) -> Poll<io::Result<()>> {
            Poll::Ready(Ok(()))
        }
        fn poll_shutdown(self: Pin<&mut Self>, _cx: &mut Context<'_>) -> Poll<io::Result<()>> {
            Poll::Ready(Ok(()))
        }
    }

    impl Settle for Slow {
        fn try_settled(&self) -> io::Result<()> {
            let mut wire = self.0.lock().unwrap();
            if wire.in_flight {
                return Err(io::ErrorKind::WouldBlock.into());
            }
            match wire.failed.take() {
                Some(kind) => Err(kind.into()),
                None => Ok(()),
            }
        }
        fn poll_progress(&self, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
            let mut wire = self.0.lock().unwrap();
            if wire.in_flight {
                wire.waker = Some(cx.waker().clone());
                return Poll::Pending;
            }
            Poll::Ready(Ok(()))
        }
    }

    #[tokio::test(start_paused = true)]
    async fn a_write_is_reported_done_only_when_the_system_has_taken_the_bytes() {
        let wire = Slow::default();
        let mut stream = Settled::new(wire.clone());
        let writing = tokio::spawn(async move {
            stream.write_all(b"an answer\n").await.unwrap();
            stream
        });
        // The wrapped stream accepted the bytes at once, and the write is not reported for as long
        // as the system holds it.
        tokio::time::sleep(Duration::from_secs(1)).await;
        assert_eq!(wire.accepted(), b"an answer\n");
        assert!(!writing.is_finished(), "the write was reported done while the system held it");
        wire.finish(None);
        let stream = tokio::time::timeout(Duration::from_secs(5), writing).await.unwrap().unwrap();
        assert!(stream.get_ref().0.lock().unwrap().accepted.ends_with(b"\n"));
    }

    #[tokio::test(start_paused = true)]
    async fn a_write_that_the_system_could_not_carry_out_is_an_error_of_that_write() {
        let wire = Slow::default();
        let mut stream = Settled::new(wire.clone());
        let writing = tokio::spawn(async move { stream.write_all(b"an answer\n").await });
        tokio::time::sleep(Duration::from_secs(1)).await;
        assert!(!writing.is_finished());
        wire.finish(Some(io::ErrorKind::BrokenPipe));
        let ended = tokio::time::timeout(Duration::from_secs(5), writing).await.unwrap().unwrap();
        assert_eq!(ended.unwrap_err().kind(), io::ErrorKind::BrokenPipe);
    }

    #[tokio::test(start_paused = true)]
    async fn a_write_that_is_dropped_while_it_settles_is_finished_before_the_next_one_is_made() {
        let wire = Slow::default();
        let mut stream = Settled::new(wire.clone());
        // The first write is dropped before the system is through with it.
        let dropped = tokio::time::timeout(Duration::from_millis(10), stream.write_all(b"one")).await;
        assert!(dropped.is_err());
        // The next call waits for it, writes its own bytes, and is reported when those are taken.
        let writing = tokio::spawn(async move {
            stream.write_all(b"two!").await.unwrap();
        });
        tokio::time::sleep(Duration::from_secs(1)).await;
        assert_eq!(wire.accepted(), b"one", "the next write went on while the first was held");
        wire.finish(None);
        tokio::time::sleep(Duration::from_secs(1)).await;
        assert_eq!(wire.accepted(), b"onetwo!");
        assert!(!writing.is_finished(), "the second write was reported done while the system held it");
        wire.finish(None);
        tokio::time::timeout(Duration::from_secs(5), writing).await.unwrap().unwrap();
    }

    #[tokio::test(start_paused = true)]
    async fn a_flush_after_a_write_that_was_dropped_waits_until_the_system_is_through_with_it() {
        let wire = Slow::default();
        let mut stream = Settled::new(wire.clone());
        let dropped = tokio::time::timeout(Duration::from_millis(10), stream.write_all(b"one")).await;
        assert!(dropped.is_err());
        let flushing = tokio::spawn(async move {
            stream.flush().await.unwrap();
        });
        tokio::time::sleep(Duration::from_secs(1)).await;
        assert!(!flushing.is_finished(), "the flush came back while the system held a write");
        wire.finish(None);
        tokio::time::timeout(Duration::from_secs(5), flushing).await.unwrap().unwrap();
    }

    #[tokio::test(start_paused = true)]
    async fn nothing_to_write_is_not_a_write_to_wait_for_and_reading_goes_through() {
        let wire = Slow::default();
        let mut stream = Settled::new(wire.clone());
        stream.write_all(b"").await.unwrap();
        stream.flush().await.unwrap();
        let mut got = Vec::new();
        stream.read_to_end(&mut got).await.unwrap();
        assert!(got.is_empty() && wire.accepted().is_empty());
    }
}
