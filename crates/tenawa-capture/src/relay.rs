//! Attach a window to a session and relay everything between them, unchanged
//! in both directions, until the session ends, this side detaches or the
//! window goes away.
//!
//! The same function serves a captured window, `tenawa attach <id>` and
//! `tenawa run <command>`: what to do with the session afterwards is the
//! caller's decision, the relay only says why it ended ([`RelayEnd`]).
//!
//! While a relay runs the window's terminal is in raw mode: no echo, no line
//! editing, no key is acted on here. Its previous mode is restored on every
//! way out.

use crate::window::{Window, WindowEvents, WindowNote, WindowNotifier, size_of};
use std::fs::File;
use std::io::{self, Write};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::thread;
use std::time::Duration;
use tenawa_engine::{AttachEnd, AttachEvent, AttachInput, AttachRequest, Attachment, Engine, EngineError};
use tokio::sync::{mpsc, oneshot};
use tokio::time::{Instant, sleep_until, timeout};

/// The engine's word for "the program ended by itself".
const REASON_EXITED: &str = "exited";

/// How many chunks may wait in each direction before the faster side is
/// made to wait for the slower one.
const QUEUE: usize = 32;

/// How long a window may take nothing at all of the last output, once the
/// session is over, before the relay lets go of it (a window that is stuck
/// must not hold the process). A window that keeps taking output, however
/// slowly, gets all of it.
const WINDOW_STUCK_LIMIT: Duration = Duration::from_secs(2);

/// How much is written to the window at a time, so that a slow window is
/// seen to take output long before a whole chunk is through.
const DRAW_SLICE: usize = 1024;

/// How long the engine may leave typed keys or a size change untaken before
/// the stream counts as lost. Without this a window attached to an engine
/// that hangs could never be closed: the relay would wait on the engine
/// instead of noticing the window.
const ENGINE_STUCK_LIMIT: Duration = Duration::from_secs(10);

/// How long the engine may take to confirm a detach before this side simply
/// leaves.
const DETACH_LIMIT: Duration = Duration::from_secs(2);

/// Written to the window when its session was cut off instead of ending by
/// itself, because a program that could not tidy up may have left the
/// window in a state the next shell cannot use: soft reset, mouse reporting,
/// focus reporting and bracketed paste off, application cursor keys off,
/// back from the full screen, cursor visible, plain colors, a fresh line.
const TIDY_WINDOW: &[u8] = b"\x1b[!p\x1b[?1000l\x1b[?1002l\x1b[?1003l\x1b[?1004l\x1b[?1006l\x1b[?2004l\
\x1b[?1l\x1b[?1049l\x1b[?25h\x1b[0m\r\n";

/// How to relay.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RelayOptions {
    /// A key that leaves the session without ending it, instead of being
    /// typed into it (for example `0x1c`, Ctrl+\). `None`: every key is
    /// typed into the session (a captured window has no such key).
    pub detach_key: Option<u8>,
}

/// Why a relay is over.
#[derive(Debug, Clone, PartialEq)]
pub enum RelayEnd {
    /// The session's program ended. `exit_code` is what a shell would report
    /// for it ([`exit_code_for`]); `end` is what the engine said.
    Exited { exit_code: u8, end: AttachEnd },
    /// This side left; the session keeps running.
    Detached,
    /// The window went away; the session is as it was.
    WindowGone,
    /// The connection to the engine was lost; the session may still run.
    Lost { error: EngineError },
}

