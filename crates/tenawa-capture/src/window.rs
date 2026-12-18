//! The window: the real terminal a person is looking at.
//!
//! A [`Window`] is one open terminal device plus a small queue of notes about
//! it ("its size changed", "it is gone"). Nothing here finds the terminal or
//! listens to the process on its own: the entry point opens the terminal
//! ([`controlling_terminal`]) and says whether the process's signals speak
//! for this window ([`Window::follow_process_signals`]).

#[cfg(unix)]
use rustix::termios::{self, OptionalActions, Termios};
use std::fs::File;
#[cfg(unix)]
use std::fs::OpenOptions;
use std::io;
#[cfg(unix)]
use std::io::{ErrorKind, Read};
#[cfg(unix)]
use std::thread;
#[cfg(unix)]
use tokio::runtime::Handle;
#[cfg(unix)]
use tokio::signal::unix::{SignalKind, signal};
use tokio::sync::mpsc;
#[cfg(unix)]
use tokio::task::AbortHandle;

/// The device that always names the terminal a process belongs to.
#[cfg(unix)]
const CONTROLLING_TERMINAL: &str = "/dev/tty";

/// How many chunks of typed keys may wait before the keyboard is left alone
/// until they are taken.
#[cfg(unix)]
const KEY_QUEUE: usize = 32;

/// What every window operation answers on Windows: how a window is read and
/// written there (the console, not a terminal device) is not decided.
#[cfg(windows)]
fn not_yet() -> io::Error {
    io::Error::new(io::ErrorKind::Unsupported, "capturing a window is not supported on Windows yet")
}

/// Open the terminal this process belongs to, for reading and writing. It is
/// the window whatever the standard input and output were redirected to
/// (the capture line runs the command inside a command substitution).
/// An error means the process has no terminal.
#[cfg(unix)]
pub fn controlling_terminal() -> io::Result<File> {
    OpenOptions::new().read(true).write(true).open(CONTROLLING_TERMINAL)
}

/// Windows has no controlling terminal device: not supported yet.
#[cfg(windows)]
pub fn controlling_terminal() -> io::Result<File> {
    Err(not_yet())
}

/// Something that happened to a window.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WindowNote {
    /// Its size changed; the new size is read from the terminal.
    Resized,
    /// It is gone (closed, its application died, the line dropped), or the
    /// process holding it was told to end.
    Gone,
}

/// Tells a [`Window`] what happened to it. Cheap to clone.
#[derive(Debug, Clone)]
pub struct WindowNotifier {
    notes: mpsc::UnboundedSender<WindowNote>,
}

impl WindowNotifier {
    /// The window's size changed.
    pub fn resized(&self) {
        let _ = self.notes.send(WindowNote::Resized);
    }

    /// The window is gone.
    pub fn gone(&self) {
        let _ = self.notes.send(WindowNote::Gone);
    }
}

/// One terminal window.
#[cfg(unix)]
#[derive(Debug)]
pub struct Window {
    tty: File,
    notifier: WindowNotifier,
    notes: mpsc::UnboundedReceiver<WindowNote>,
    /// What is typed in the window; read by one thread for the window's
    /// whole life, started when a relay first needs it.
    keys: Option<mpsc::Receiver<Vec<u8>>>,
    signal_task: Option<AbortHandle>,
}

/// What a relay listens to on a window.
pub(crate) struct WindowEvents<'a> {
    /// What happened to the window.
    pub notes: &'a mut mpsc::UnboundedReceiver<WindowNote>,
    /// What is typed in it. Closed once the window is gone.
    pub keys: &'a mut mpsc::Receiver<Vec<u8>>,
}

#[cfg(unix)]
impl Window {
    /// The window behind an open terminal device (opened for reading and
    /// writing). An error when `tty` is not a terminal.
    pub fn new(tty: File) -> io::Result<Window> {
        if !termios::isatty(&tty) {
            return Err(io::Error::new(io::ErrorKind::InvalidInput, "not a terminal"));
        }
        let (sender, notes) = mpsc::unbounded_channel();
        Ok(Window { tty, notifier: WindowNotifier { notes: sender }, notes, keys: None, signal_task: None })
    }

    /// Let this process's signals speak for the window: "window size
    /// changed" becomes [`WindowNote::Resized`]; "hang-up" and "terminate"
    /// become [`WindowNote::Gone`]. Call it once, inside a tokio runtime,
    /// before anything that can take time: from then on those signals no
    /// longer end the process, they are queued for the relay.
    pub fn follow_process_signals(&mut self) -> io::Result<()> {
        let runtime = Handle::try_current().map_err(io::Error::other)?;
        let _inside = runtime.enter();
        let mut resized = signal(SignalKind::window_change())?;
        let mut hangup = signal(SignalKind::hangup())?;
        let mut terminate = signal(SignalKind::terminate())?;
        let notifier = self.notifier();
        let task = runtime.spawn(async move {
            loop {
                tokio::select! {
                    Some(()) = resized.recv() => notifier.resized(),
                    Some(()) = hangup.recv() => notifier.gone(),
                    Some(()) = terminate.recv() => notifier.gone(),
                    else => return,
                }
            }
        });
        if let Some(previous) = self.signal_task.replace(task.abort_handle()) {
            previous.abort();
        }
        Ok(())
    }

