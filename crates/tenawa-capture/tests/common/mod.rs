//! Shared test helpers: a pseudo-terminal standing in for a terminal window
//! (with a terminal emulator reading what is drawn on it), and small
//! conveniences around the isolated engine space.
#![allow(dead_code, clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use filedescriptor::FileDescriptor;
use portable_pty::{Child, CommandBuilder, MasterPty, PtySize, SlavePty};
use std::collections::BTreeMap;
use std::fs::File;
use std::io::{ErrorKind, Read, Write};
use std::num::NonZeroU16;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};
use tenawa_capture::Shell;
use tenawa_engine::{EngineExt, ListQuery, SocketEngine, Terminal};
use tenawa_testkit::EngineSpace;

/// How long a test waits for something that should happen promptly.
pub const PATIENCE: Duration = Duration::from_secs(20);

/// The test-only program that stands in for `tenawa capture run`
/// (`examples/capture_helper.rs`), built by cargo next to the tests.
pub fn helper_path() -> PathBuf {
    // Cargo puts examples in `<profile folder>/examples`; where the test
    // programs live below that folder differs between cargo versions.
    let test_program = std::env::current_exe().unwrap();
    let helper = test_program
        .ancestors()
        .map(|folder| folder.join("examples").join("capture_helper"))
        .find(|helper| helper.is_file())
        .unwrap_or_else(|| {
            panic!(
                "the capture_helper example was not built: run the tests without a target filter \
                 (`cargo test -p tenawa-capture`); looked above {}",
                test_program.display()
            )
        });
    // With a target filter (`--test end_to_end`) cargo does not rebuild the
    // example: a helper older than the sources would test yesterday's code.
    let built = std::fs::metadata(&helper).and_then(|meta| meta.modified()).unwrap();
    let crate_folder = Path::new(env!("CARGO_MANIFEST_DIR"));
    for folder in ["src", "examples"] {
        for source in std::fs::read_dir(crate_folder.join(folder)).unwrap() {
            let source = source.unwrap().path();
            let changed = std::fs::metadata(&source).and_then(|meta| meta.modified()).unwrap();
            assert!(
                changed <= built,
                "the capture_helper example is older than {}: run the tests without a target filter \
                 (`cargo test -p tenawa-capture`) so that cargo rebuilds it",
                source.display()
            );
        }
    }
    helper
}

/// Put the helper into the space's program folder under the name `tenawa`,
/// the way an installed tenawa is found on `PATH`.
pub fn install_helper(space: &EngineSpace) -> PathBuf {
    let installed = space.root().join("bin").join("tenawa");
    if !installed.exists() {
        std::os::unix::fs::symlink(helper_path(), &installed).unwrap();
    }
    installed
}

/// The tenawa service's inside-channel socket in the data folder, as the
/// `tenawa` program names it (`channel::SOCKET_FILE` there).
pub const SERVICE_SOCKET: &str = "service.sock";

/// Stand in for a running tenawa service at `socket`: every connection is
/// taken, as the service's inside channel takes it. The stand-in stops by
/// itself once the socket file is gone (its folder was deleted).
pub fn serve_at(socket: &Path) {
    std::fs::create_dir_all(socket.parent().unwrap()).unwrap();
    let listener = std::os::unix::net::UnixListener::bind(socket).unwrap();
    listener.set_nonblocking(true).unwrap();
    let socket = socket.to_path_buf();
    thread::spawn(move || {
        while socket.exists() {
            match listener.accept() {
                Ok((connection, _)) => drop(connection),
                Err(_) => thread::sleep(Duration::from_millis(10)),
            }
        }
    });
}

/// Stand in for the tenawa service of `space` on its inside channel; the
/// socket's path.
pub fn serve_inside_channel(space: &EngineSpace) -> PathBuf {
    let socket = space.data_dir().join(SERVICE_SOCKET);
    serve_at(&socket);
    socket
}

/// Write the settings of a space: capture on or off, and its time limit.
pub fn write_settings(space: &EngineSpace, enabled: bool, time_limit_ms: u64) {
    let text = format!("[capture]\nenabled = {enabled}\ntime_limit_ms = {time_limit_ms}\n");
    std::fs::write(space.config_dir().join(tenawa_store::SETTINGS_FILE), text).unwrap();
}

