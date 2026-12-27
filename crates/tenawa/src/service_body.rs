//! The body of the background service (`tenawa serve`), the same on every operating system.
//!
//! One service runs per data folder. It owns the store and the one
//! dispatcher, listens on the inside channel and runs the background jobs.
//!
//! In order, [`serve`]:
//!
//! 1. opens the store (the data folder is made owner-only);
//! 2. takes the service lock of the data folder: a second service for the
//!    same folder refuses to start;
//! 3. puts everything together ([`crate::assemble`]);
//! 4. runs the first engine round: with `engine_start: self` a stopped
//!    engine is started before anything is served; with `external` nothing
//!    is started, tools answer `engine_down` until the engine appears and
//!    work again by themselves once it does (every call connects anew);
//! 5. listens on the inside channel (what the operating system's [`Seam`]
//!    gives: an owner-only Unix socket in the data folder, never a network
//!    port) and runs the jobs;
//! 6. when the seam's signals say stop (on Unix SIGTERM, SIGINT or SIGHUP)
//!    stops listening, lets the calls in flight and the jobs finish, and
//!    removes the endpoint.
//!
//! Steps 3 to 6 are done for the place this computer has among the
//! computers: its name, and whether it is the main computer or joined to
//! one. When that changes while the service runs (`tenawa join`,
//! `tenawa leave`, another `host` in the settings), the service finishes
//! what is in flight and puts itself together anew for the new place,
//! within about a second and without the process ending. Nothing in the
//! running parts ever has to change its role. A call that is under way at
//! that moment runs to its end on what it started with and gets its
//! answer (for as long as a call may take at all); new calls go to the
//! service as it is put together next. On the main computer the hub of the
//! joined computers is kept across the change, with every call that is
//! under way on a joined computer.
//!
//! The service never stops or restarts an engine.
//!
//! What differs between operating systems is the [`Seam`] and nothing else:
//! the listener and the connections it accepts, the signals that say stop,
//! the making of the lock file, the cleaning up of the endpoint, and the words
//! that name the endpoint in the log. Everything the service brings up is
//! here, so that a test can run the real body over a listener it hands in.

use crate::assemble::{Inputs, JoinedTo, Link, LocalInputs, assemble, assemble_local, longest_call};
use crate::channel::{Ending, Op, Ops, answer_line, refusal};
use crate::health::Health;
use crate::job::{Job, Shutdown, finish_calls};
use crate::meeting::Meeting;
use crate::pipe_listener::StartError;
use crate::process::{IntegrityRefusal, Process, ServiceMay, may_serve};
use crate::profile::Profile;
use crate::upkeep::Log;
use serde_json::Value;
use std::fs::{File, TryLockError};
use std::future::Future;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;
use tenawa_agents::{AgentSet, USER_DIR_NAME};
use tenawa_alerts::{HttpWebhookSender, SenderError, Senders};
use tenawa_core::names::Dirs;
use tenawa_engine::{Engine, EngineConfig, EngineStart, SocketEngine};
use tenawa_link::{HttpsTransport, Hub, Packet, Transport, TransportError};
use tenawa_store::{Role, Secret, Store, StoreError};
use tenawa_tools::{SystemClock, ToolSetError};
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncWrite, AsyncWriteExt, BufReader, Lines};
use tokio::task::{JoinHandle, JoinSet};

/// The service lock's file name inside the data folder.
pub const LOCK_FILE: &str = "service.lock";

/// How long calls in flight, and then the jobs, get to finish on shutdown.
const SHUTDOWN_GRACE: Duration = Duration::from_secs(5);

/// How often the service looks whether this computer's place among the
/// computers changed.
const PLACE_CHECK_EVERY: Duration = Duration::from_secs(1);

/// How long a connection that was accepted before the service stopped or
/// started over still gets to bring the request it was about to send, so
/// that the request is refused in words and not met with a closed
/// connection. Far below [`SHUTDOWN_GRACE`], so that a connection that sends
/// nothing holds nothing up.
const LATE_REQUEST_WAIT: Duration = Duration::from_millis(500);

/// How long to wait after the listener failed before trying again.
const ACCEPT_RETRY: Duration = Duration::from_millis(200);

/// Why the service did not start.
#[derive(Debug, thiserror::Error)]
pub enum ServeError {
    /// Neither an override nor a home folder says where the folders are.
    #[error("tenawa cannot tell where its folders are: HOME is not set")]
    NoFolders,
    /// Nothing says where the engine's socket would be.
    #[error("tenawa cannot tell where the engine's socket would be")]
    NoEngineLocation,
    /// Another service holds the lock of this data folder.
    #[error("a tenawa service is already running for {}", .0.display())]
    AlreadyRunning(PathBuf),
    /// The service serves only this computer, and the place record says this
    /// computer is joined to a main computer.
    #[error(
        "this computer is recorded as joined to a main computer, and this service serves only this computer: it does not serve a computer that is joined. Take the join out of the settings (`role` and `main_address` in settings.toml) and the join key file (`join-key`), then start the service again"
    )]
    JoinedPlace,
    /// The process runs at an integrity level the service does not run at (Windows, decision
    /// 0102). Nothing was made.
    #[error("{}", .0.words().en)]
    Integrity(IntegrityRefusal),
    /// The service's pipe could not be made, or was not the account's alone (Windows, decision
    /// 0103).
    #[error("{}", .0.en())]
    Pipe(StartError),
    #[error("{0}")]
    Store(#[from] StoreError),
    #[error("{0}")]
    Tools(#[from] ToolSetError),
    #[error("{0}")]
    Senders(#[from] SenderError),
    #[error("{}: {source}", .path.display())]
    Io { path: PathBuf, source: io::Error },
}

/// What the service takes from the operating system it runs on: the one
/// thing that differs between them (see the module documentation).
pub trait Seam: Send + Sync {
    /// One accepted connection: bytes read and written asynchronously.
    type Stream: AsyncRead + AsyncWrite + Unpin + Send + 'static;
    /// The inside channel's listener. It is kept across a change of place
    /// (the service is put together anew, the channel stays open).
    type Listener: Send;
    /// The signals that say stop.
    type Signals: Send;

    /// Make (or open) the lock file at `path`, for writing, without cutting
    /// it. The caller takes the lock on it. Made so that only the account
    /// that runs the service can use it.
    fn create_lock_file(&self, path: &Path) -> io::Result<File>;
    /// Start watching for the signals that say stop.
    fn signals(&self) -> io::Result<Self::Signals>;
    /// The name of the next stop signal that arrives.
    fn next_signal(signals: &mut Self::Signals) -> impl Future<Output = &'static str> + Send;
    /// Start listening on the inside channel of the service whose data
    /// folder is `data`. The caller holds the service lock, so whatever is
    /// there already was left behind by a service that died.
    fn listen(&self, data: &Path) -> Result<Self::Listener, ServeError>;
    /// The next connection of the inside channel.
    fn accept(listener: &Self::Listener) -> impl Future<Output = io::Result<Self::Stream>> + Send;
    /// The words that name the endpoint in the log's "service ready" line.
    fn endpoint(&self, data: &Path) -> String;
    /// Clean up the endpoint when the service ends (on Unix: remove the
    /// socket file). Said nothing about when there is nothing to clean.
    fn remove_endpoint(&self, data: &Path);
    /// The operations of the inside channel that come with the way the service was started, beside the
    /// ones of its shape: none, except the stop request of a service that has no window (Windows,
    /// [`crate::ops::stop_ops`]).
    fn own_ops(&self) -> Vec<Op> {
        Vec::new()
    }
}

impl ServeError {
    /// The sentence in Korean, for the refusals that have one (the others are said as the
    /// system or the store said them).
    pub fn ko(&self) -> Option<String> {
        match self {
            ServeError::Integrity(refusal) => Some(refusal.words().ko.to_string()),
            ServeError::Pipe(error) => Some(error.ko()),
            _ => None,
        }
    }
}

/// The first step of a service on Windows, before anything is made: the integrity rule of
/// decision 0102 ([`may_serve`]). Anywhere else the process reads no level and the rule says run.
pub fn check_integrity(process: &Process) -> Result<(), ServeError> {
    match may_serve(&process.integrity) {
        ServiceMay::Run => Ok(()),
        ServiceMay::NotRun(refusal) => Err(ServeError::Integrity(refusal)),
    }
}

/// [`serve`] for a service that has to pass the integrity rule first: the steps in their order,
/// each refusing before anything after it is touched. (i) the integrity rule, (ii) the store, the
/// place (a record that says this computer is joined is refused under a profile that serves only
/// this computer) and the lock, then the body. Nothing is made, listened on or read from the
/// seam when the rule says no.
pub async fn serve_after_the_integrity_rule<S: Seam>(
    process: &Process,
    log: Log,
    seam: &S,
    profile: Profile,
) -> Result<(), ServeError> {
    check_integrity(process)?;
    serve(process, log, seam, profile).await
}

/// This computer's place among the computers, as the settings and the
/// data folder say it: its name, and whether it is joined to a main
/// computer (and how that one is reached). The service is put together for
/// one place; when the place changes (the computer joined, left, or was
/// given another name) it is put together anew, without the process
/// ending.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Place {
    host: String,
    /// On a joined computer: the main address and the file of extra
    /// certificate authorities.
    joined: Option<(Option<String>, Option<PathBuf>)>,
    /// Whether the join key is there.
    has_key: bool,
}

impl Place {
    /// The place right now. `None` when the settings cannot be read: then
    /// nothing is known to have changed.
    fn read(store: &Store, process: &Process) -> Option<Place> {
        let settings = store.settings().ok()?;
        let host = settings.host.clone().unwrap_or_else(|| process.short_host());
        let joined = (settings.role == Some(Role::Member))
            .then(|| (settings.main_address.clone(), settings.main_ca_file.clone()));
        // The key matters to a joined computer only: keeping it must not
        // look like a change of place before the settings say "joined".
        let has_key = joined.is_some() && store.join_key().ok()?.is_some();
        Some(Place { host, joined, has_key })
    }

    /// The place of a computer whose settings cannot be read: its own name,
    /// joined to nobody.
    fn alone(process: &Process) -> Place {
        Place { host: process.short_host(), joined: None, has_key: false }
    }
}

/// A line that leads nowhere: for a computer whose settings say it is
/// joined but which lacks what a line needs. Everything that needs the
/// main computer is `main_unreachable`; its own sessions work.
struct NoLine;

impl Transport for NoLine {
    fn carry(
        &self,
        _packet: Packet,
        _limit: Duration,
    ) -> tenawa_tools::BoxFuture<'_, Result<Value, TransportError>> {
        Box::pin(async { Err(TransportError::Unreachable) })
    }
}

/// How a joined computer reaches its main computer. What is missing or
/// wrong is said in the log; the service still runs, joined to a main
/// computer it cannot reach.
fn joined_to(place: &Place, store: &Store, log: &Log) -> Option<JoinedTo> {
    let (address, authorities) = place.joined.as_ref()?;
    let nowhere = |why: String| {
        log.line(&format!(
            "this computer is joined to a main computer but cannot reach it: {why}. `tenawa leave`, then join again"
        ));
        Some(JoinedTo { transport: Arc::new(NoLine), key: Secret::new(String::new()) })
    };
    let Some(address) = address else { return nowhere("the settings name no main address".to_string()) };
    let key = match store.join_key() {
        Ok(Some(key)) => key,
        Ok(None) => return nowhere("its join key is missing".to_string()),
        Err(error) => return nowhere(format!("its join key cannot be read ({error})")),
    };
    match HttpsTransport::new(address, authorities.as_deref()) {
        Ok(transport) => Some(JoinedTo { transport: Arc::new(transport), key }),
        Err(error) => nowhere(error.message),
    }
}

/// What outlives a change of place.
struct Kept<L> {
    /// The inside channel: it stays open, so a command that arrives while
    /// the service is put together anew waits a moment and is answered by
    /// the new one. (It is opened after the first engine round, see
    /// `serve_as`.)
    listener: Option<L>,
    /// The main computer's hub: the joined computers and the calls that
    /// are under way with them.
    hub: Option<Hub>,
    /// Where the alerts of `channel` targets meet the bridges that wait for
    /// them: a bridge's wait does not end when the service is put together
    /// anew.
    meeting: Option<Arc<Meeting>>,
}

/// What one time of serving is given to look at: the process, the folders, the store and the
/// log.
#[derive(Clone, Copy)]
struct Context<'a> {
    process: &'a Process,
    dirs: &'a Dirs,
    store: &'a Store,
    log: &'a Log,
    profile: Profile,
}

/// How one time of serving ended.
enum Ended {
    /// A signal told the service to stop.
    Stopped,
    /// This computer's place among the computers changed.
    Changed,
}

/// Run the service until it is told to stop. See the module documentation.
pub async fn serve<S: Seam>(
    process: &Process,
    log: Log,
    seam: &S,
    profile: Profile,
) -> Result<(), ServeError> {
    let dirs = process.dirs().ok_or(ServeError::NoFolders)?;
    let store = Store::open(&dirs)?;
    let _lock = take_lock(seam, &dirs.data)?;
    let mut signals =
        seam.signals().map_err(|source| ServeError::Io { path: PathBuf::from("signals"), source })?;
    let mut kept = Kept { listener: None, hub: None, meeting: None };
    let ended = loop {
        let place = Place::read(&store, process).unwrap_or_else(|| Place::alone(process));
        match serve_as(
            seam,
            &Context { process, dirs: &dirs, store: &store, log: &log, profile },
            &mut signals,
            &place,
            &mut kept,
        )
        .await
        {
            Ok(Ended::Stopped) => break Ok(()),
            Ok(Ended::Changed) => log.line(
                "this computer's place among the computers changed (joined, left or renamed): starting over",
            ),
            Err(error) => break Err(error),
        }
    };
    drop(kept);
    seam.remove_endpoint(&dirs.data);
    log.line("service stopped");
    ended
}