/// Why a relay could not start. Nothing about the window was changed.
#[derive(Debug, thiserror::Error)]
pub enum RelayError {
    /// The engine did not open the stream.
    #[error(transparent)]
    Engine(#[from] EngineError),
    /// The window could not be used as a terminal.
    #[error("the window cannot be used: {0}")]
    Window(#[from] io::Error),
}

/// Attach `window` to the session `session` and relay until the session
/// ends, this side detaches, or the window goes away. The session gets the
/// window's size.
pub async fn attach_window<E: Engine + ?Sized>(
    engine: &E,
    session: &str,
    window: &mut Window,
    options: &RelayOptions,
) -> Result<RelayEnd, RelayError> {
    let (cols, rows) = window.size()?;
    let attachment = engine.attach(AttachRequest::new(session, cols, rows)).await?;
    relay(attachment, window, options).await
}

/// Relay between an open attach stream and `window` until one of them is
/// over. Bytes pass unchanged both ways; size changes of the window are
/// forwarded.
pub async fn relay(
    attachment: Attachment,
    window: &mut Window,
    options: &RelayOptions,
) -> Result<RelayEnd, RelayError> {
    // Restored when this function returns, whichever way.
    let _raw_mode = window.enter_raw()?;
    let mut tty = window.tty().try_clone()?;
    let screen = window.tty().try_clone()?;
    let notifier = window.notifier();
    let session = attachment.input();

    // Reading and writing a terminal can block, so each has its own thread:
    // the window's keyboard thread, and one that draws for this relay.
    let WindowEvents { notes, keys } = window.events()?;
    let (output, printed) = mpsc::channel(QUEUE);
    let (flushed_sender, flushed) = oneshot::channel();
    let drawn = Arc::new(AtomicU64::new(0));
    let drawn_by_thread = drawn.clone();
    thread::Builder::new()
        .name("window-screen".to_string())
        .spawn(move || draw(screen, printed, &notifier, &drawn_by_thread, flushed_sender))?;
    // The stream is read in a task of its own: taking output and giving the
    // engine credit for it must never be interrupted halfway.
    let (ended_sender, mut ended) = oneshot::channel();
    let pump = tokio::spawn(pump_output(attachment, output, ended_sender));

    // Set once this side asked to leave: the engine confirms, or time is up.
    let mut leave_by: Option<Instant> = None;
    let stop = loop {
        let leaving = leave_by.is_some();
        tokio::select! {
            biased;
            note = notes.recv() => match note {
                // (The window holds a sender itself: the queue never closes.)
                Some(WindowNote::Gone) | None => break Stop::WindowGone,
                Some(WindowNote::Resized) => {
                    if let Ok((cols, rows)) = size_of(&tty)
                        && !taken(session.resize(cols, rows)).await
                    {
                        break Stop::Stream(engine_stuck());
                    }
                }
            },
            end = &mut ended => match end {
                Ok(end) => break Stop::Stream(end),
                // The screen thread gave up: the window takes nothing any more.
                Err(_) => break Stop::WindowGone,
            },
            typed = keys.recv(), if !leaving => match typed {
                Some(typed) => match type_keys(&session, &typed, options.detach_key).await {
                    Typed::All => {}
                    Typed::UpToDetachKey => leave_by = Some(Instant::now() + DETACH_LIMIT),
                    Typed::EngineStuck => break Stop::Stream(engine_stuck()),
                },
                None => break Stop::WindowGone,
            },
            () = sleep_until(leave_by.unwrap_or_else(Instant::now)), if leaving => {
                break Stop::Stream(AttachEnd::Detached);
            }
        }
    };
    // Ends the stream if it is still open (the session itself is not touched).
    pump.abort();

    let end = match stop {
        Stop::WindowGone => return Ok(RelayEnd::WindowGone),
        Stop::Stream(end) => end,
    };
    // Everything the session printed reaches the window before anything else.
    let all_drawn = all_drawn(flushed, &drawn).await;
    let ended_by_itself =
        matches!(&end, AttachEnd::Closed { reason: Some(reason), .. } if reason == REASON_EXITED);
    // (A window that stopped taking output would block this write too.)
    if !ended_by_itself && all_drawn {
        let _ = tty.write_all(TIDY_WINDOW);
    }
    Ok(match end {
        AttachEnd::Closed { exit_code, signal, .. } => {
            RelayEnd::Exited { exit_code: exit_code_for(exit_code, signal), end }
        }
        AttachEnd::Detached => RelayEnd::Detached,
        AttachEnd::Lost { error } => RelayEnd::Lost { error },
    })
}

/// Why the relay loop stopped.
enum Stop {
    WindowGone,
    Stream(AttachEnd),
}

/// The exit code a shell reports for a program that ended this way: its own
/// exit code (the low byte), else 128 plus the signal that ended it, else 1.
pub fn exit_code_for(exit_code: Option<i64>, signal: Option<i64>) -> u8 {
    if let Some(code) = exit_code {
        return u8::try_from(code.rem_euclid(256)).unwrap_or(u8::MAX);
    }
    match signal {
        Some(signal) if signal > 0 => u8::try_from(signal.saturating_add(128)).unwrap_or(u8::MAX),
        _ => 1,
    }
}

/// What became of some typed keys.
enum Typed {
    /// All of them went to the session.
    All,
    /// Those before the detach key went to the session; this side asked to leave.
    UpToDetachKey,
    /// The engine does not take them.
    EngineStuck,
}

/// Type `keys` into the session. With a detach key: the keys before it are
/// typed, then this side asks to leave.
async fn type_keys(session: &AttachInput, keys: &[u8], detach_key: Option<u8>) -> Typed {
    let detach_at = detach_key.and_then(|key| keys.iter().position(|byte| *byte == key));
    let keys = &keys[..detach_at.unwrap_or(keys.len())];
    if !keys.is_empty() && !taken(session.write(keys)).await {
        return Typed::EngineStuck;
    }
    if detach_at.is_none() {
        return Typed::All;
    }
    if taken(session.detach()).await { Typed::UpToDetachKey } else { Typed::EngineStuck }
}

/// Hand something to the engine side of the stream. `false` when the engine
/// has not taken it within [`ENGINE_STUCK_LIMIT`]. (A stream that is already
/// over refuses at once, which is fine: its end arrives by itself.)
async fn taken(handing_over: impl Future<Output = Result<(), EngineError>>) -> bool {
    timeout(ENGINE_STUCK_LIMIT, handing_over).await.is_ok()
}

/// The end of a stream whose engine no longer takes anything.
fn engine_stuck() -> AttachEnd {
    let reason = format!("the engine took no input for {ENGINE_STUCK_LIMIT:?}");
    AttachEnd::Lost { error: EngineError::Down { reason } }
}

/// Engine to window: output in order, then why the stream ended.
async fn pump_output(
    mut attachment: Attachment,
    output: mpsc::Sender<Vec<u8>>,
    ended: oneshot::Sender<AttachEnd>,
) {
    loop {
        match attachment.next().await {
            AttachEvent::Output(bytes) => {
                if output.send(bytes).await.is_err() {
                    return;
                }
            }
            AttachEvent::Resize { .. } => {}
            AttachEvent::End(end) => {
                let _ = ended.send(end);
                return;
            }
        }
    }
}

/// Wait until the window has everything the session printed. `false` when
/// it has not and never will: the window is gone, or it took nothing at all
/// for [`WINDOW_STUCK_LIMIT`]. (`drawn` counts what it has taken so far.)
async fn all_drawn(mut flushed: oneshot::Receiver<()>, drawn: &AtomicU64) -> bool {
    loop {
        let before = drawn.load(Ordering::Relaxed);
        match timeout(WINDOW_STUCK_LIMIT, &mut flushed).await {
            Ok(everything_out) => return everything_out.is_ok(),
            Err(_) if drawn.load(Ordering::Relaxed) == before => return false,
            // Slow, but taking output: stay.
            Err(_) => {}
        }
    }
}

/// The screen thread: what the session prints, as it prints it. It counts
/// what the window has taken, reports a window that takes nothing any more,
/// and says when everything is out.
fn draw(
    mut screen: File,
    mut printed: mpsc::Receiver<Vec<u8>>,
    notifier: &WindowNotifier,
    drawn: &AtomicU64,
    flushed: oneshot::Sender<()>,
) {
    while let Some(bytes) = printed.blocking_recv() {
        for slice in bytes.chunks(DRAW_SLICE) {
            if screen.write_all(slice).is_err() {
                notifier.gone();
                return;
            }
            drawn.fetch_add(u64::try_from(slice.len()).unwrap_or(u64::MAX), Ordering::Relaxed);
        }
    }
    let _ = flushed.send(());
}