/// The client for a space's isolated engine.
pub fn client(space: &EngineSpace) -> SocketEngine {
    SocketEngine::new(space.socket_path())
}

/// Every terminal of the space's engine, finished ones included.
pub async fn all_sessions(engine: &SocketEngine) -> Vec<Terminal> {
    engine.list(&ListQuery { all: true, labels: BTreeMap::new() }).await.unwrap()
}

/// Poll `check` until it gives a value.
pub fn eventually<T>(what: &str, mut check: impl FnMut() -> Option<T>) -> T {
    let started = Instant::now();
    loop {
        if let Some(value) = check() {
            return value;
        }
        assert!(started.elapsed() < PATIENCE, "timed out waiting for: {what}");
        thread::sleep(Duration::from_millis(10));
    }
}

/// Poll an async `check` until it gives a value.
pub async fn eventually_async<T, F, Fut>(what: &str, mut check: F) -> T
where
    F: FnMut() -> Fut,
    Fut: Future<Output = Option<T>>,
{
    let started = Instant::now();
    loop {
        if let Some(value) = check().await {
            return value;
        }
        assert!(started.elapsed() < PATIENCE, "timed out waiting for: {what}");
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

/// How many samples of real time [`fastest_of`] takes at most.
pub const TIMING_ATTEMPTS: usize = 3;

/// Measure something against a bound in real time, on a computer that may
/// be busy with other things. A busy computer makes a sample longer from
/// outside and never shorter, so one sample over the bound proves nothing,
/// while one sample under it shows that the thing itself fits. This takes up
/// to [`TIMING_ATTEMPTS`] samples, stops at the first one under `bound` and
/// gives the fastest. Something that really takes longer than the bound
/// takes longer every time, and still fails the caller's check.
pub fn fastest_of(bound: Duration, measure: impl FnMut() -> Duration) -> Duration {
    fastest_of_up_to(TIMING_ATTEMPTS, bound, measure)
}

/// [`fastest_of`] with its own number of samples (at least one is taken).
pub fn fastest_of_up_to(samples: usize, bound: Duration, mut measure: impl FnMut() -> Duration) -> Duration {
    let mut fastest = measure();
    for _ in 1..samples {
        if fastest < bound {
            break;
        }
        fastest = fastest.min(measure());
    }
    fastest
}

/// Whether the tests for `shell` can run here. A missing shell is skipped
/// with a visible line (CI installs every shell and runs them all).
pub fn shell_installed(shell: Shell) -> bool {
    let installed = tenawa_testkit::program_installed(shell.name());
    if !installed {
        // The one place a test speaks: a skip must be visible.
        let _ = writeln!(std::io::stderr(), "SKIPPED: {} is not installed", shell.name());
    }
    installed
}

/// The start-up file of `shell` for a window of `space`: the file that shell
/// reads in the environment such a window gets ([`EngineSpace::env`]).
pub fn startup_file(space: &EngineSpace, shell: Shell) -> PathBuf {
    let home = space.home();
    match shell {
        Shell::Zsh => home.join(".zshrc"),
        Shell::Bash => home.join(".bashrc"),
        // fish reads `$XDG_CONFIG_HOME/fish/config.fish`, and `~/.config`
        // only stands in where that variable is not set. The space sets it,
        // to a folder outside its home.
        Shell::Fish => space
            .env()
            .get("XDG_CONFIG_HOME")
            .map_or_else(|| home.join(".config"), PathBuf::from)
            .join("fish")
            .join("config.fish"),
    }
}

/// Keep the system's own start-up files out of the way of a test's shell in
/// the scratch home of `space`. Ubuntu's start-up file for zsh sets up
/// completion in every interactive zsh, before the home's own file is read,
/// and on a computer whose folders that set-up does not trust (GitHub's
/// Linux runner is one) it stops and asks whether to go on.
/// `skip_global_compinit` in the home's `.zshenv` is how a home says it
/// wants none of that; where the system has no such set-up nothing reads it.
pub fn without_system_completion(space: &EngineSpace, shell: Shell) {
    if shell == Shell::Zsh {
        std::fs::write(space.home().join(".zshenv"), "skip_global_compinit=1\n").unwrap();
    }
}

/// The command line that starts `shell` as a plain interactive shell.
pub fn interactive_argv(shell: Shell) -> Vec<String> {
    vec![shell.name().to_string(), "-i".to_string()]
}

/// A line for a start-up file that sets a fixed, recognisable prompt.
pub fn prompt_line(shell: Shell) -> &'static str {
    match shell {
        Shell::Zsh => "PROMPT='ready> '; unsetopt zle_bracketed_paste 2>/dev/null",
        Shell::Bash => "PS1='ready> '",
        Shell::Fish => "function fish_prompt; echo -n 'ready> '; end; function fish_greeting; end",
    }
}

/// A count of rows or columns for the emulator (it has at least one).
fn cells(count: u16) -> NonZeroU16 {
    NonZeroU16::new(count).unwrap_or(NonZeroU16::MIN)
}

/// How a window takes what is written to it.
#[derive(Default)]
struct Pace {
    /// Nothing is taken while this is set.
    hold: AtomicBool,
    /// At most this many bytes at a time (0: as fast as it comes) ...
    bytes: AtomicUsize,
    /// ... with this pause after each, in milliseconds.
    pause_ms: AtomicU64,
}

struct Seen {
    parser: vt100::Parser,
    raw: Vec<u8>,
    first_output: Option<Instant>,
    closed: bool,
}

/// What a program asks the terminal itself, and a terminal answers on its
/// keyboard side without anybody typing: what kind of terminal it is
/// (primary device attributes) ...
const ASKS_KIND: [&[u8]; 2] = [b"\x1b[c", b"\x1b[0c"];
/// ... and where the cursor is.
const ASKS_CURSOR: &[u8] = b"\x1b[6n";
/// The answer to the first: a VT220 with colors, as plain as terminals come.
/// A fish (4.1 and later) asks when it starts and, in a window that does not
/// answer, waits ten seconds and then prints a warning on the screen.
const KIND: &[u8] = b"\x1b[?62;22c";

impl Seen {
    /// Draw `bytes` on the screen; what the terminal answers to the
    /// questions in them, in the order they were asked.
    fn draw(&mut self, bytes: &[u8]) -> Vec<u8> {
        let mut answers = Vec::new();
        // A question may have begun in what was read before: it is looked
        // for at the end of everything written so far.
        let mut drawn = self.raw.len();
        self.raw.extend_from_slice(bytes);
        for end in drawn + 1..=self.raw.len() {
            let so_far = &self.raw[..end];
            let asks_kind = ASKS_KIND.iter().any(|ask| so_far.ends_with(ask));
            if !asks_kind && !so_far.ends_with(ASKS_CURSOR) {
                continue;
            }
            // Drawn up to the question: the cursor is where it was asked about.
            self.parser.process(&self.raw[drawn..end]);
            drawn = end;
            if asks_kind {
                answers.extend_from_slice(KIND);
            } else {
                let (row, col) = self.parser.screen().cursor_position();
                answers.extend_from_slice(format!("\x1b[{};{}R", row + 1, col + 1).as_bytes());
            }
        }
        self.parser.process(&self.raw[drawn..]);
        answers
    }
}

/// A pseudo-terminal standing in for a terminal window. Whatever is written
/// to the window is fed to a terminal emulator, so tests look at the screen
/// a person would see. Like a terminal, the window answers by itself when a
/// program asks what kind of terminal it is or where the cursor is.
pub struct Pty {
    master: Option<Box<dyn MasterPty + Send>>,
    slave: Option<Box<dyn SlavePty + Send>>,
    keyboard: Option<FileDescriptor>,
    child: Option<Box<dyn Child + Send + Sync>>,
    seen: Arc<Mutex<Seen>>,
    stop: Arc<AtomicBool>,
    /// How the window takes output (see [`Pty::hold_output`]).
    pace: Arc<Pace>,
    reader: Option<JoinHandle<()>>,
    opened: Instant,
}

impl Pty {
    /// A window of this size with nothing running in it yet.
    pub fn open(cols: u16, rows: u16) -> Pty {
        let pair = tenawa_testkit::window::open_window(rows, cols).unwrap();
        let fd = pair.master.as_raw_fd().unwrap();
        let mut screen_side = FileDescriptor::dup(&fd).unwrap();
        // Non-blocking, so that the reading thread can be stopped and the
        // window really closed (the flag is shared by every handle).
        screen_side.set_non_blocking(true).unwrap();
        let keyboard = FileDescriptor::dup(&fd).unwrap();
        let seen = Arc::new(Mutex::new(Seen {
            parser: vt100::Parser::new(cells(rows), cells(cols), 0),
            raw: Vec::new(),
            first_output: None,
            closed: false,
        }));
        let stop = Arc::new(AtomicBool::new(false));
        let pace = Arc::new(Pace::default());
        let reader = {
            let (seen, stop, pace) = (seen.clone(), stop.clone(), pace.clone());
            thread::spawn(move || watch_screen(screen_side, &seen, &stop, &pace))
        };
        Pty {
            master: Some(pair.master),
            slave: Some(pair.slave),
            keyboard: Some(keyboard),
            child: None,
            seen,
            stop,
            pace,
            reader: Some(reader),
            opened: Instant::now(),
        }
    }

    /// A window with `argv` running in it, in a clean environment made of
    /// the space's environment plus `env`.
    pub fn spawn(
        space: &EngineSpace,
        argv: &[String],
        cwd: &Path,
        env: &[(&str, &str)],
        cols: u16,
        rows: u16,
    ) -> Pty {
        let mut pty = Pty::open(cols, rows);
        let mut command = CommandBuilder::new(&argv[0]);
        command.args(&argv[1..]);
        command.env_clear();
        for (key, value) in space.env() {
            command.env(key, value);
        }
        for (key, value) in env {
            command.env(key, value);
        }
        command.cwd(cwd);
        let slave = pty.slave.take().unwrap();
        pty.opened = Instant::now();
        pty.child = Some(slave.spawn_command(command).unwrap());
        pty
    }

    /// The window's terminal device, opened for a process-less test.
    pub fn window_file(&self) -> File {
        let name = self.master.as_ref().unwrap().tty_name().unwrap();
        std::fs::OpenOptions::new().read(true).write(true).open(name).unwrap()
    }

    /// When the window was opened (or its program started).
    pub fn opened(&self) -> Instant {
        self.opened
    }

    /// When the first byte was drawn on the window, if any was.
    pub fn first_output(&self) -> Option<Instant> {
        self.seen.lock().unwrap().first_output
    }

    /// Type on the window's keyboard.
    pub fn type_bytes(&mut self, bytes: &[u8]) {
        let keyboard = self.keyboard.as_mut().unwrap();
        let mut rest = bytes;
        let started = Instant::now();
        while !rest.is_empty() {
            match keyboard.write(rest) {
                Ok(written) => rest = &rest[written..],
                Err(error) if matches!(error.kind(), ErrorKind::WouldBlock | ErrorKind::Interrupted) => {
                    assert!(started.elapsed() < PATIENCE, "the window does not take input");
                    thread::sleep(Duration::from_millis(1));
                }
                Err(error) => panic!("typing failed: {error}"),
            }
        }
    }

    /// Type a line and press Enter.
    pub fn type_line(&mut self, line: &str) {
        self.type_bytes(format!("{line}\r").as_bytes());
    }

    /// The window stops taking output, like a terminal that is busy: what is
    /// written to it from now on waits (and whoever writes it waits too, once
    /// the little a terminal holds back is full) until [`Pty::release_output`].
    pub fn hold_output(&self) {
        self.pace.hold.store(true, Ordering::SeqCst);
    }

    /// The window takes output again, starting with what waited.
    pub fn release_output(&self) {
        self.pace.hold.store(false, Ordering::SeqCst);
    }

    /// The window takes output slowly from now on: at most `bytes` at a
    /// time, with `pause` after each. It never stops taking it.
    pub fn take_output_slowly(&self, bytes: usize, pause: Duration) {
        self.pace.pause_ms.store(u64::try_from(pause.as_millis()).unwrap(), Ordering::SeqCst);
        self.pace.bytes.store(bytes.max(1), Ordering::SeqCst);
    }

    /// Change the window's size (and the emulator's with it).
    pub fn resize(&self, cols: u16, rows: u16) {
        self.master
            .as_ref()
            .unwrap()
            .resize(PtySize { rows, cols, pixel_width: 0, pixel_height: 0 })
            .unwrap();
        self.seen.lock().unwrap().parser.screen_mut().set_size(cells(rows), cells(cols));
    }

    /// The screen as it is drawn now.
    pub fn screen(&self) -> vt100::Screen {
        self.seen.lock().unwrap().parser.screen().clone()
    }

    /// The text on the screen now.
    pub fn text(&self) -> String {
        self.screen().contents()
    }

    /// Every byte written to the window so far.
    pub fn raw(&self) -> Vec<u8> {
        self.seen.lock().unwrap().raw.clone()
    }

    /// Whether the far side of the window closed it (every program left).
    pub fn closed_by_program(&self) -> bool {
        self.seen.lock().unwrap().closed
    }

    /// Wait until the screen satisfies `check` and return it.
    pub fn wait_screen(&self, what: &str, check: impl Fn(&vt100::Screen) -> bool) -> vt100::Screen {
        let started = Instant::now();
        loop {
            let screen = self.screen();
            if check(&screen) {
                return screen;
            }
            assert!(
                started.elapsed() < PATIENCE,
                "timed out waiting for: {what}\n--- screen ---\n{}\n--- raw ---\n{:?}",
                screen.contents(),
                String::from_utf8_lossy(&self.raw())
            );
            thread::sleep(Duration::from_millis(5));
        }
    }

    /// Wait until the screen shows `text`.
    pub fn wait_text(&self, text: &str) -> vt100::Screen {
        self.wait_screen(&format!("`{text}` on the screen"), |screen| screen.contents().contains(text))
    }

    /// Wait until the screen has been still for a moment, then return it.
    pub fn settled_screen(&self) -> vt100::Screen {
        let started = Instant::now();
        let mut last = self.raw().len();
        let mut still_since = Instant::now();
        loop {
            thread::sleep(Duration::from_millis(10));
            let now = self.raw().len();
            if now != last {
                last = now;
                still_since = Instant::now();
            } else if still_since.elapsed() >= Duration::from_millis(300) {
                return self.screen();
            }
            assert!(started.elapsed() < PATIENCE, "the screen never settled");
        }
    }

    /// The window goes away: closed by its application, or its line dropped.
    pub fn close(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(reader) = self.reader.take() {
            let _ = reader.join();
        }
        self.keyboard = None;
        self.slave = None;
        self.master = None;
    }

    /// The id of the program started in the window.
    pub fn child_id(&self) -> Option<u32> {
        self.child.as_ref().and_then(|child| child.process_id())
    }

    /// Wait for the window's program to end and give its exit code.
    pub fn wait_exit(&mut self) -> u32 {
        let seen = self.seen.clone();
        let child = self.child.as_mut().expect("nothing was started in this window");
        let started = Instant::now();
        loop {
            if let Some(status) = child.try_wait().unwrap() {
                return status.exit_code();
            }
            assert!(
                started.elapsed() < PATIENCE,
                "the window's program did not end\n--- screen ---\n{}",
                seen.lock().unwrap().parser.screen().contents()
            );
            thread::sleep(Duration::from_millis(5));
        }
    }

    /// Whether the window's program has ended, without waiting.
    pub fn exited(&mut self) -> Option<u32> {
        self.child.as_mut().and_then(|child| child.try_wait().unwrap()).map(|status| status.exit_code())
    }
}

impl Drop for Pty {
    fn drop(&mut self) {
        self.close();
        // Nothing a test started may outlive it.
        if let Some(mut child) = self.child.take() {
            let deadline = Instant::now() + Duration::from_secs(3);
            while child.try_wait().ok().flatten().is_none() {
                if Instant::now() >= deadline {
                    let _ = child.kill();
                    let _ = child.wait();
                    break;
                }
                thread::sleep(Duration::from_millis(5));
            }
        }
    }
}

fn watch_screen(mut screen_side: FileDescriptor, seen: &Mutex<Seen>, stop: &AtomicBool, pace: &Pace) {
    let mut buffer = [0u8; 8192];
    while !stop.load(Ordering::SeqCst) {
        if pace.hold.load(Ordering::SeqCst) {
            thread::sleep(Duration::from_millis(1));
            continue;
        }
        // A slow window takes a little, then nothing for a while.
        let (at_most, pause) = (pace.bytes.load(Ordering::SeqCst), pace.pause_ms.load(Ordering::SeqCst));
        let room = if at_most == 0 { buffer.len() } else { at_most.min(buffer.len()) };
        match screen_side.read(&mut buffer[..room]) {
            Ok(0) => break,
            Ok(count) => {
                let answers = {
                    let mut seen = seen.lock().unwrap();
                    seen.first_output.get_or_insert_with(Instant::now);
                    seen.draw(&buffer[..count])
                };
                answer(&mut screen_side, &answers, stop);
                if at_most != 0 {
                    thread::sleep(Duration::from_millis(pause));
                }
            }
            Err(error) if matches!(error.kind(), ErrorKind::WouldBlock | ErrorKind::Interrupted) => {
                thread::sleep(Duration::from_millis(1));
            }
            // Every program left the window (Linux reports it as an error).
            Err(_) => break,
        }
    }
    if !stop.load(Ordering::SeqCst) {
        seen.lock().unwrap().closed = true;
    }
}

/// The terminal's own answers, written on the keyboard side of the window.
/// A window that is going away, or whose far side takes nothing, gets none:
/// nobody is waiting for them there.
fn answer(keyboard_side: &mut FileDescriptor, mut answers: &[u8], stop: &AtomicBool) {
    let started = Instant::now();
    while !answers.is_empty() && !stop.load(Ordering::SeqCst) && started.elapsed() < PATIENCE {
        match keyboard_side.write(answers) {
            Ok(written) => answers = &answers[written..],
            Err(error) if matches!(error.kind(), ErrorKind::WouldBlock | ErrorKind::Interrupted) => {
                thread::sleep(Duration::from_millis(1));
            }
            Err(_) => break,
        }
    }
}

/// Compare two rendered screens cell by cell: text, colors, attributes, the
/// cursor and which screen is shown. `Err` describes the first differences.
pub fn same_screen(inner: &vt100::Screen, outer: &vt100::Screen) -> Result<(), String> {
    let mut differences = Vec::new();
    if inner.size() != outer.size() {
        differences.push(format!("size: {:?} vs {:?}", inner.size(), outer.size()));
    }
    if inner.cursor_position() != outer.cursor_position() {
        differences.push(format!("cursor: {:?} vs {:?}", inner.cursor_position(), outer.cursor_position()));
    }
    if inner.alternate_screen() != outer.alternate_screen() {
        differences.push(format!(
            "full-screen mode: {} vs {}",
            inner.alternate_screen(),
            outer.alternate_screen()
        ));
    }
    if inner.hide_cursor() != outer.hide_cursor() {
        differences.push(format!("cursor hidden: {} vs {}", inner.hide_cursor(), outer.hide_cursor()));
    }
    let (rows, cols) = inner.size();
    let (rows, cols) = (rows.get(), cols.get());
    for row in 0..rows {
        for col in 0..cols {
            let (a, b) = (inner.cell(row, col), outer.cell(row, col));
            let same = match (a, b) {
                (Some(a), Some(b)) => {
                    a.contents() == b.contents()
                        && a.fgcolor() == b.fgcolor()
                        && a.bgcolor() == b.bgcolor()
                        && a.bold() == b.bold()
                        && a.italic() == b.italic()
                        && a.underline() == b.underline()
                        && a.inverse() == b.inverse()
                }
                (None, None) => true,
                _ => false,
            };
            if !same && differences.len() < 12 {
                let show = |cell: Option<&vt100::Cell>| {
                    cell.map(|cell| {
                        format!(
                            "{:?} fg={:?} bg={:?} bold={} italic={} underline={} inverse={}",
                            cell.contents(),
                            cell.fgcolor(),
                            cell.bgcolor(),
                            cell.bold(),
                            cell.italic(),
                            cell.underline(),
                            cell.inverse()
                        )
                    })
                };
                differences.push(format!("cell ({row},{col}): {:?} vs {:?}", show(a), show(b)));
            }
        }
    }
    if differences.is_empty() {
        Ok(())
    } else {
        Err(format!(
            "{}\n--- inner ---\n{}\n--- outer ---\n{}",
            differences.join("\n"),
            inner.contents(),
            outer.contents()
        ))
    }
}