/// Serve as the computer `place` says this is, until a signal arrives or
/// the place changes.
async fn serve_as<S: Seam>(
    seam: &S,
    context: &Context<'_>,
    signals: &mut S::Signals,
    place: &Place,
    kept: &mut Kept<S::Listener>,
) -> Result<Ended, ServeError> {
    let Context { process, profile, .. } = *context;
    // A service that serves only this computer does not serve one that is joined to another.
    if place.joined.is_some() && !profile.serves_a_joined_computer() {
        return Err(ServeError::JoinedPlace);
    }
    // What the service itself would do about a stopped engine is decided per
    // round from the settings; the configuration only says where and how.
    let engine_config = engine_configuration(process).ok_or(ServeError::NoEngineLocation)?;
    // The one place that makes the engine handle (the shape may put a fence around it).
    let engine: Arc<dyn Engine> = Arc::new(SocketEngine::new(engine_config.socket.clone()));
    run_as(seam, context, signals, place, kept, engine, engine_config).await
}

/// Where the engine is and how it is started, for this process. On Unix the engine gets what the
/// login shell gives it, so only the variables that locate it are read ([`EngineConfig::from_env`]).
/// Windows has no login shell: the engine is given the whole environment of this process, less what
/// is tenawa's own and a terminal's ([`EngineConfig::for_windows`]), which is why that
/// constructor is handed the whole of it here, by the one place that holds it.
fn engine_configuration(process: &Process) -> Option<EngineConfig> {
    #[cfg(windows)]
    {
        let whole = process.env.iter().cloned().collect();
        Some(EngineConfig::for_windows(&whole, EngineStart::External))
    }
    #[cfg(not(windows))]
    {
        EngineConfig::from_env(process.engine_lookup(), EngineStart::External)
    }
}

/// What [`serve_as`] does once it has the engine: put the service together for `place` as the
/// shape says, start its jobs, listen and serve until a stop event arrives or the place changes.
/// (A test hands in an engine of its own here.)
async fn run_as<S: Seam>(
    seam: &S,
    context: &Context<'_>,
    signals: &mut S::Signals,
    place: &Place,
    kept: &mut Kept<S::Listener>,
    engine: Arc<dyn Engine>,
    engine_config: EngineConfig,
) -> Result<Ended, ServeError> {
    let Context { process, dirs, store, log, profile } = *context;
    let host = place.host.clone();
    // Read again for the next call whenever a definition file changed.
    let agents = AgentSet::follow(dirs.config.join(USER_DIR_NAME));
    for skipped in agents.current().rejected() {
        log.line(&format!("skipped agent definition {}: {}", skipped.path.display(), skipped.reason));
    }

    let (trigger, shutdown) = Shutdown::new();
    let (assembly, meeting) = match profile {
        Profile::Full => {
            let senders = Senders::real(engine.clone(), host.clone())?;
            let meeting = kept
                .meeting
                .get_or_insert_with(|| Arc::new(Meeting::new(engine_config.socket.clone())))
                .clone();
            let assembly = assemble(
                Inputs {
                    engine,
                    engine_config,
                    store: store.clone(),
                    agents,
                    host,
                    home: process.home(),
                    senders,
                    meeting: meeting.clone(),
                    joined: joined_to(place, store, log),
                    hub: kept.hub.take(),
                    clock: Arc::new(SystemClock),
                    pid: process.pid,
                    log: log.clone(),
                },
                &shutdown,
            )?;
            let assembly = crate::remote::attach(assembly, &shutdown, log);
            kept.hub = match &assembly.link {
                Link::Main(hub) => Some(hub.clone()),
                // (Never here: the full service is the main computer or a joined one.)
                Link::Member(_) | Link::Alone(_) => None,
            };
            (assembly, Some(meeting))
        }
        // Serves only this computer: no meeting, no joined line, and nothing of the line is
        // kept across a change of place. The outside entrance is attached, and takes no
        // request to join (decision 0118).
        Profile::Local => {
            let assembly = assemble_local(
                LocalInputs {
                    engine,
                    engine_config,
                    store: store.clone(),
                    agents,
                    host,
                    home: process.home(),
                    webhook: Arc::new(HttpWebhookSender::new()?),
                    clock: Arc::new(SystemClock),
                    pid: process.pid,
                    log: log.clone(),
                },
                &shutdown,
            )?;
            (crate::remote::attach(assembly, &shutdown, log), None)
        }
    };

    assembly.upkeep.engine_round().await;

    // Nothing is served before the first engine round is through.
    let listener: &S::Listener = match &mut kept.listener {
        Some(listener) => listener,
        listener @ None => listener.insert(seam.listen(&dirs.data)?),
    };
    let role = match (profile, place.joined.is_some()) {
        (Profile::Local, _) => "this computer only",
        (Profile::Full, true) => "joined to a main computer",
        (Profile::Full, false) => "main computer",
    };
    log.line(&format!(
        "service ready (pid {}) as `{}` ({role}), listening on {}",
        process.pid,
        place.host,
        seam.endpoint(&dirs.data)
    ));

    let jobs = start_jobs(assembly.jobs, &shutdown, &assembly.health, log);
    let ops = Arc::new(Ops::new(assembly.ops.into_iter().chain(seam.own_ops())));
    let mut connections = JoinSet::new();
    let mut look = tokio::time::interval(PLACE_CHECK_EVERY);
    let ended = loop {
        tokio::select! {
            accepted = S::accept(listener) => match accepted {
                Ok(stream) => {
                    connections.spawn(converse(stream, ops.clone(), shutdown.clone()));
                }
                Err(error) => {
                    log.line(&format!("the inside channel could not take a connection: {error}"));
                    tokio::time::sleep(ACCEPT_RETRY).await;
                }
            },
            Some(_) = connections.join_next(), if !connections.is_empty() => {}
            name = S::next_signal(signals) => {
                log.line(&format!("{name} received, shutting down"));
                break Ended::Stopped;
            }
            _ = look.tick() => {
                if Place::read(store, process).is_some_and(|now| now != *place) {
                    break Ended::Changed;
                }
            }
        }
    };

    match ended {
        Ended::Stopped => {
            // The waits of the bridges end at once: a stop is not held up for them.
            if let Some(meeting) = &meeting {
                meeting.close();
            }
            trigger.raise();
            finish_calls(connections, SHUTDOWN_GRACE, None).await;
        }
        // The service goes on: calls that are under way finish and answer
        // on what they started with, however long a call may take, while
        // new calls already go to the service as it is put together next.
        Ended::Changed => {
            trigger.raise_to_start_over();
            tokio::spawn(finish_calls(connections, longest_call(), Some(log.clone())));
        }
    }
    for (name, mut job) in jobs {
        if tokio::time::timeout(SHUTDOWN_GRACE, &mut job).await.is_err() {
            log.line(&format!("the `{name}` job did not end in time and was dropped"));
            job.abort();
        }
    }
    Ok(ended)
}

/// Start the background jobs, each on its own task.
///
/// A job is to last until the service shuts down. One whose work is over
/// before that (it returned, or it broke) is said in the log and kept as a
/// problem for `tenawa status`: what it looked after (the alerts, the line
/// to the other computers, the engine) is not looked after any more.
fn start_jobs(
    jobs: Vec<Job>,
    shutdown: &Shutdown,
    health: &Arc<Health>,
    log: &Log,
) -> Vec<(&'static str, JoinHandle<()>)> {
    let start = |job: Job| {
        let (health, log) = (health.clone(), log.clone());
        let Job { name, work } = job.watched(shutdown, move |name, broke| {
            let how = if broke { "broke" } else { "ended" };
            let message = format!(
                "The background job `{name}` {how} while the service runs: what it looks after is not looked after until the service is started again."
            );
            if health.standing(message.clone()) {
                log.line(&message);
            }
        });
        (name, tokio::spawn(work))
    };
    jobs.into_iter().map(start).collect()
}

/// Take the service lock of a data folder. It is held for as long as the
/// returned file lives; the operating system lets go of it when the process
/// ends, however it ends. The file is made the way the seam makes it.
pub(crate) fn take_lock<S: Seam>(seam: &S, data: &Path) -> Result<File, ServeError> {
    let path = data.join(LOCK_FILE);
    let io = |source| ServeError::Io { path: path.clone(), source };
    let file = seam.create_lock_file(&path).map_err(io)?;
    match file.try_lock() {
        Ok(()) => Ok(file),
        Err(TryLockError::WouldBlock) => Err(ServeError::AlreadyRunning(data.to_path_buf())),
        Err(TryLockError::Error(source)) => Err(io(source)),
    }
}

/// One connection of the inside channel: answer its requests one after the
/// other until the client leaves or the service shuts down. A request that
/// is being answered is answered to its end, except one of an operation that
/// only waits for its client ([`Ops::ends_with_its_client`], the wait of a
/// bridge): that one is given up when the client's connection closes.
///
/// A connection that was accepted is never closed without a word to a
/// request that is on its way. Once the service stops or starts over, a
/// request that is decided on (read from the connection, or the `early` one
/// kept from a wait) is not run: it is refused in an answer line that says
/// so, as is every further complete line that is there already, and then
/// the connection is closed. A connection that is waiting for its request
/// when the signal comes gets [`LATE_REQUEST_WAIT`] to bring it.
async fn converse<C: AsyncRead + AsyncWrite + Unpin>(stream: C, ops: Arc<Ops>, mut shutdown: Shutdown) {
    let (read, mut write) = tokio::io::split(stream);
    let mut requests = BufReader::new(read).lines();
    // A request the client sent while the one before it was being answered.
    let mut early = None;
    loop {
        let request = match early.take() {
            Some(request) => request,
            None => {
                let request = tokio::select! {
                    request = requests.next_line() => request,
                    () = shutdown.raised() => {
                        // Accepted before the signal; the request may still
                        // be on its way. Wait a moment for it, no longer.
                        let late = tokio::time::timeout(LATE_REQUEST_WAIT, requests.next_line()).await;
                        if let Ok(Ok(Some(_))) = late {
                            refuse(&mut write, &mut requests, &shutdown).await;
                        }
                        return;
                    }
                };
                let Ok(Some(request)) = request else { return };
                request
            }
        };
        // After the request is decided, whichever way it came.
        if shutdown.is_raised() {
            refuse(&mut write, &mut requests, &shutdown).await;
            return;
        }
        let answer = if ops.ends_with_its_client(&request) {
            // The client's end of the connection is watched while it waits:
            // a closed connection is a client that is gone, and its wait
            // ends now, not when its limit runs out.
            let left = async {
                // A line is the client's next request, not its leaving: kept
                // for after this answer, and not watched for any more.
                if let Ok(Some(line)) = requests.next_line().await {
                    early = Some(line);
                    std::future::pending::<()>().await;
                }
            };
            tokio::select! {
                answer = ops.answer(&request) => answer,
                () = left => return,
            }
        } else {
            ops.answer(&request).await
        };
        if write.write_all(format!("{answer}\n").as_bytes()).await.is_err() {
            return;
        }
    }
}

/// Answer the requests that the service did not run because it is stopping
/// or starting over: the one in hand and every further complete line that
/// is on the connection already. It is `server_unreachable` (the code of a
/// service that cannot be reached right now); the words say that the
/// request did not run, which the same code does not say when the service
/// went away without answering.
async fn refuse<R: AsyncRead + Unpin, W: AsyncWrite + Unpin>(
    write: &mut W,
    requests: &mut Lines<BufReader<R>>,
    shutdown: &Shutdown,
) {
    let ending = if shutdown.starts_over() { Ending::StartingOver } else { Ending::Stopping };
    let answer = answer_line(Err(refusal(ending)));
    loop {
        if write.write_all(format!("{answer}\n").as_bytes()).await.is_err() {
            return;
        }
        // A line that is there now, not one that may come: no waiting.
        match tokio::time::timeout(Duration::ZERO, requests.next_line()).await {
            Ok(Ok(Some(_))) => {}
            _ => return,
        }
    }
}

#[cfg(test)]
#[cfg(unix)]
mod tests {
    use super::*;
    use crate::channel::Op;
    use serde_json::json;
    use std::fs;
    use tokio::net::UnixStream;

    fn scratch(name: &str) -> PathBuf {
        let folder = std::env::temp_dir().join(format!("tenawa-service-{}-{name}", std::process::id()));
        let _ = fs::remove_dir_all(&folder);
        fs::create_dir_all(&folder).unwrap();
        folder
    }

    #[tokio::test]
    async fn a_joined_computer_that_lacks_what_a_line_needs_still_runs_and_says_what_is_missing() {
        #[derive(Clone, Default)]
        struct Said(Arc<std::sync::Mutex<Vec<u8>>>);
        impl io::Write for Said {
            fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
                self.0.lock().unwrap().extend_from_slice(bytes);
                Ok(bytes.len())
            }
            fn flush(&mut self) -> io::Result<()> {
                Ok(())
            }
        }
        // Gone when the test ends, however it ends.
        struct Folder(PathBuf);
        impl Drop for Folder {
            fn drop(&mut self) {
                let _ = fs::remove_dir_all(&self.0);
            }
        }
        let folder = Folder(scratch("joined-to"));
        let folder = &folder.0;
        let store = Store::open(&Dirs { config: folder.join("config"), data: folder.join("data") }).unwrap();
        let place = |address: Option<&str>| Place {
            host: "mb".to_string(),
            joined: Some((address.map(str::to_string), None)),
            has_key: false,
        };
        let look = |place: &Place| {
            let said = Said::default();
            let joined = joined_to(place, &store, &Log::to(said.clone(), Arc::new(SystemClock)));
            let said = String::from_utf8(said.0.lock().unwrap().clone()).unwrap();
            (joined, said)
        };
        // What a line that leads nowhere does: nothing is sent anywhere.
        async fn leads_nowhere(joined: &JoinedTo) -> bool {
            let packet = Packet { key: None, body: serde_json::json!({"kind": "hello"}) };
            let carried = joined.transport.carry(packet, Duration::from_secs(1)).await;
            matches!(carried, Err(TransportError::Unreachable)) && joined.key.expose().is_empty()
        }