    /// A handle that reports what happens to this window (for an entry point
    /// with its own source of such news, and for tests).
    pub fn notifier(&self) -> WindowNotifier {
        self.notifier.clone()
    }

    /// The window's size now, as `(columns, rows)`.
    pub fn size(&self) -> io::Result<(u16, u16)> {
        size_of(&self.tty)
    }

    /// The terminal device.
    pub(crate) fn tty(&self) -> &File {
        &self.tty
    }

    /// The window's notes and keys. The first call starts the thread that
    /// reads the keyboard; it is the only reader for as long as the window
    /// lives, so keys typed between two relays wait for the second one.
    pub(crate) fn events(&mut self) -> io::Result<WindowEvents<'_>> {
        if self.keys.is_none() {
            let keyboard = self.tty.try_clone()?;
            let (typed, keys) = mpsc::channel(KEY_QUEUE);
            thread::Builder::new()
                .name("window-keys".to_string())
                .spawn(move || read_keys(keyboard, &typed))?;
            self.keys = Some(keys);
        }
        match &mut self.keys {
            Some(keys) => Ok(WindowEvents { notes: &mut self.notes, keys }),
            None => Err(io::Error::other("the keyboard is not being read")),
        }
    }

    /// Whether the keyboard thread has found the window gone (and nothing
    /// typed before that is still waiting).
    pub(crate) fn keyboard_closed(&self) -> bool {
        self.keys.as_ref().is_some_and(|keys| keys.is_closed() && keys.is_empty())
    }

    /// The next thing that happened to the window.
    pub(crate) async fn next_note(&mut self) -> WindowNote {
        // The window holds a sender itself, so the queue never closes.
        self.notes.recv().await.unwrap_or(WindowNote::Gone)
    }

    /// Switch the terminal to raw mode: every key goes to the session as it
    /// is, nothing is echoed or translated here. The previous mode comes
    /// back when the returned guard is dropped.
    pub(crate) fn enter_raw(&self) -> io::Result<RawMode> {
        let tty = self.tty.try_clone()?;
        let saved = termios::tcgetattr(&tty)?;
        let mut raw = saved.clone();
        raw.make_raw();
        termios::tcsetattr(&tty, OptionalActions::Now, &raw)?;
        Ok(RawMode { tty, saved })
    }
}

#[cfg(unix)]
impl Drop for Window {
    fn drop(&mut self) {
        if let Some(task) = &self.signal_task {
            task.abort();
        }
    }
}

/// The size of a terminal, as `(columns, rows)`.
#[cfg(unix)]
pub(crate) fn size_of(tty: &File) -> io::Result<(u16, u16)> {
    let size = termios::tcgetwinsize(tty)?;
    Ok((size.ws_col, size.ws_row))
}

/// The keyboard thread: what is typed in the window, as it is typed. It ends
/// (closing its channel) when the window is gone or nobody listens any more.
#[cfg(unix)]
fn read_keys(mut keyboard: File, typed: &mpsc::Sender<Vec<u8>>) {
    let mut buffer = [0u8; 4096];
    loop {
        match keyboard.read(&mut buffer) {
            Ok(0) => return,
            Ok(count) => {
                if typed.blocking_send(buffer[..count].to_vec()).is_err() {
                    return;
                }
            }
            Err(error) if error.kind() == ErrorKind::Interrupted => {}
            Err(_) => return,
        }
    }
}

/// Raw mode on a terminal for as long as this value lives.
#[cfg(unix)]
#[derive(Debug)]
pub(crate) struct RawMode {
    tty: File,
    saved: Termios,
}

#[cfg(unix)]
impl Drop for RawMode {
    fn drop(&mut self) {
        // Nothing to restore on a window that is gone: the error is the answer.
        let _ = termios::tcsetattr(&self.tty, OptionalActions::Now, &self.saved);
    }
}

/// One terminal window. On Windows none can be made: every way to get one
/// answers "not supported yet", and this type has no value, so the methods
/// below are never called.
#[cfg(windows)]
#[derive(Debug)]
pub struct Window(std::convert::Infallible);

#[cfg(windows)]
impl Window {
    /// Not supported on Windows yet.
    pub fn new(_tty: File) -> io::Result<Window> {
        Err(not_yet())
    }

    pub fn follow_process_signals(&mut self) -> io::Result<()> {
        match self.0 {}
    }

    pub fn notifier(&self) -> WindowNotifier {
        match self.0 {}
    }

    pub fn size(&self) -> io::Result<(u16, u16)> {
        match self.0 {}
    }

    pub(crate) fn tty(&self) -> &File {
        match self.0 {}
    }

    pub(crate) fn events(&mut self) -> io::Result<WindowEvents<'_>> {
        match self.0 {}
    }

    pub(crate) fn keyboard_closed(&self) -> bool {
        match self.0 {}
    }

    pub(crate) async fn next_note(&mut self) -> WindowNote {
        match self.0 {}
    }

    pub(crate) fn enter_raw(&self) -> io::Result<RawMode> {
        match self.0 {}
    }
}

/// The size of a terminal: not supported on Windows yet.
#[cfg(windows)]
pub(crate) fn size_of(_tty: &File) -> io::Result<(u16, u16)> {
    Err(not_yet())
}

/// Raw mode: no value on Windows (no window can be made there).
#[cfg(windows)]
#[derive(Debug)]
pub(crate) struct RawMode(std::convert::Infallible);