        // Not joined: no line at all.
        let alone = Place { host: "mb".to_string(), joined: None, has_key: false };
        let (joined, said) = look(&alone);
        assert!(joined.is_none() && said.is_empty(), "{said}");

        // Joined, and the join key is not there.
        let (joined, said) = look(&place(Some("https://127.0.0.1:9")));
        assert!(leads_nowhere(&joined.unwrap()).await);
        assert!(said.contains("its join key is missing") && said.contains("tenawa leave"), "{said}");

        store.save_join_key(&Secret::new("tnw_a_key_for_this_test")).unwrap();
        // Joined, and the settings name no main address.
        let (joined, said) = look(&place(None));
        assert!(leads_nowhere(&joined.unwrap()).await);
        assert!(said.contains("the settings name no main address"), "{said}");
        // Joined to an address that is not encrypted: the key goes nowhere.
        for address in ["http://main.example", "main.example"] {
            let (joined, said) = look(&place(Some(address)));
            assert!(leads_nowhere(&joined.unwrap()).await, "{address}");
            assert!(said.contains("cannot reach it") && said.contains("https"), "{address}: {said}");
            assert!(!said.contains("tnw_a_key_for_this_test"), "{said}");
        }

        // Everything a line needs: a line, with the key.
        let (joined, said) = look(&place(Some("https://127.0.0.1:9")));
        let joined = joined.unwrap();
        assert_eq!(joined.key.expose(), "tnw_a_key_for_this_test");
        assert!(said.is_empty(), "{said}");
    }

    #[tokio::test]
    async fn a_job_that_ends_while_the_service_runs_is_said_and_shown_as_the_last_error() {
        #[derive(Clone, Default)]
        struct Said(Arc<std::sync::Mutex<Vec<u8>>>);
        impl io::Write for Said {
            fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
                self.0.lock().unwrap().extend_from_slice(bytes);
                Ok(bytes.len())
            }
            fn flush(&mut self) -> io::Result<()> {
                Ok(())
            }
        }
        let said = Said::default();
        let log = Log::to(said.clone(), Arc::new(SystemClock));
        let health = Arc::new(Health::new(Arc::new(SystemClock)));
        let (trigger, shutdown) = Shutdown::new();
        let mut stop = shutdown.clone();
        let jobs =
            vec![Job::new("sessions", async move { stop.raised().await }), Job::new("alerts", async {})];
        let mut jobs = start_jobs(jobs, &shutdown, &health, &log);
        let (name, ended) = jobs.pop().unwrap();
        ended.await.unwrap();
        let expected = "The background job `alerts` ended while the service runs: what it looks after is not looked after until the service is started again.";
        assert_eq!(name, "alerts");
        assert_eq!(health.last_error().map(|problem| problem.message).as_deref(), Some(expected));
        let lines = |said: &Said| String::from_utf8(said.0.lock().unwrap().clone()).unwrap();
        assert_eq!(lines(&said).lines().count(), 1, "{}", lines(&said));
        assert!(lines(&said).trim_end().ends_with(&format!("tenawa: {expected}")), "{}", lines(&said));

        // The job that lasts until the service shuts down is no problem.
        trigger.raise();
        let (_, lasted) = jobs.pop().unwrap();
        lasted.await.unwrap();
        assert_eq!(lines(&said).lines().count(), 1, "{}", lines(&said));
    }

    use std::sync::atomic::{AtomicUsize, Ordering};
    use tokio::sync::Notify;

    /// The client's end of a connection of the inside channel.
    struct Client(BufReader<UnixStream>);

    impl Client {
        /// One request line out. (A write that fails is no failure of the
        /// test: what the client reads decides.)
        async fn send(&mut self, op: &str) {
            let line = format!("{}\n", json!({"op": op, "params": {}}));
            let _ = self.0.get_mut().write_all(line.as_bytes()).await;
        }

        /// Several request lines out in one write.
        async fn send_together(&mut self, ops: &[&str]) {
            let lines: String =
                ops.iter().map(|op| format!("{}\n", json!({"op": op, "params": {}}))).collect();
            let _ = self.0.get_mut().write_all(lines.as_bytes()).await;
        }

        /// One answer line in. `None`: the connection was closed without one.
        async fn receive(&mut self) -> Option<Value> {
            let mut line = String::new();
            // Bounded: a guard that is broken must fail a test, not hang the run.
            let read = tokio::time::timeout(PATIENCE, self.0.read_line(&mut line))
                .await
                .expect("no answer and no end of the connection in time");
            (matches!(read, Ok(count) if count > 0)).then(|| serde_json::from_str(&line).unwrap())
        }

        /// The answer line of a request that was refused, and that the
        /// request did not run.
        async fn refused(&mut self) -> Value {
            let answer = self.receive().await.expect("the connection was closed without an answer");
            assert_eq!(answer["ok"], false, "{answer}");
            assert_eq!(answer["error"]["error"], "server_unreachable", "{answer}");
            answer
        }
    }

    /// How long a test waits for what must happen at once (the clock is
    /// paused: it runs out when nothing else is left to do).
    const PATIENCE: Duration = Duration::from_secs(1);

    /// Wait until an operation says it began.
    async fn began(started: &Notify) {
        tokio::time::timeout(PATIENCE, started.notified()).await.expect("the operation never began");
    }

    /// Wait until the conversation ends.
    async fn ended(conversation: JoinHandle<()>) {
        tokio::time::timeout(PATIENCE, conversation).await.expect("the conversation did not end").unwrap();
    }

    /// The service's end of a connection, served by `converse` (as
    /// `serve_as` does for what the listener accepted), and the client's.
    fn connection(ops: &Arc<Ops>, shutdown: &Shutdown) -> (Client, JoinHandle<()>) {
        let (client, server) = UnixStream::pair().unwrap();
        (Client(BufReader::new(client)), tokio::spawn(converse(server, ops.clone(), shutdown.clone())))
    }

    /// The operations `count` (it says it ran, and how often it did), `slow`
    /// (it says it started, and ends when it is let go) and `wait` (the
    /// same, but it ends with its client).
    fn operations() -> (Arc<Ops>, Arc<AtomicUsize>, Arc<Notify>, Arc<Notify>) {
        let (ran, started, release) =
            (Arc::new(AtomicUsize::new(0)), Arc::new(Notify::new()), Arc::new(Notify::new()));
        let (counted, begun, let_go) = (ran.clone(), started.clone(), release.clone());
        let (begun2, let_go2) = (started.clone(), release.clone());
        let ops = Ops::new([
            Op::new("count", move |_| {
                let counted = counted.clone();
                async move {
                    counted.fetch_add(1, Ordering::SeqCst);
                    Ok(json!({"ran": true}))
                }
            }),
            Op::new("slow", move |_| {
                let (begun, let_go) = (begun2.clone(), let_go2.clone());
                async move {
                    begun.notify_one();
                    let_go.notified().await;
                    Ok(json!({"ran": true}))
                }
            }),
            // Like `slow`, but only a wait for its client, as `channel_next` is.
            Op::new("wait", move |_| {
                let (begun, let_go) = (begun.clone(), let_go.clone());
                async move {
                    begun.notify_one();
                    let_go.notified().await;
                    Ok(json!({"waited": true}))
                }
            })
            .ends_with_its_client(),
        ]);
        (Arc::new(ops), ran, started, release)
    }

    fn raise(trigger: &crate::job::ShutdownTrigger, starts_over: bool) {
        if starts_over { trigger.raise_to_start_over() } else { trigger.raise() }
    }

    #[tokio::test(start_paused = true)]
    async fn a_request_on_a_connection_that_was_accepted_before_the_service_stopped_or_started_over_is_refused_not_dropped()
     {
        for (starts_over, word) in [(false, "stopping"), (true, "together anew")] {
            // The request comes after the signal: the connection was
            // accepted and waits, the service stops or starts over, the
            // conversation sees it, and only then does the client write.
            let (ops, ran, _, _) = operations();
            let (trigger, shutdown) = Shutdown::new();
            let (mut client, conversation) = connection(&ops, &shutdown);
            tokio::task::yield_now().await;
            raise(&trigger, starts_over);
            tokio::task::yield_now().await;
            client.send("count").await;
            let message = client.refused().await["error"]["message"].as_str().unwrap().to_string();
            assert!(message.contains(word) && message.contains("not run"), "{message}");
            assert_eq!(ran.load(Ordering::SeqCst), 0, "a refused request must not run");
            // The conversation is over with the refusal; it does not wait on.
            let refused = tokio::time::Instant::now();
            ended(conversation).await;
            assert_eq!(refused.elapsed(), Duration::ZERO);

            // Three requests in one write, after the signal: each is refused
            // in words, and only then is the connection closed.
            let (ops, ran, _, _) = operations();
            let (trigger, shutdown) = Shutdown::new();
            let (mut client, conversation) = connection(&ops, &shutdown);
            tokio::task::yield_now().await;
            raise(&trigger, starts_over);
            tokio::task::yield_now().await;
            client.send_together(&["count", "count", "count"]).await;
            for _ in 0..3 {
                client.refused().await;
            }
            assert_eq!(client.receive().await, None, "after the refusals the connection is closed");
            assert_eq!(ran.load(Ordering::SeqCst), 0, "a refused request must not run");
            ended(conversation).await;

            // The request is written before the signal, and the conversation
            // has not run when it is raised: 40 times, so that an order
            // left to chance would be caught.
            for _ in 0..40 {
                let (ops, ran, _, _) = operations();
                let (trigger, shutdown) = Shutdown::new();
                let (mut client, conversation) = connection(&ops, &shutdown);
                client.send("count").await;
                raise(&trigger, starts_over);
                client.refused().await;
                assert_eq!(ran.load(Ordering::SeqCst), 0, "a refused request must not run");
                ended(conversation).await;
            }
        }
    }

    #[tokio::test(start_paused = true)]
    async fn a_connection_that_sends_nothing_does_not_hold_the_service_up_for_longer_than_the_wait() {
        for starts_over in [false, true] {
            let (ops, _, _, _) = operations();
            let (trigger, shutdown) = Shutdown::new();
            // The client stays connected and says nothing.
            let (_client, conversation) = connection(&ops, &shutdown);
            tokio::task::yield_now().await;
            raise(&trigger, starts_over);
            let raised = tokio::time::Instant::now();
            let ended =
                tokio::time::timeout(LATE_REQUEST_WAIT + Duration::from_millis(1), conversation).await;
            assert!(ended.is_ok(), "the conversation of a silent connection outlived the wait");
            assert!(raised.elapsed() <= LATE_REQUEST_WAIT, "{:?}", raised.elapsed());
        }
        assert!(LATE_REQUEST_WAIT < SHUTDOWN_GRACE);
    }

    #[tokio::test(start_paused = true)]
    async fn a_request_that_is_being_answered_when_the_service_stops_is_answered_to_its_end_and_the_one_behind_it_is_refused()
     {
        for starts_over in [false, true] {
            // 40 times: whether the conversation takes the signal or the
            // request first is left to chance, and either must refuse it.
            for _ in 0..40 {
                let (ops, ran, started, release) = operations();
                let (trigger, shutdown) = Shutdown::new();
                let (mut client, conversation) = connection(&ops, &shutdown);
                // One request is being answered; the next is on the
                // connection already; then the signal comes, before the
                // conversation looks.
                client.send("slow").await;
                began(&started).await;
                client.send("count").await;
                tokio::time::sleep(Duration::from_millis(1)).await;
                raise(&trigger, starts_over);
                release.notify_one();
                assert_eq!(client.receive().await, Some(json!({"ok": true, "result": {"ran": true}})));
                client.refused().await;
                assert_eq!(ran.load(Ordering::SeqCst), 0, "a refused request must not run");
                ended(conversation).await;
            }
        }
    }

    #[tokio::test(start_paused = true)]
    async fn a_request_kept_from_an_open_wait_is_refused_not_run_when_the_service_stopped_meanwhile() {
        for starts_over in [false, true] {
            let (ops, ran, started, release) = operations();
            let (trigger, shutdown) = Shutdown::new();
            let (mut client, conversation) = connection(&ops, &shutdown);
            // The wait of an operation that ends with its client is open. The
            // next request comes while it is: the conversation keeps it
            // (`early`). Then the service stops, the wait ends, and the kept
            // request is taken up with the signal already raised.
            client.send("wait").await;
            began(&started).await;
            client.send("count").await;
            tokio::time::sleep(Duration::from_millis(1)).await;
            raise(&trigger, starts_over);
            release.notify_one();
            assert_eq!(client.receive().await, Some(json!({"ok": true, "result": {"waited": true}})));
            client.refused().await;
            assert_eq!(ran.load(Ordering::SeqCst), 0, "a refused request must not run");
            ended(conversation).await;
        }
    }

    /// What the service does when the connection of a bridge closes while
    /// its wait is open (`converse`, the meeting and the bridge's operations
    /// together, on a clock that does not move by itself).
    mod a_bridge_that_leaves {
        use super::*;
        use crate::channel::Op;
        use crate::meeting::{self, OP_CHANNEL_ACK, OP_CHANNEL_NEXT, POLL_LIMIT};
        use serde_json::json;
        use std::os::fd::AsFd;
        use std::sync::atomic::{AtomicBool, Ordering};
        use tenawa_alerts::ChannelSender;
        use tenawa_store::DeliveryError;
        use tokio::sync::Notify;
        use tokio::time::Instant;

        /// The bridge's end of a connection of the inside channel.
        struct Bridge(BufReader<UnixStream>);

        impl Bridge {
            async fn send(&mut self, op: &str, params: Value) {
                let line = format!("{}\n", json!({"op": op, "params": params}));
                self.0.get_mut().write_all(line.as_bytes()).await.unwrap();
            }

            /// The `result` of the next answer line.
            async fn read(&mut self) -> Value {
                let mut line = String::new();
                self.0.read_line(&mut line).await.unwrap();
                let answer: Value = serde_json::from_str(&line).unwrap();
                assert_eq!(answer["ok"], true, "{answer}");
                answer["result"].clone()
            }

            /// The bridge goes away: the end of its stream is sent, then the socket is dropped. Dropping
            /// alone is not enough to be seen. A child process that another test starts while a socket is
            /// being made can get a copy of it (macOS marks a new socket close-on-exec in a second step),
            /// and then the service sees no end until that child ends, which the stopped clock of a test
            /// does not wait for.
            async fn leave(mut self) {
                self.0.get_mut().shutdown().await.unwrap();
            }
        }

        fn serving(operations: Vec<Op>) -> (Arc<Ops>, Shutdown, crate::job::ShutdownTrigger) {
            let (trigger, shutdown) = Shutdown::new();
            (Arc::new(Ops::new(operations)), shutdown, trigger)
        }

        fn meeting_and_ops() -> (Arc<Meeting>, Arc<Ops>, Shutdown, crate::job::ShutdownTrigger) {
            let meeting = Arc::new(Meeting::new("/nowhere/engine.sock"));
            let (ops, shutdown, trigger) = serving(meeting::ops(Some(meeting.clone())));
            (meeting, ops, shutdown, trigger)
        }

        /// A new connection, served by `converse` as the listener's are.
        fn connect(ops: &Arc<Ops>, shutdown: &Shutdown) -> (Bridge, JoinHandle<()>) {
            let (bridge, service) = UnixStream::pair().unwrap();
            (Bridge(BufReader::new(bridge)), tokio::spawn(converse(service, ops.clone(), shutdown.clone())))
        }

        /// Everything that is ready runs (the sockets are read and answered),
        /// and the clock moves by a millisecond.
        async fn settle() {
            tokio::time::sleep(Duration::from_millis(1)).await;
        }

        fn deliver(meeting: &Arc<Meeting>, text: &'static str) -> JoinHandle<Result<(), DeliveryError>> {
            let meeting = meeting.clone();
            tokio::spawn(async move { meeting.hand_over("desk", text).await })
        }

        #[tokio::test(start_paused = true)]
        async fn a_wait_whose_connection_closes_frees_its_name_at_once_and_a_second_bridge_gets_it_without_waiting_out_the_25_s()
         {
            let (meeting, ops, shutdown, _trigger) = meeting_and_ops();
            let started = Instant::now();
            let (mut first, first_conversation) = connect(&ops, &shutdown);
            first.send(OP_CHANNEL_NEXT, json!({"name": "desk"})).await;
            settle().await;
            assert!(meeting.waits_under("desk"));
            // While the first waits the name is taken.
            let (mut early, _) = connect(&ops, &shutdown);
            early.send(OP_CHANNEL_NEXT, json!({"name": "desk"})).await;
            assert_eq!(early.read().await, json!({"state": "taken"}));

            // The first bridge goes away (its process ended).
            first.leave().await;
            settle().await;
            assert!(!meeting.waits_under("desk"), "the name is still held by a bridge that is gone");
            assert!(first_conversation.is_finished(), "the conversation went on for a client that is gone");

            // A second bridge gets the name and the next text.
            let (mut second, _) = connect(&ops, &shutdown);
            second.send(OP_CHANNEL_NEXT, json!({"name": "desk"})).await;
            settle().await;
            assert!(meeting.waits_under("desk"));
            let delivery = deliver(&meeting, "one");
            let alert = second.read().await;
            assert_eq!((alert["state"].as_str(), alert["text"].as_str()), (Some("alert"), Some("one")));
            second.send(OP_CHANNEL_ACK, json!({"id": alert["id"]})).await;
            assert_eq!(second.read().await, json!({"acknowledged": true}));
            assert_eq!(delivery.await.unwrap(), Ok(()));
            assert!(
                started.elapsed() < POLL_LIMIT / 10,
                "the second bridge waited for the first one's limit: {:?}",
                started.elapsed()
            );
        }

        /// What a child process that got a copy of the socket does, done by hand: the bridge is still seen
        /// to leave.
        #[tokio::test(start_paused = true)]
        async fn a_bridge_that_leaves_is_seen_to_leave_while_somebody_else_holds_a_copy_of_its_socket() {
            let (meeting, ops, shutdown, _trigger) = meeting_and_ops();
            let (mut bridge, conversation) = connect(&ops, &shutdown);
            bridge.send(OP_CHANNEL_NEXT, json!({"name": "desk"})).await;
            settle().await;
            assert!(meeting.waits_under("desk"));
            let copy = bridge.0.get_ref().as_fd().try_clone_to_owned().unwrap();
            bridge.leave().await;
            settle().await;
            assert!(conversation.is_finished() && !meeting.waits_under("desk"));
            drop(copy);
        }

        #[tokio::test(start_paused = true)]
        async fn a_delivery_right_after_the_connection_of_the_bridge_closed_is_unreachable_and_nothing_is_handed_over()
         {
            let (meeting, ops, shutdown, _trigger) = meeting_and_ops();
            let (mut bridge, _) = connect(&ops, &shutdown);
            bridge.send(OP_CHANNEL_NEXT, json!({"name": "desk"})).await;
            settle().await;
            assert!(meeting.waits_under("desk"));
            bridge.leave().await;
            settle().await;
            let after = Instant::now();
            assert_eq!(deliver(&meeting, "x").await.unwrap(), Err(DeliveryError::Unreachable));
            assert!(after.elapsed() < Duration::from_millis(10), "waited: {:?}", after.elapsed());
            assert_eq!(meeting.state_handed(), 0, "a text was handed to a wait whose bridge is gone");
        }

        #[tokio::test(start_paused = true)]
        async fn a_connection_that_stays_open_keeps_its_wait_for_the_whole_limit_and_gets_the_text() {
            let (meeting, ops, shutdown, _trigger) = meeting_and_ops();
            let (mut bridge, conversation) = connect(&ops, &shutdown);
            bridge.send(OP_CHANNEL_NEXT, json!({"name": "desk"})).await;
            settle().await;
            tokio::time::sleep(Duration::from_secs(23)).await;
            assert!(meeting.waits_under("desk"), "the wait ended with its connection still open");
            assert!(!conversation.is_finished());
            let delivery = deliver(&meeting, "late");
            let alert = bridge.read().await;
            assert_eq!(alert["text"], "late");
            bridge.send(OP_CHANNEL_ACK, json!({"id": alert["id"]})).await;
            assert_eq!(bridge.read().await, json!({"acknowledged": true}));
            assert_eq!(delivery.await.unwrap(), Ok(()));

            // With nothing to bring, the wait runs out at its limit, as before.
            let (mut other, _) = connect(&ops, &shutdown);
            let asked = Instant::now();
            other.send(OP_CHANNEL_NEXT, json!({"name": "other"})).await;
            assert_eq!(other.read().await, json!({"state": "nothing"}));
            assert_eq!(asked.elapsed(), POLL_LIMIT);
        }

        #[tokio::test(start_paused = true)]
        async fn a_request_that_comes_while_a_wait_is_open_is_not_a_closed_connection_and_is_answered_after_it()
         {
            let (meeting, ops, shutdown, _trigger) = meeting_and_ops();
            let (mut bridge, _) = connect(&ops, &shutdown);
            // The next request is on the connection before the wait has an answer.
            bridge.send(OP_CHANNEL_NEXT, json!({"name": "desk"})).await;
            bridge.send(OP_CHANNEL_ACK, json!({"id": 999})).await;
            settle().await;
            tokio::time::sleep(Duration::from_secs(5)).await;
            assert!(meeting.waits_under("desk"), "a second request was taken for the connection closing");
            let delivery = deliver(&meeting, "x");
            let alert = bridge.read().await;
            assert_eq!(alert["text"], "x");
            // The one that came early is answered, after the wait's answer, and not lost.
            assert_eq!(bridge.read().await, json!({"acknowledged": false}));
            assert!(meeting.acknowledge(alert["id"].as_u64().unwrap()));
            assert_eq!(delivery.await.unwrap(), Ok(()));
        }

        #[tokio::test(start_paused = true)]
        async fn a_request_of_an_operation_that_does_something_is_answered_to_its_end_whether_its_client_is_there_or_not()
         {
            let (started, release, finished) =
                (Arc::new(Notify::new()), Arc::new(Notify::new()), Arc::new(AtomicBool::new(false)));
            let slow = {
                let (started, release, finished) = (started.clone(), release.clone(), finished.clone());
                Op::new("slow", move |_| {
                    let (started, release, finished) = (started.clone(), release.clone(), finished.clone());
                    async move {
                        started.notify_one();
                        release.notified().await;
                        finished.store(true, Ordering::SeqCst);
                        Ok(json!({}))
                    }
                })
            };
            let (ops, shutdown, _trigger) = serving(vec![slow]);
            let (mut client, _) = connect(&ops, &shutdown);
            client.send("slow", json!({})).await;
            started.notified().await;
            client.leave().await;
            settle().await;
            release.notify_one();
            settle().await;
            assert!(
                finished.load(Ordering::SeqCst),
                "a request that does something was dropped with its client"
            );
        }
    }
}

/// The integrity rule comes first (decision 0102): when it says no, nothing after it is touched.
#[cfg(test)]
mod integrity_rule {
    use super::*;
    use crate::process::IntegrityReading;
    use std::sync::atomic::{AtomicBool, Ordering};
    use tenawa_core::descriptor::Integrity;

    /// A seam that notes whether anything asked it for anything.
    #[derive(Default)]
    struct Untouched(AtomicBool);

    impl Untouched {
        fn touched(&self) {
            self.0.store(true, Ordering::SeqCst);
        }
    }

    impl Seam for Untouched {
        type Stream = tokio::io::DuplexStream;
        type Listener = ();
        type Signals = ();

        fn create_lock_file(&self, _path: &Path) -> io::Result<File> {
            self.touched();
            Err(io::Error::other("the lock file was asked for"))
        }
        fn signals(&self) -> io::Result<()> {
            self.touched();
            Ok(())
        }
        async fn next_signal(_signals: &mut ()) -> &'static str {
            std::future::pending().await
        }
        fn listen(&self, _data: &Path) -> Result<(), ServeError> {
            self.touched();
            Ok(())
        }
        async fn accept(_listener: &()) -> io::Result<tokio::io::DuplexStream> {
            std::future::pending().await
        }
        fn endpoint(&self, _data: &Path) -> String {
            self.touched();
            String::new()
        }
        fn remove_endpoint(&self, _data: &Path) {
            self.touched();
        }
    }

    fn process_in(folder: &Path, integrity: IntegrityReading) -> Process {
        Process {
            args: vec!["serve".to_string()],
            env: vec![
                ("TENAWA_CONFIG_DIR".to_string(), folder.join("config").display().to_string()),
                ("TENAWA_DATA_DIR".to_string(), folder.join("data").display().to_string()),
            ],
            integrity,
            ..Process::default()
        }
    }

    #[tokio::test]
    async fn the_integrity_rule_refuses_before_anything_is_made_and_says_so_in_both_languages() {
        let folder = std::env::temp_dir().join(format!("tenawa-integrity-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&folder);
        let readings = [
            (IntegrityReading::Level(Integrity::High), IntegrityRefusal::TooHigh),
            (IntegrityReading::Level(Integrity::System), IntegrityRefusal::TooHigh),
            (IntegrityReading::Level(Integrity::Low), IntegrityRefusal::TooLow),
            (IntegrityReading::Level(Integrity::Untrusted), IntegrityRefusal::TooLow),
            (IntegrityReading::Unreadable("no token".to_string()), IntegrityRefusal::Unreadable),
        ];
        for (reading, words) in readings {
            let process = process_in(&folder, reading.clone());
            let seam = Untouched::default();
            let log = Log::to(std::io::sink(), Arc::new(SystemClock));
            // A bounded wait: a rule that was skipped would serve for ever.
            let error = tokio::time::timeout(
                Duration::from_secs(20),
                serve_after_the_integrity_rule(&process, log, &seam, Profile::Local),
            )
            .await
            .expect("the service went on although the rule said no")
            .unwrap_err();
            assert!(
                matches!(&error, ServeError::Integrity(refusal) if *refusal == words),
                "{reading:?}: {error}"
            );
            assert_eq!(error.to_string(), words.words().en);
            assert_eq!(error.ko().as_deref(), Some(words.words().ko));
            // Nothing after the rule was touched: no folder, no lock, no signals, no listener.
            assert!(!folder.join("data").exists() && !folder.join("config").exists(), "{reading:?}");
            assert!(!seam.0.load(Ordering::SeqCst), "{reading:?}: the seam was asked for something");
        }
        // At the medium level, and where no level is read, the rule says run.
        for reading in [IntegrityReading::Level(Integrity::Medium), IntegrityReading::NotApplicable] {
            assert!(check_integrity(&process_in(&folder, reading)).is_ok());
        }
    }
}

/// The stop request of a service that was started detached (decision 0119), through the real body. (Its own file
/// and above `handed_in`: the number of tests of that module is pinned to the Windows job.)
#[cfg(test)]
#[path = "service_body_stop_tests.rs"]
mod stop_request;

/// The body of the service over a listener the test hands in (the tenth plan: what the
/// service brings up is the same code on every operating system, and the seam is the only
/// thing that differs), so this runs on every operating system.
#[cfg(test)]
mod handed_in {
    use super::*;
    use serde_json::json;
    use std::fs;
    use std::fs::OpenOptions;
    use std::net::SocketAddr;
    use std::sync::Mutex;
    use std::sync::atomic::AtomicBool;
    use std::sync::atomic::Ordering;
    use tokio::io::AsyncReadExt;
    use tokio::io::DuplexStream;
    use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel};

    fn scratch(name: &str) -> PathBuf {
        let folder = std::env::temp_dir().join(format!("tenawa-body-{}-{name}", std::process::id()));
        let _ = fs::remove_dir_all(&folder);
        fs::create_dir_all(&folder).unwrap();
        folder
    }

    /// A seam whose connections and stop events come from the test.
    struct HandedIn {
        connections: Mutex<Option<UnboundedReceiver<DuplexStream>>>,
        stops: Mutex<Option<UnboundedReceiver<&'static str>>>,
        endpoint_removed: AtomicBool,
    }

    struct Listener(tokio::sync::Mutex<UnboundedReceiver<DuplexStream>>);

    impl Seam for HandedIn {
        type Stream = DuplexStream;
        type Listener = Listener;
        type Signals = UnboundedReceiver<&'static str>;

        fn create_lock_file(&self, path: &Path) -> io::Result<File> {
            OpenOptions::new().write(true).create(true).truncate(false).open(path)
        }

        fn signals(&self) -> io::Result<Self::Signals> {
            self.stops.lock().unwrap().take().ok_or_else(|| io::Error::other("signals taken twice"))
        }

        async fn next_signal(signals: &mut Self::Signals) -> &'static str {
            match signals.recv().await {
                Some(name) => name,
                None => std::future::pending().await,
            }
        }

        fn listen(&self, _data: &Path) -> Result<Listener, ServeError> {
            let connections = self.connections.lock().unwrap().take();
            Ok(Listener(tokio::sync::Mutex::new(connections.expect("the listener is made once"))))
        }

        async fn accept(listener: &Listener) -> io::Result<DuplexStream> {
            match listener.0.lock().await.recv().await {
                Some(stream) => Ok(stream),
                None => std::future::pending().await,
            }
        }

        fn endpoint(&self, _data: &Path) -> String {
            "the listener that was handed in".to_string()
        }

        fn remove_endpoint(&self, _data: &Path) {
            self.endpoint_removed.store(true, Ordering::SeqCst);
        }
    }

    #[derive(Clone, Default)]
    struct Said(Arc<std::sync::Mutex<Vec<u8>>>);
    impl io::Write for Said {
        fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
            self.0.lock().unwrap().extend_from_slice(bytes);
            Ok(bytes.len())
        }
        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }
    impl Said {
        fn text(&self) -> String {
            String::from_utf8(self.0.lock().unwrap().clone()).unwrap()
        }
    }

    /// Gone when the test ends, however it ends.
    struct Folder(PathBuf);
    impl Drop for Folder {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    /// The client's end of a connection: one request line out, one answer line in.
    async fn ask(connections: &UnboundedSender<DuplexStream>, op: &str) -> BufReader<DuplexStream> {
        let (client, server) = tokio::io::duplex(64 * 1024);
        connections.send(server).unwrap();
        let mut client = BufReader::new(client);
        let line = format!("{}\n", json!({"op": op, "params": {}}));
        client.get_mut().write_all(line.as_bytes()).await.unwrap();
        client
    }

    async fn answer(client: &mut BufReader<DuplexStream>) -> Option<Value> {
        let mut line = String::new();
        let read = tokio::time::timeout(Duration::from_secs(30), client.read_line(&mut line))
            .await
            .expect("no answer and no end of the connection in time");
        (matches!(read, Ok(count) if count > 0)).then(|| serde_json::from_str(&line).unwrap())
    }

    /// The name an engine would be reached by, where none is: a socket file on Unix, a pipe on
    /// Windows.
    fn engine_that_is_not_there(folder: &Path) -> String {
        if cfg!(windows) {
            format!(r"\\.\pipe\tnw-test-no-engine-{}", std::process::id())
        } else {
            folder.join("engine.sock").display().to_string()
        }
    }

    #[tokio::test]
    async fn the_service_body_runs_over_a_listener_that_is_handed_in() {
        let folder = Folder(scratch("handed-in"));
        let path = |name: &str| folder.0.join(name).display().to_string();
        let process = Process {
            args: vec!["serve".to_string()],
            env: vec![
                ("HOME".to_string(), path("home")),
                ("TENAWA_CONFIG_DIR".to_string(), path("config")),
                ("TENAWA_DATA_DIR".to_string(), path("data")),
                // An engine that is not there: the service serves all the same.
                ("HC_SOCKET".to_string(), engine_that_is_not_there(&folder.0)),
            ],
            pid: 4242,
            host: "box.local".to_string(),
            ..Process::default()
        };
        let (connections, accepted) = unbounded_channel();
        let (stop, stops) = unbounded_channel();
        let seam = Arc::new(HandedIn {
            connections: Mutex::new(Some(accepted)),
            stops: Mutex::new(Some(stops)),
            endpoint_removed: AtomicBool::new(false),
        });
        let said = Said::default();
        let log = Log::to(said.clone(), Arc::new(SystemClock));
        let service = {
            let seam = seam.clone();
            tokio::spawn(async move { serve(&process, log, &*seam, Profile::Full).await })
        };

        // It is ready, and says where it listens (the seam's words).
        let ready = async {
            while !said.text().contains("service ready") {
                assert!(!service.is_finished(), "the service ended before it was ready: {}", said.text());
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        };
        tokio::time::timeout(Duration::from_secs(60), ready).await.expect("the service never got ready");
        assert!(said.text().contains("listening on the listener that was handed in"), "{}", said.text());

        // A call goes in over the listener that was handed in, and the answer comes back.
        let mut first = ask(&connections, "status").await;
        let answered = answer(&mut first).await.expect("the connection was closed without an answer");
        assert_eq!(answered["ok"], true, "{answered}");

        // A connection that is open and idle, and a connection that is accepted and has a
        // call on its way when the stop event comes: the call is answered, whichever it
        // comes to (run or refused), and not closed without a word. (The connection is
        // accepted first, by a call that is answered: a connection that the service never
        // accepted before it stopped is not the case here.)
        let mut idle = ask(&connections, "status").await;
        assert_eq!(answer(&mut idle).await.unwrap()["ok"], true);
        let mut late = ask(&connections, "status").await;
        assert_eq!(answer(&mut late).await.unwrap()["ok"], true);
        let line = format!("{}\n", json!({"op": "status", "params": {}}));
        late.get_mut().write_all(line.as_bytes()).await.unwrap();
        stop.send("a stop event").unwrap();
        let last = answer(&mut late).await.expect("a call that was on its way was closed without a word");
        assert!(last["ok"] == true || last["error"]["error"] == "server_unreachable", "{last}");

        let ended = tokio::time::timeout(Duration::from_secs(30), service)
            .await
            .expect("the service did not end after the stop event");
        ended.unwrap().unwrap();
        assert!(seam.endpoint_removed.load(Ordering::SeqCst), "the endpoint was not cleaned up");
        let said = said.text();
        assert!(
            said.contains("a stop event received, shutting down") && said.contains("service stopped"),
            "{said}"
        );
        // What was idle is closed, not left open.
        assert_eq!(answer(&mut idle).await, None);
    }

    // ---- the shapes of the service, run through the real body over the seam handed in and a
    // fake engine (every operating system)

    use std::collections::BTreeSet;
    use tenawa_engine::fake::FakeEngine;
    use tenawa_store::Mark;

    /// A service, running over the seam handed in.
    struct Running {
        service: JoinHandle<Result<Ended, ServeError>>,
        connections: UnboundedSender<DuplexStream>,
        stop: UnboundedSender<&'static str>,
        fake: Arc<FakeEngine>,
        store: Store,
        said: Said,
        _folder: Folder,
    }

    fn handed_in() -> (Arc<HandedIn>, UnboundedSender<DuplexStream>, UnboundedSender<&'static str>) {
        let (connections, accepted) = unbounded_channel();
        let (stop, stops) = unbounded_channel();
        let seam = Arc::new(HandedIn {
            connections: Mutex::new(Some(accepted)),
            stops: Mutex::new(Some(stops)),
            endpoint_removed: AtomicBool::new(false),
        });
        (seam, connections, stop)
    }

    fn process_in(folder: &Path) -> Process {
        Process {
            args: vec!["serve".to_string()],
            env: vec![
                ("HOME".to_string(), folder.join("home").display().to_string()),
                ("TENAWA_CONFIG_DIR".to_string(), folder.join("config").display().to_string()),
                ("TENAWA_DATA_DIR".to_string(), folder.join("data").display().to_string()),
                ("HC_SOCKET".to_string(), engine_that_is_not_there(folder)),
            ],
            pid: 4242,
            host: "box.local".to_string(),
            ..Process::default()
        }
    }

    /// Start the body of a service of `profile` (as `serve_as` does after it made the engine,
    /// which here is a fake) in a folder of its own. `prepare` sets up the store and the engine.
    async fn running(profile: Profile, name: &str, prepare: impl FnOnce(&Store, &FakeEngine)) -> Running {
        running_with(profile, name, |_, _| {}, prepare).await
    }

    /// [`running`], and `configure` changes the configuration of the engine (it is handed the folder of the
    /// test) before the service gets it.
    async fn running_with(
        profile: Profile,
        name: &str,
        configure: impl FnOnce(&Path, &mut EngineConfig),
        prepare: impl FnOnce(&Store, &FakeEngine),
    ) -> Running {
        let folder = Folder(scratch(name));
        let dirs = Dirs { config: folder.0.join("config"), data: folder.0.join("data") };
        let store = Store::open(&dirs).unwrap();
        let fake = Arc::new(FakeEngine::new());
        prepare(&store, &fake);
        let process = process_in(&folder.0);
        let place = Place::read(&store, &process).unwrap();
        let mut engine_config = EngineConfig {
            socket: folder.0.join("engine.sock"),
            program: PathBuf::from("hc"),
            login_shell: PathBuf::from("/bin/sh"),
            env: Default::default(),
            start: EngineStart::External,
        };
        configure(&folder.0, &mut engine_config);
        let (seam, connections, stop) = handed_in();
        let said = Said::default();
        let log = Log::to(said.clone(), Arc::new(SystemClock));
        let engine: Arc<dyn Engine> = fake.clone();
        let service = tokio::spawn({
            let store = store.clone();
            async move {
                let context = Context { process: &process, dirs: &dirs, store: &store, log: &log, profile };
                let mut signals = seam.signals().unwrap();
                let mut kept = Kept { listener: None, hub: None, meeting: None };
                run_as(&*seam, &context, &mut signals, &place, &mut kept, engine, engine_config).await
            }
        });
        let running = Running { service, connections, stop, fake, store, said, _folder: folder };
        running.ready().await;
        running
    }

    impl Running {
        async fn ready(&self) {
            let ready = async {
                while !self.said.text().contains("service ready") {
                    assert!(!self.service.is_finished(), "ended before it was ready: {}", self.said.text());
                    tokio::time::sleep(Duration::from_millis(10)).await;
                }
            };
            tokio::time::timeout(Duration::from_secs(60), ready).await.expect("the service never got ready");
        }

        /// One request over a new connection: the answer.
        async fn ask(&self, op: &str, params: Value) -> Value {
            let (client, server) = tokio::io::duplex(64 * 1024);
            self.connections.send(server).unwrap();
            let mut client = BufReader::new(client);
            let line = format!("{}\n", json!({"op": op, "params": params}));
            client.get_mut().write_all(line.as_bytes()).await.unwrap();
            answer(&mut client).await.expect("the connection was closed without an answer")
        }

        /// A tool, called as the command line does.
        async fn tool(&self, tool: &str, input: Value) -> Value {
            self.ask("call", json!({"caller": "cli", "tool": tool, "input": input})).await
        }

        /// Time passes (the clock is paused: every job gets its rounds).
        async fn let_the_jobs_run(&self) {
            tokio::time::sleep(Duration::from_secs(2 * 3600)).await;
        }

        fn methods(&self) -> Vec<String> {
            self.fake.calls().into_iter().map(|call| call.method).collect()
        }

        /// The sessions that something was typed into, one for each `terminal.send`.
        fn sent_to(&self) -> Vec<String> {
            let sent = self.fake.calls_of("terminal.send");
            sent.iter().filter_map(|params| params["terminal"].as_str().map(str::to_string)).collect()
        }

        /// The methods asked of the engine that are none of those the rounds and the alert watcher read with: they
        /// ask at times of their own, so a count of all calls would not hold.
        fn more_than_reading(&self) -> Vec<String> {
            const READING: [&str; 5] =
                ["hello", "rpc.discover", "terminal.list", "terminal.get", "terminal.read"];
            self.methods().into_iter().filter(|method| !READING.contains(&method.as_str())).collect()
        }

        async fn stopped(self) -> Result<Ended, ServeError> {
            self.stop.send("a stop event").unwrap();
            tokio::time::timeout(Duration::from_secs(60), self.service)
                .await
                .expect("the service did not end after the stop event")
                .unwrap()
        }
    }

    /// Whether the answer says the service has no such operation.
    fn has_no_such_operation(answer: &Value) -> bool {
        answer["error"]["message"].as_str().is_some_and(|words| words.contains("has no operation named"))
    }

    fn error_of(answer: &Value) -> &str {
        answer["error"]["error"].as_str().unwrap_or("")
    }

    /// The engine methods a service that serves only its own computer sends, written out here too.
    const LISTED: [&str; 11] = [
        "hello",
        "rpc.discover",
        "terminal.list",
        "terminal.get",
        "terminal.read",
        "terminal.rm",
        "terminal.send",
        "terminal.keys",
        "terminal.interrupt",
        "terminal.kill",
        "terminal.label",
    ];

    /// The addresses a scene is made of.
    struct Scene {
        live: String,
        hidden_ended: Vec<String>,
        plain_ended: String,
        dead_holder_live: String,
        dead_holder_ended: String,
    }

    /// Sessions of every kind the session round looks at: a live one; two that ended while
    /// hidden; one that ended and was not hidden; a captured live one and a captured ended one
    /// whose holder (a process that is not there) is gone.
    fn scene(store: &Store, fake: &FakeEngine) -> Scene {
        let captured = || json!({"labels": {"tenawa.origin": "captured", "tenawa.holder": "2000000000"}});
        let live = fake.add_terminal(json!({}));
        let hidden_ended: Vec<String> = (0..2).map(|_| fake.add_terminal(json!({}))).collect();
        for address in &hidden_ended {
            fake.finish(address, 0);
            store.set_mark(Mark::Hidden, address).unwrap();
        }
        let plain_ended = fake.add_terminal(json!({}));
        fake.finish(&plain_ended, 0);
        let dead_holder_live = fake.add_terminal(captured());
        let dead_holder_ended = fake.add_terminal(captured());
        fake.finish(&dead_holder_ended, 0);
        Scene { live, hidden_ended, plain_ended, dead_holder_live, dead_holder_ended }
    }

    #[tokio::test(start_paused = true)]
    async fn the_local_profile_runs_four_jobs_and_the_ops_of_the_assembly_and_the_entrance() {
        let service = running(Profile::Local, "three-and-four", |_, _| {}).await;
        // The four operations of the assembly and those of the outside entrance answer; the ones of a joined
        // computer and of the meeting do not.
        let status = service.ask("status", json!({})).await;
        assert_eq!(status["ok"], true, "{status}");
        assert_eq!(status["result"]["link"], json!({"role": "alone"}), "{status}");
        let id = service.fake.add_terminal(json!({}));
        for op in ["hide", "unhide"] {
            let done = service.ask(op, json!({"id": id})).await;
            assert_eq!(done["ok"], true, "{op}: {done}");
        }
        let called = service.tool("overview", json!({})).await;
        assert_eq!(called["ok"], true, "{called}");
        for op in ["leave", "channel_next", "channel_ack"] {
            let refused = service.ask(op, json!({})).await;
            assert!(has_no_such_operation(&refused), "{op}: {refused}");
        }
        for op in ["pending", "connections", "remote"] {
            let answered = service.ask(op, json!({})).await;
            assert_eq!(answered["ok"], true, "{op}: {answered}");
        }
        assert!(service.said.text().contains("(this computer only)"), "{}", service.said.text());
        // The assembly it is put together from: the four jobs, the four operations.
        let root = scratch("three-and-four-assembly");
        let store = Store::open(&Dirs { config: root.join("config"), data: root.join("data") }).unwrap();
        let (_trigger, shutdown) = Shutdown::new();
        let assembly = assemble_local(
            LocalInputs {
                engine: Arc::new(FakeEngine::new()),
                engine_config: EngineConfig {
                    socket: root.join("engine.sock"),
                    program: PathBuf::from("hc"),
                    login_shell: PathBuf::from("/bin/sh"),
                    env: Default::default(),
                    start: EngineStart::External,
                },
                store,
                agents: AgentSet::builtin().into(),
                host: "box".to_string(),
                home: None,
                webhook: Arc::new(tenawa_alerts::HttpWebhookSender::new().unwrap()),
                clock: Arc::new(SystemClock),
                pid: 7,
                log: Log::to(std::io::sink(), Arc::new(SystemClock)),
            },
            &shutdown,
        )
        .unwrap();
        let jobs: Vec<&str> = assembly.jobs.iter().map(|job| job.name).collect();
        assert_eq!(jobs, ["sessions", "retention", "engine", "alerts"]);
        let ops: Vec<&str> = assembly.ops.iter().map(|op| op.name).collect();
        assert_eq!(ops, ["call", "hide", "unhide", "status"]);
        assert!(assembly.dispatcher.local());
        let _ = fs::remove_dir_all(&root);
        service.stopped().await.unwrap();
    }

    #[tokio::test(start_paused = true)]
    async fn a_windows_service_sends_only_the_listed_methods() {
        let mut ids = None;
        let service = running(Profile::Local, "six-methods", |store, fake| {
            ids = Some(scene(store, fake));
        })
        .await;
        let scene = ids.unwrap();
        // Every allowed tool, hide and unhide, and every kept job round.
        let agent = json!({"foreground": {"name": "claude", "argv": ["claude"], "cwd": "/work", "pid": 7}});
        let worker = service.fake.add_terminal(agent.clone());
        let busy = service.fake.add_terminal(agent);
        service.fake.set_status(&worker, Some(json!({"state": "idle"})));
        service.fake.set_status(&busy, Some(json!({"state": "working"})));
        let inputs = [
            ("overview", json!({})),
            ("my_turn", json!({})),
            ("look", json!({"id": scene.live})),
            ("whats_new", json!({})),
            ("history", json!({})),
            ("find_conversations", json!({})),
            ("engine_functions", json!({})),
            ("alert_targets", json!({"action": "list"})),
            ("file_link", json!({"action": "status"})),
            ("say", json!({"id": worker, "text": "hello"})),
            ("keep_alive", json!({"id": worker, "on": true})),
            ("stop_turn", json!({"id": busy})),
            ("end_session", json!({"id": busy})),
        ];
        for (tool, input) in inputs {
            let answered = service.tool(tool, input).await;
            assert_ne!(error_of(&answered), "unsupported", "{tool}: {answered}");
            if ["say", "keep_alive", "stop_turn", "end_session"].contains(&tool) {
                assert_eq!(answered["ok"], true, "{tool}: {answered}");
            }
        }
        // Keys are pressed on the screen that was looked at.
        let looked = service.tool("look", json!({"id": worker})).await;
        let token = looked["result"]["screen_token"].clone();
        let pressed =
            service.tool("press", json!({"id": worker, "keys": ["enter"], "screen_token": token})).await;
        assert_eq!(pressed["ok"], true, "{pressed}");
        for op in ["hide", "unhide"] {
            let done = service.ask(op, json!({"id": scene.live})).await;
            assert_eq!(done["ok"], true, "{op}: {done}");
        }
        service.let_the_jobs_run().await;
        let methods = service.methods();
        let outside: Vec<&String> =
            methods.iter().filter(|method| !LISTED.contains(&method.as_str())).collect();
        assert!(outside.is_empty(), "methods outside the list reached the engine: {outside:?}");
        // Not vacuous: the reading, the removal and each of the writing methods did happen.
        for method in [
            "hello",
            "terminal.list",
            "terminal.rm",
            "terminal.send",
            "terminal.keys",
            "terminal.interrupt",
            "terminal.kill",
            "terminal.label",
        ] {
            assert!(methods.iter().any(|sent| sent == method), "`{method}` was never sent: {methods:?}");
        }
        // The fence stands at the one engine handle: whatever else is asked of it is refused and
        // is not sent. (The assembly is put together as the body does it.)
        let root = scratch("six-methods-fence");
        let fake = Arc::new(FakeEngine::new());
        let (_trigger, shutdown) = Shutdown::new();
        let assembly = assemble_local(
            LocalInputs {
                engine: fake.clone(),
                engine_config: EngineConfig {
                    socket: root.join("engine.sock"),
                    program: PathBuf::from("hc"),
                    login_shell: PathBuf::from("/bin/sh"),
                    env: Default::default(),
                    start: EngineStart::External,
                },
                store: Store::open(&Dirs { config: root.join("config"), data: root.join("data") }).unwrap(),
                agents: AgentSet::builtin().into(),
                host: "box".to_string(),
                home: None,
                webhook: Arc::new(tenawa_alerts::HttpWebhookSender::new().unwrap()),
                clock: Arc::new(SystemClock),
                pid: 7,
                log: Log::to(std::io::sink(), Arc::new(SystemClock)),
            },
            &shutdown,
        )
        .unwrap();
        let engines: [&dyn Engine; 2] =
            [assembly.upkeep.engine.as_ref(), assembly.dispatcher.context().engine()];
        for engine in engines {
            for method in ["terminal.keep", "terminal.put_begin", "machine.add", "server.stop"] {
                let error = engine.call(method, json!({}), None).await.unwrap_err();
                assert!(
                    error.to_string().contains("not sent by a service that serves only this computer"),
                    "{method}: {error}"
                );
            }
            assert!(engine.attach(tenawa_engine::AttachRequest::new("1", 80, 24)).await.is_err());
        }
        assert!(fake.calls().is_empty(), "something reached the engine: {:?}", fake.calls());
        let _ = fs::remove_dir_all(&root);
        service.stopped().await.unwrap();
    }

    #[tokio::test(start_paused = true)]
    async fn every_rm_of_the_local_profile_names_a_record_that_ended_hidden() {
        let mut ids = None;
        let service = running(Profile::Local, "rm-hidden", |store, fake| {
            ids = Some(scene(store, fake));
        })
        .await;
        let scene = ids.unwrap();
        service.let_the_jobs_run().await;
        let removed: BTreeSet<String> = service
            .fake
            .calls()
            .into_iter()
            .filter(|call| call.method == "terminal.rm")
            .filter_map(|call| call.params["terminal"].as_str().map(str::to_string))
            .collect();
        let hidden: BTreeSet<String> = scene.hidden_ended.iter().cloned().collect();
        assert_eq!(removed, hidden, "the records removed are the records of the sessions that ended hidden");
        for address in [&scene.plain_ended, &scene.dead_holder_ended, &scene.live, &scene.dead_holder_live] {
            assert!(service.fake.record(address).is_some(), "the record of {address} was removed");
        }
        service.stopped().await.unwrap();
    }

    #[tokio::test(start_paused = true)]
    async fn under_the_local_profile_a_captured_session_with_a_dead_holder_is_never_ended() {
        let mut ids = None;
        let service = running(Profile::Local, "dead-holder", |store, fake| {
            ids = Some(scene(store, fake));
        })
        .await;
        let scene = ids.unwrap();
        service.let_the_jobs_run().await;
        let said = service.said.text();
        // The round that would end it did not select it: the fence lets `terminal.kill` through (for
        // `end_session`), so only that no holder is judged gone keeps the round from ending it.
        assert!(!said.contains("could not be ended") && !said.contains("ended session"), "{said}");
        assert!(!service.methods().iter().any(|method| method == "terminal.kill"), "{:?}", service.methods());
        let record = service.fake.record(&scene.dead_holder_live).unwrap();
        assert_ne!(record["state"], "finished", "{record}");
        // And the record of the captured session that has ended is left where it is.
        assert!(service.fake.record(&scene.dead_holder_ended).is_some());
        assert_eq!(
            service.store.marked(Mark::Hidden).unwrap().len(),
            0,
            "the marks were forgotten with the records"
        );
        service.stopped().await.unwrap();
    }

    #[tokio::test(start_paused = true)]
    async fn the_windows_service_dispatcher_refuses_what_its_table_leaves_out() {
        let service = running(Profile::Local, "dispatcher", |_, _| {}).await;
        let id = service.fake.add_terminal(json!({}));
        let changing = [
            ("alert_targets", json!({"action": "add", "kind": "channel", "value": "work"})),
            ("file_link", json!({"action": "download", "id": id, "path": "a.txt"})),
            ("engine_call", json!({"function": "terminal.send", "args": {}})),
            ("accounts", json!({})),
        ];
        for (tool, input) in changing {
            let refused = service.tool(tool, input).await;
            assert_eq!(error_of(&refused), "unsupported", "{tool}: {refused}");
            // Refused by the gate of the dispatcher (which says Windows), not by the fence.
            let words = refused["error"]["message"].as_str().unwrap_or_default();
            assert!(words.contains("Windows"), "{tool}: {refused}");
        }
        assert_eq!(service.more_than_reading(), [""; 0], "a refused call reached the engine");
        assert!(service.fake.typed(&id).is_empty());
        service.stopped().await.unwrap();
    }

    #[tokio::test(start_paused = true)]
    async fn a_tool_called_over_stdio_that_windows_does_not_list_is_refused_with_unsupported_and_reaches_nothing()
     {
        let service = running(Profile::Local, "stdio-unlisted", |_, _| {}).await;
        let id = service.fake.add_terminal(json!({}));
        // The tools that the stdio list of Windows leaves out, by name (they are the tools of the table's complement).
        let unlisted: Vec<&str> = tenawa_core::TOOLS
            .iter()
            .filter(|spec| !spec.listed_on_windows())
            .map(|spec| spec.name)
            .collect();
        assert_eq!(unlisted, ["accounts", "engine_call", "file_link"]);
        // Called by name as the caller `stdio` (what the stdio server names itself), each with a well-formed input:
        // the gate comes after the input check.
        let called = [
            ("file_link", json!({"action": "download", "id": id, "path": "a.txt"})),
            ("engine_call", json!({"function": "terminal.send", "args": {}})),
            ("accounts", json!({})),
        ];
        for (tool, input) in called {
            assert!(unlisted.contains(&tool), "{tool}");
            let answer = service.ask("call", json!({"caller": "stdio", "tool": tool, "input": input})).await;
            assert_eq!(error_of(&answer), "unsupported", "{tool}: {answer}");
            let words = answer["error"]["message"].as_str().unwrap_or_default();
            assert!(words.contains("Windows"), "{tool}: {answer}");
        }
        assert_eq!(service.more_than_reading(), [""; 0], "a refused call reached the engine");
        assert!(service.fake.typed(&id).is_empty());
        // `file_link` is not listed, and called by name its reading action is still answered while the others
        // are refused (the gate reads the table by action, not the list).
        let status = service
            .ask("call", json!({"caller": "stdio", "tool": "file_link", "input": {"action": "status", "request": "nothing"}}))
            .await;
        // (It passed the gate: what stdio is told is the tool's own sentence about who file links are for.)
        let words = status["error"]["message"].as_str().unwrap_or_default();
        assert!(words.starts_with("File links are made for") && !words.contains("Windows"), "{status}");
        // A reading tool that is listed answers as the same caller.
        let looked = service.ask("call", json!({"caller": "stdio", "tool": "overview", "input": {}})).await;
        assert_eq!(looked["ok"], true, "{looked}");
        service.stopped().await.unwrap();
    }

    #[tokio::test(start_paused = true)]
    async fn a_named_other_host_is_host_unknown_under_the_local_profile() {
        let service = running(Profile::Local, "other-host", |_, _| {}).await;
        let named = service.tool("overview", json!({"host": "elsewhere"})).await;
        assert_eq!(error_of(&named), "host_unknown", "{named}");
        // And its own name is no other computer.
        let own = service.tool("overview", json!({"host": "box"})).await;
        assert_eq!(own["ok"], true, "{own}");
        service.stopped().await.unwrap();
    }

    /// A configuration whose start can only fail, and that shows when it was tried: on Unix the program
    /// is a script that leaves a line in the file `tries` of the folder and fails (the login shell has the
    /// folder for a home, so that it reads nobody's profile, and no engine program of the computer is
    /// ever run); on Windows the socket of the configuration is not the path of a pipe, which the start refuses
    /// before it looks for a program, so that nothing is run at all.
    fn engine_that_cannot_start(folder: &Path, config: &mut EngineConfig) {
        #[cfg(unix)]
        {
            let program = folder.join("engine");
            let script = format!("#!/bin/sh\necho tried >> '{}'\nexit 1\n", folder.join("tries").display());
            tenawa_testkit::write_program(&program, &script).unwrap();
            config.program = program;
            config.env = [("HOME".to_string(), folder.display().to_string())].into();
        }
        #[cfg(not(unix))]
        {
            let _ = (folder, config);
        }
    }

    /// How many times the program of [`engine_that_cannot_start`] was run (always 0 where it cannot be).
    fn starts_tried(service: &Running) -> usize {
        fs::read_to_string(service._folder.0.join("tries")).map_or(0, |tries| tries.lines().count())
    }

    #[tokio::test]
    async fn under_the_local_profile_the_engine_is_started_when_and_only_when_the_setting_says_self() {
        // The setting says the service starts the engine, and the engine is down. The first round of the
        // engine job runs before the service listens, so by the time it is ready the start was tried (and
        // here it fails, which is how it is seen).
        let service = running_with(Profile::Local, "start-self", engine_that_cannot_start, |store, fake| {
            store.update_settings(|settings| settings.engine_start = Some(EngineStart::Own)).unwrap();
            fake.set_down(true);
        })
        .await;
        let said = service.said.text();
        assert_eq!(said.matches("The engine could not be started: ").count(), 1, "{said}");
        // Where the program can be run, it was run: the start was really tried, not only said.
        #[cfg(unix)]
        assert!(starts_tried(&service) >= 1, "the start command was not run: {said}");
        // The sentence of where to choose belongs to an engine that nobody was asked about.
        assert!(!said.contains("nothing was chosen"), "{said}");
        // It is the last error, with the engine's own words.
        let status = service.ask("status", json!({})).await;
        assert!(
            status["result"]["last_error"]["message"]
                .as_str()
                .is_some_and(|words| words.starts_with("The engine could not be started: ")),
            "{status}"
        );
        service.stopped().await.unwrap();
    }

    #[tokio::test(start_paused = true)]
    async fn nothing_is_started_when_no_choice_or_the_choice_external_was_made() {
        // (shape, what the settings say, whether the sentence of where to choose is said)
        let cases = [
            (Profile::Local, None, true),
            (Profile::Local, Some(EngineStart::External), false),
            (Profile::Full, None, false),
            (Profile::Full, Some(EngineStart::External), false),
        ];
        for (number, (profile, setting, says_where)) in cases.into_iter().enumerate() {
            let service = running_with(
                profile,
                &format!("start-not-chosen-{number}"),
                engine_that_cannot_start,
                |store, fake| {
                    store.update_settings(|settings| settings.engine_start = setting).unwrap();
                    fake.set_down(true);
                },
            )
            .await;
            // Hours of rounds, one every few seconds: nothing is tried in any of them.
            service.let_the_jobs_run().await;
            let said = service.said.text();
            assert!(
                !said.contains("could not be started") && !said.contains("started the engine"),
                "{profile:?} {setting:?}: {said}"
            );
            assert_eq!(starts_tried(&service), 0, "{profile:?} {setting:?}: a start command was run");
            // The sentence is the one thing that is said, and only once, for as long as the engine is away.
            let sentence = crate::upkeep::where_to_choose(&service.store.settings_path());
            assert_eq!(
                said.matches(&sentence).count(),
                usize::from(says_where),
                "{profile:?} {setting:?}: {said}"
            );
            let status = service.ask("status", json!({})).await;
            assert_eq!(
                status["result"]["last_error"]["message"].as_str() == Some(sentence.as_str()),
                says_where,
                "{profile:?} {setting:?}: {status}"
            );
            service.stopped().await.unwrap();
        }
    }

    /// The one function that runs a start (`upkeep::engine_round`) starts nothing unless the setting says `self`,
    /// whoever calls it, and runs the start when it does (the program of the configuration can only fail).
    #[tokio::test]
    async fn the_start_of_the_engine_is_run_only_when_the_setting_says_self() {
        let folder = Folder(scratch("start-by-setting"));
        fs::create_dir_all(&folder.0).unwrap();
        let mut config = EngineConfig {
            socket: folder.0.join("engine.sock"),
            program: PathBuf::from("hc"),
            login_shell: PathBuf::from("/bin/sh"),
            env: Default::default(),
            start: EngineStart::External,
        };
        engine_that_cannot_start(&folder.0, &mut config);
        let tries = || fs::read_to_string(folder.0.join("tries")).map_or(0, |tries| tries.lines().count());
        for setting in [None, Some(EngineStart::External)] {
            let started = crate::upkeep::engine_round(&config, setting, Duration::from_secs(20)).await;
            assert!(matches!(started, Ok(None)), "{setting:?}: {started:?}");
            assert_eq!(tries(), 0, "{setting:?}: a start command was run");
        }
        let started =
            crate::upkeep::engine_round(&config, Some(EngineStart::Own), Duration::from_secs(20)).await;
        assert!(started.is_err(), "{started:?}");
        // (Windows refuses the socket of this configuration, which is not the path of a pipe, before it looks for
        // a program: nothing is run there, and the start is an error all the same.)
        #[cfg(unix)]
        assert_eq!(tries(), 1);
    }

    #[test]
    fn the_sentences_of_the_engine_job_say_what_the_code_knows() {
        use crate::upkeep::{started_line, where_to_choose};
        assert_eq!(
            where_to_choose(Path::new("a-folder").join("settings.toml").as_path()),
            format!(
                "The engine is not running and nothing was chosen about starting it: tenawa starts the engine only when `engine_start` is set to `\"self\"` in the settings file {} (add the line `engine_start = \"self\"` if there is none; the line stands at the top of the file, before any `[section]`). Nothing was started.",
                Path::new("a-folder").join("settings.toml").display()
            )
        );
        assert_eq!(started_line(None), "started the engine (engine_start is `self`)");
        assert_eq!(
            started_line(Some(Path::new("a-folder"))),
            "started the engine (engine_start is `self`): `herdr-core.exe` was found in a-folder on PATH"
        );
    }

    #[tokio::test]
    async fn a_joined_place_does_not_serve_under_the_local_profile() {
        let folder = Folder(scratch("joined-local"));
        let process = process_in(&folder.0);
        {
            let dirs = process.dirs().unwrap();
            let store = Store::open(&dirs).unwrap();
            store
                .update_settings(|settings| {
                    settings.role = Some(Role::Member);
                    settings.main_address = Some("https://main.example".to_string());
                })
                .unwrap();
        }
        let (seam, _connections, _stop) = handed_in();
        let said = Said::default();
        let log = Log::to(said.clone(), Arc::new(SystemClock));
        let ended =
            tokio::time::timeout(Duration::from_secs(20), serve(&process, log, &*seam, Profile::Local))
                .await
                .expect("a joined computer was served instead of refused");
        let error = ended.unwrap_err();
        assert!(matches!(error, ServeError::JoinedPlace), "{error}");
        let words = error.to_string();
        assert!(
            words.contains("joined to a main computer") && words.contains("serves only this computer"),
            "{words}"
        );
        // Nothing was listened on, and nothing is left to clean but what it made itself.
        assert!(seam.connections.lock().unwrap().is_some(), "it listened");
        assert!(!said.text().contains("service ready"), "{}", said.text());
        // The same place under the full profile is served (as a joined computer).
        let (seam, _connections, stop) = handed_in();
        let said = Said::default();
        let log = Log::to(said.clone(), Arc::new(SystemClock));
        let service = tokio::spawn({
            let process = process.clone();
            async move { serve(&process, log, &*seam, Profile::Full).await }
        });
        let ready = async {
            while !said.text().contains("service ready") {
                assert!(!service.is_finished(), "{}", said.text());
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        };
        tokio::time::timeout(Duration::from_secs(60), ready).await.expect("not ready");
        assert!(said.text().contains("joined to a main computer"), "{}", said.text());
        stop.send("a stop event").unwrap();
        service.await.unwrap().unwrap();
    }

    #[tokio::test(start_paused = true)]
    async fn the_full_profile_is_what_unix_serves_today() {
        let service = running(Profile::Full, "full", |_, _| {}).await;
        // Every operation of today's full service answers: the ones that are served by the
        // meeting and the one that is for a joined computer say so in their own words, they are
        // not unknown.
        let status = service.ask("status", json!({})).await;
        assert_eq!(status["result"]["link"]["role"], "main", "{status}");
        for op in ["call", "hide", "unhide", "leave", "channel_next", "channel_ack"] {
            let answered = service.ask(op, json!({})).await;
            assert!(!has_no_such_operation(&answered), "{op}: {answered}");
        }
        assert!(service.said.text().contains("(main computer)"), "{}", service.said.text());
        // The jobs and the operations of the assembly are today's lists.
        let root = scratch("full-assembly");
        let store = Store::open(&Dirs { config: root.join("config"), data: root.join("data") }).unwrap();
        let (_trigger, shutdown) = Shutdown::new();
        let assembly = assemble(
            Inputs {
                engine: Arc::new(FakeEngine::new()),
                engine_config: EngineConfig {
                    socket: root.join("engine.sock"),
                    program: PathBuf::from("hc"),
                    login_shell: PathBuf::from("/bin/sh"),
                    env: Default::default(),
                    start: EngineStart::External,
                },
                store,
                agents: AgentSet::builtin().into(),
                host: "box".to_string(),
                home: None,
                senders: tenawa_alerts::Senders::real(Arc::new(FakeEngine::new()), "box".to_string())
                    .unwrap(),
                meeting: Arc::new(Meeting::new(root.join("engine.sock"))),
                joined: None,
                hub: None,
                clock: Arc::new(SystemClock),
                pid: 7,
                log: Log::to(std::io::sink(), Arc::new(SystemClock)),
            },
            &shutdown,
        )
        .unwrap();
        let jobs: Vec<&str> = assembly.jobs.iter().map(|job| job.name).collect();
        assert_eq!(jobs, ["sessions", "retention", "engine", "alerts", "link"]);
        let ops: Vec<&str> = assembly.ops.iter().map(|op| op.name).collect();
        assert_eq!(ops, ["call", "hide", "unhide", "status", "leave", "channel_next", "channel_ack"]);
        assert!(!assembly.dispatcher.local());
        // The rules of the shape: today's.
        assert!(Profile::Full.serves_a_joined_computer());
        assert!(!Profile::Local.serves_a_joined_computer());
        // The full profile asks the operating system whether a holder is there.
        #[cfg(unix)]
        {
            let me = tenawa_capture::Holder::new(std::process::id());
            let gone = tenawa_capture::Holder::new(2_000_000_000);
            assert!(Profile::Full.holder_alive(&me) && !Profile::Full.holder_alive(&gone));
            assert!(Profile::Local.holder_alive(&gone));
        }
        let _ = fs::remove_dir_all(&root);
        service.stopped().await.unwrap();
    }

    // --- the outside entrance and the alerts of the local profile (decision 0118)

    /// One HTTP request to the entrance: the status and the body.
    async fn entrance_request(
        address: SocketAddr,
        method: &str,
        path: &str,
        headers: &[(&str, &str)],
        body: &str,
    ) -> (u16, String) {
        let mut stream = tokio::net::TcpStream::connect(address).await.unwrap();
        let mut head = format!("{method} {path} HTTP/1.1\r\nHost: {address}\r\nConnection: close\r\n");
        for (name, value) in headers {
            head.push_str(&format!("{name}: {value}\r\n"));
        }
        head.push_str(&format!("Content-Length: {}\r\n\r\n{body}", body.len()));
        stream.write_all(head.as_bytes()).await.unwrap();
        let mut answer = Vec::new();
        tokio::time::timeout(Duration::from_secs(60), stream.read_to_end(&mut answer))
            .await
            .expect("the entrance never answered")
            .unwrap();
        let answer = String::from_utf8_lossy(&answer).into_owned();
        let status = answer.split(' ').nth(1).and_then(|status| status.parse().ok()).unwrap_or_default();
        (status, answer.split_once("\r\n\r\n").map(|(_, body)| body.to_string()).unwrap_or_default())
    }

    /// One MCP request with `key`: the JSON-RPC answer (the last event of an event stream).
    async fn mcp(
        address: SocketAddr,
        key: &str,
        method: &str,
        tool: Option<&str>,
        mut params: Value,
    ) -> Value {
        const PROTOCOL: &str = "2026-07-28";
        params["_meta"] = json!({
            "io.modelcontextprotocol/protocolVersion": PROTOCOL,
            "io.modelcontextprotocol/clientInfo": {"name": "tenawa-test", "version": "0"},
            "io.modelcontextprotocol/clientCapabilities": {},
        });
        let body = json!({"jsonrpc": "2.0", "id": 1, "method": method, "params": params}).to_string();
        let bearer = format!("Bearer {key}");
        let mut headers = vec![
            ("Content-Type", "application/json"),
            ("Accept", "application/json, text/event-stream"),
            ("MCP-Protocol-Version", PROTOCOL),
            ("Mcp-Method", method),
            ("Authorization", bearer.as_str()),
        ];
        if let Some(tool) = tool {
            headers.push(("Mcp-Name", tool));
        }
        let (status, text) = entrance_request(address, "POST", "/", &headers, &body).await;
        assert_eq!(status, 200, "{method}");
        let data = text.lines().rev().find_map(|line| line.strip_prefix("data:")).unwrap_or(&text);
        serde_json::from_str(data.trim()).unwrap()
    }

    /// The names that `tools/list` gives the key.
    async fn listed(address: SocketAddr, key: &str) -> Vec<String> {
        let answer = mcp(address, key, "tools/list", None, json!({})).await;
        let tools = answer["result"]["tools"].as_array().unwrap();
        tools.iter().map(|tool| tool["name"].as_str().unwrap().to_string()).collect()
    }

    /// A tool called through the entrance: whether it is an error, and what it answered.
    async fn outside(address: SocketAddr, key: &str, tool: &str, arguments: Value) -> (bool, Value) {
        let params = json!({"name": tool, "arguments": arguments});
        let answer = mcp(address, key, "tools/call", Some(tool), params).await;
        let result = &answer["result"];
        assert!(result.is_object(), "{tool}: {answer}");
        (result["isError"] == true, result["structuredContent"].clone())
    }

    /// Where the entrance listens, as the service says it.
    async fn listening(service: &Running) -> Option<SocketAddr> {
        let answer = service.ask("remote", json!({})).await;
        assert_eq!(answer["ok"], true, "{answer}");
        answer["result"]["listening"].as_str().map(|address| address.parse().unwrap())
    }

    async fn listening_at_last(service: &Running) -> SocketAddr {
        for _ in 0..1000 {
            if let Some(address) = listening(service).await {
                return address;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        panic!("the entrance never listened: {}", service.said.text());
    }

    /// A key of `level`, made through the inside channel: the key.
    async fn key_of(service: &Running, level: &str) -> String {
        let made = service.ask("key_new", json!({"name": format!("app-{level}"), "level": level})).await;
        assert_eq!(made["ok"], true, "a key could not be made");
        made["result"]["key"].as_str().unwrap().to_string()
    }

    /// A session in which an agent reports `state`, as the fake engine is told of it.
    fn agent_terminal(name: &str, state: &str) -> Value {
        json!({"name": name, "status": {"state": state},
            "foreground": {"name": "claude", "argv": ["claude"], "cwd": "/work", "pid": 7}})
    }

    fn any_port(store: &Store) {
        store.update_settings(|settings| settings.remote.port = 0).unwrap();
    }

    #[tokio::test]
    async fn the_entrance_of_the_local_profile_opens_for_a_key_on_loopback_and_takes_no_request_to_join() {
        let service = running(Profile::Local, "entrance", |store, _| any_port(store)).await;
        // Nothing to serve yet: nothing listens. (The service says so when it first looks.)
        for _ in 0..1000 {
            if service.said.text().contains("until there is something to serve") {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert!(service.said.text().contains("until there is something to serve"), "{}", service.said.text());
        assert_eq!(listening(&service).await, None);
        let key = key_of(&service, "view").await;
        let address = listening_at_last(&service).await;
        assert_eq!(address.ip().to_string(), "127.0.0.1");
        // The line of joined computers is not there: a request to join is answered as an address that takes
        // none, with and without a token, and nothing waits for a person.
        let ask = json!({"ask": "join", "host": "other"}).to_string();
        for path in ["/link", "/link/file"] {
            let (status, _) =
                entrance_request(address, "POST", path, &[("Content-Type", "application/json")], &ask).await;
            assert_eq!(status, 404, "{path}");
        }
        let waiting = service.ask("pending", json!({})).await;
        assert_eq!(waiting["result"]["requests"], json!([]), "{waiting}");
        // The key opens what it opens everywhere.
        assert!(listed(address, &key).await.contains(&"overview".to_string()));
        service.stopped().await.unwrap();
    }

    #[tokio::test]
    async fn the_entrance_of_the_local_profile_stays_closed_when_the_settings_switch_it_off() {
        let service = running(Profile::Local, "entrance-off", |store, _| {
            store
                .update_settings(|settings| {
                    settings.remote.port = 0;
                    settings.remote.enabled = Some(false);
                })
                .unwrap();
        })
        .await;
        let made = service.ask("key_new", json!({"name": "app", "level": "full"})).await;
        assert_eq!(made["ok"], true, "a key could not be made");
        assert_eq!(made["result"]["address"], Value::Null);
        for _ in 0..1000 {
            if service.said.text().contains("`remote.enabled` is false") {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert!(service.said.text().contains("`remote.enabled` is false"), "{}", service.said.text());
        assert_eq!(listening(&service).await, None);
        service.stopped().await.unwrap();
    }

    #[tokio::test]
    async fn an_outside_caller_of_the_local_profile_is_held_to_its_level_and_the_table_and_sees_nothing_hidden()
     {
        let service = running(Profile::Local, "outside", |store, _| any_port(store)).await;
        let shown = service.fake.add_terminal(agent_terminal("shown", "idle"));
        let hidden = service.fake.add_terminal(agent_terminal("secret-name", "idle"));
        let done = service.ask("hide", json!({"id": hidden})).await;
        assert_eq!(done["ok"], true, "{done}");
        let view = key_of(&service, "view").await;
        let address = listening_at_last(&service).await;
        let full = key_of(&service, "full").await;
        let reading = [
            "overview",
            "my_turn",
            "look",
            "whats_new",
            "history",
            "find_conversations",
            "engine_functions",
            "alert_targets",
        ];
        assert_eq!(listed(address, &view).await, reading);
        let table: Vec<&str> =
            tenawa_core::TOOLS.iter().filter(|spec| spec.listed_on_windows()).map(|spec| spec.name).collect();
        assert_eq!(table.len(), 18);
        assert_eq!(listed(address, &full).await, table);
        let (refused, said) = outside(address, &view, "say", json!({"id": shown, "text": "x"})).await;
        assert!(refused && said["error"] == "forbidden_level", "{said}");
        assert_eq!(service.sent_to(), [""; 0], "a `view` caller typed");
        // A tool outside the table is refused to a `full` caller too.
        let (refused, said) = outside(address, &full, "accounts", json!({})).await;
        assert!(refused && said["error"] == "unsupported", "{said}");
        // The hidden session is one that is not there.
        let (_, rows) = outside(address, &full, "overview", json!({})).await;
        let rows = rows.to_string();
        assert!(rows.contains("shown") && !rows.contains("secret-name"), "{rows}");
        for (tool, input) in [("look", json!({"id": hidden})), ("say", json!({"id": hidden, "text": "x"}))] {
            let (refused, said) = outside(address, &full, tool, input).await;
            assert!(refused && said["error"] == "not_found", "{tool}: {said}");
        }
        for tool in ["history", "whats_new", "my_turn"] {
            let (_, said) = outside(address, &full, tool, json!({})).await;
            assert!(!said.to_string().contains("secret-name"), "{tool}: {said}");
        }
        assert_eq!(service.sent_to(), [""; 0], "something was typed into a session");
        // And a `full` caller types into the one that is shown.
        let (refused, said) = outside(address, &full, "say", json!({"id": shown, "text": "hello"})).await;
        assert!(!refused, "{said}");
        assert_eq!(service.sent_to(), [shown.as_str()]);
        service.stopped().await.unwrap();
    }

    /// A receiver of webhooks on this computer: its address, and the bodies that came.
    async fn receiver() -> (String, Arc<Mutex<Vec<String>>>) {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}/in", listener.local_addr().unwrap());
        let bodies = Arc::new(Mutex::new(Vec::new()));
        let kept = bodies.clone();
        tokio::spawn(async move {
            while let Ok((mut stream, _)) = listener.accept().await {
                let kept = kept.clone();
                tokio::spawn(async move {
                    let mut request = Vec::new();
                    let mut part = [0_u8; 4096];
                    loop {
                        let read = stream.read(&mut part).await.unwrap_or_default();
                        request.extend_from_slice(&part[..read]);
                        let text = String::from_utf8_lossy(&request).into_owned();
                        let Some((head, body)) = text.split_once("\r\n\r\n") else {
                            if read == 0 { break } else { continue }
                        };
                        let length = head
                            .lines()
                            .find_map(|line| {
                                line.to_ascii_lowercase().strip_prefix("content-length:").map(str::to_string)
                            })
                            .and_then(|length| length.trim().parse::<usize>().ok())
                            .unwrap_or_default();
                        if body.len() >= length || read == 0 {
                            kept.lock().unwrap().push(body.to_string());
                            break;
                        }
                    }
                    let _ = stream.write_all(b"HTTP/1.1 204 No Content\r\nConnection: close\r\n\r\n").await;
                });
            }
        });
        (url, bodies)
    }

    #[tokio::test]
    async fn the_local_profile_posts_an_alert_to_a_webhook_at_once_and_none_of_a_hidden_session() {
        let service = running(Profile::Local, "webhook", |_, _| {}).await;
        let (url, bodies) = receiver().await;
        let shown = service.fake.add_terminal(agent_terminal("shown-name", "working"));
        let hidden = service.fake.add_terminal(agent_terminal("secret-name", "working"));
        let done = service.ask("hide", json!({"id": hidden})).await;
        assert_eq!(done["ok"], true, "{done}");
        let added =
            service.tool("alert_targets", json!({"action": "add", "kind": "webhook", "value": url})).await;
        assert_eq!(added["ok"], true, "{added}");
        // The hidden one first: by the time the other's alert is there, one of it would be too.
        service.fake.set_status(&hidden, Some(json!({"state": "blocked"})));
        service.fake.set_status(&shown, Some(json!({"state": "blocked"})));
        // The alert is waited for, not how fast it came: that the change subscription passes the fence is shown by
        // the test of the fence.
        for _ in 0..1500 {
            if !bodies.lock().unwrap().is_empty() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        tokio::time::sleep(Duration::from_secs(1)).await;
        let said = bodies.lock().unwrap().join("\n");
        assert!(said.contains("shown-name") && said.contains("needs_you"), "no alert arrived: {said}");
        assert!(!said.contains("secret-name"), "{said}");
        service.stopped().await.unwrap();
    }

    /// The senders of the local profile are real ones: a test message that is asked for reaches a webhook. (Not the
    /// watcher's way: nothing here waits for an answer, so only the sender that the tool was given is used.)
    #[tokio::test]
    async fn the_local_profile_sends_a_test_message_to_a_webhook_when_it_is_asked() {
        let service = running(Profile::Local, "test-message", |_, _| {}).await;
        let (url, bodies) = receiver().await;
        let added =
            service.tool("alert_targets", json!({"action": "add", "kind": "webhook", "value": url})).await;
        let target = added["result"]["target"]["target_id"].clone();
        let tried = service.tool("alert_targets", json!({"action": "test", "target_id": target})).await;
        assert_eq!(tried["result"]["ok"], true, "{tried}");
        let said = bodies.lock().unwrap().join("\n");
        assert!(said.contains("tenawa test"), "no test message arrived: {said}");
        service.stopped().await.unwrap();
    }

    /// An alert for a `terminal` target is typed into that session through `terminal.send`, over the fence. (The
    /// watcher's way: no test message is asked for, so the senders of the tool play no part.)
    #[tokio::test]
    async fn the_local_profile_types_an_alert_into_the_session_that_is_a_target() {
        let service = running(Profile::Local, "typed-alert", |_, _| {}).await;
        let director = service.fake.add_terminal(agent_terminal("director", "idle"));
        let worker = service.fake.add_terminal(agent_terminal("worker", "working"));
        let add = json!({"action": "add", "kind": "terminal", "value": director});
        let added = service.tool("alert_targets", add).await;
        assert_eq!(added["ok"], true, "{added}");
        service.fake.set_status(&worker, Some(json!({"state": "blocked"})));
        let typed = || {
            let sent = service.fake.calls_of("terminal.send");
            sent.into_iter().find(|params| params["terminal"] == json!(director))
        };
        for _ in 0..1500 {
            if typed().is_some() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        let line = typed().expect("no alert was typed into the session").to_string();
        assert!(line.contains("[tenawa") && line.contains(&format!("box/{worker}")), "{line}");
        service.stopped().await.unwrap();
    }
}
