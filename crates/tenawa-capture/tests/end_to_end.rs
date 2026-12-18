#![cfg(unix)]
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
//! Capture end to end: a real shell with the capture line in its start-up
//! file, in a pseudo-terminal standing in for the window, against a real
//! engine in an isolated space with a scratch home. The capture command is
//! the test-only helper program, which calls the library entry exactly as
//! `tenawa capture run` will.

mod common;

use common::{
    Pty, TIMING_ATTEMPTS, all_sessions, client, eventually, eventually_async, fastest_of, fastest_of_up_to,
    install_helper, interactive_argv, prompt_line, same_screen, serve_inside_channel, shell_installed,
    startup_file, without_system_completion, write_settings,
};
use std::collections::BTreeMap;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::Duration;
use tenawa_capture::{Holder, Shell, capture_line, exit_code_for, is_captured, sessions_without_holder};
use tenawa_core::engine::{LABEL_HOLDER, LABEL_KEPT, LABEL_ORIGIN, ORIGIN_CAPTURED};
use tenawa_engine::{
    Change, ChangeStream, Engine, EngineExt, ListQuery, SocketEngine, SubscribeOptions, Terminal,
};
use tenawa_testkit::EngineSpace;

const PROMPT: &str = "ready> ";

/// What a test types to have the shell say which engine session it is in:
/// the session's address, or `no session` outside one. Words that zsh, bash
/// and fish all read the same way (fish knows no `${VAR:-word}`).
const SESSION_OR_NONE: &str = "$(printenv HC_TERMINAL_ID || echo 'no session')";

/// Environment every test window gets on top of the space's own.
const WINDOW_ENV: [(&str, &str); 1] = [("BASH_SILENCE_DEPRECATION_WARNING", "1")];

/// The time limit for tests that are about what capture does, not how fast:
/// many engines start at once when the tests run side by side.
const PATIENT_LIMIT_MS: u64 = 15_000;

/// The shells installed here; a missing one is skipped with a visible line.
fn shells() -> Vec<Shell> {
    Shell::ALL.into_iter().filter(|shell| shell_installed(*shell)).collect()
}

/// Write the start-up file of `shell` in the space's scratch home: the
/// capture line first (calling `program`), then a fixed prompt.
fn write_startup_file_calling(space: &EngineSpace, shell: Shell, program: Option<&str>) {
    install_helper(space);
    let file = startup_file(space, shell);
    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    let line = program.map_or_else(String::new, |program| capture_line(shell, program).unwrap());
    std::fs::write(&file, format!("{line}\n{}\n", prompt_line(shell))).unwrap();
    without_system_completion(space, shell);
    if shell == Shell::Bash {
        // A login bash reads only this file.
        std::fs::write(space.home().join(".bash_profile"), "[ -f ~/.bashrc ] && . ~/.bashrc\n").unwrap();
    }
}

/// The same, with the line calling tenawa by its bare name (found on `PATH`).
fn write_startup_file(space: &EngineSpace, shell: Shell, with_line: bool) {
    write_startup_file_calling(space, shell, with_line.then_some("tenawa"));
}

/// A space with a running engine, a running service (a stand-in on its
/// inside channel), capture switched on and the line in place.
fn capturing_space(shell: Shell) -> EngineSpace {
    let space = EngineSpace::start().unwrap();
    serve_inside_channel(&space);
    write_settings(&space, true, PATIENT_LIMIT_MS);
    write_startup_file(&space, shell, true);
    space
}

/// Open a window of the usual size with `shell` in it, in the scratch home.
fn open_window(space: &EngineSpace, shell: Shell) -> Pty {
    Pty::spawn(space, &interactive_argv(shell), &space.home(), &WINDOW_ENV, 80, 24)
}

fn captured_query() -> ListQuery {
    ListQuery { all: true, labels: BTreeMap::from([(LABEL_ORIGIN.to_string(), ORIGIN_CAPTURED.to_string())]) }
}

/// The one captured session of the space's engine, once the window shows
/// its prompt. Its holder is alive: the window really is attached to it.
async fn captured_session(engine: &SocketEngine, window: &Pty) -> Terminal {
    window.wait_text(PROMPT);
    let session = eventually_async("a captured session", || async {
        let mut sessions = engine.list(&captured_query()).await.unwrap();
        assert!(sessions.len() <= 1, "more than one captured session: {sessions:?}");
        sessions.pop()
    })
    .await;
    let holder = Holder::from_labels(&session.labels).expect("the session names its holder");
    assert!(holder.is_alive(), "the window is not attached: capture gave up");
    session
}

/// What the engine says about its terminals from now on.
async fn changes_of(engine: &SocketEngine) -> ChangeStream {
    let mut changes = engine.subscribe(SubscribeOptions::default());
    let first = tokio::time::timeout(common::PATIENCE, changes.next()).await.unwrap();
    assert!(matches!(first, Some(Change::Snapshot { .. })), "{first:?}");
    changes
}

/// Follow what the engine says until the session at `address` has ended and
/// its record was removed too; the reason the session ended with.
async fn ended_and_removed(changes: &mut ChangeStream, address: &str) -> String {
    let mut reason = None;
    loop {
        let change = tokio::time::timeout(common::PATIENCE, changes.next())
            .await
            .unwrap_or_else(|_| panic!("the record of {address} was not removed (it ended with {reason:?})"));
        let Some(Change::Event(event)) = change else { panic!("the engine went quiet: {change:?}") };
        if event.terminal.as_deref() != Some(address) {
            continue;
        }
        match event.kind.as_str() {
            "finished" => reason = event.data["reason"].as_str().map(str::to_string),
            "removed" => return reason.expect("it was removed before it ended"),
            _ => {}
        }
    }
}

fn prompts(screen: &vt100::Screen) -> usize {
    screen.contents().matches(PROMPT).count()
}

fn say(line: &str) {
    // Not captured by the test harness: timings and skips must be visible.
    let _ = writeln!(std::io::stderr(), "{line}");
}

// ---- words a shell prints by itself, which no inner program drew ----

/// Words bash prints on its own screen, now and then, when the computer is
/// busy: its child for a foreground command and bash itself both put the
/// child into its process group, and on macOS the child's turn can be
/// refused. bash then says, for example,
/// `bash: child setpgid (36215 to 36215): Operation not permitted`
/// and runs the command as usual. It happens in an ordinary terminal just the
/// same (seen 5 times in 1350 plain bash windows under heavy load), so it
/// says nothing about capture; but it is a line on one screen that is not on
/// the other.
const SHELL_NOISE: [&str; 1] = ["child setpgid ("];

/// How many windows in a row may show such words before the test gives up.
const NOISE_ATTEMPTS: usize = 4;

/// The shell's own warning found in what was drawn on a window, if any.
/// Nothing else counts: a screen that merely differs is never noise.
fn shell_noise(drawn: &[u8]) -> Option<&'static str> {
    let drawn = String::from_utf8_lossy(drawn);
    SHELL_NOISE.into_iter().find(|words| drawn.contains(words))
}

/// Do `run` again while what it used shows the shell's own warning: `run`
/// gives `Err(the words)` for a run it threw away. Only that is repeated;
/// whatever `run` gives as `Ok` is final and compared as it is. Noise in
/// [`NOISE_ATTEMPTS`] runs in a row is no longer chance and fails.
async fn without_shell_noise<T, F, Fut>(what: &str, mut run: F) -> T
where
    F: FnMut() -> Fut,
    Fut: Future<Output = Result<T, &'static str>>,
{
    for attempt in 1..=NOISE_ATTEMPTS {
        match run().await {
            Ok(clean) => return clean,
            Err(words) => say(&format!(
                "REPEATED: {what}, attempt {attempt} of {NOISE_ATTEMPTS}: the shell printed its own \
                 warning (`{words}`) on the screen; that window is not compared"
            )),
        }
    }
    panic!(
        "{what}: the shell printed its own warning on the screen in {NOISE_ATTEMPTS} windows in a row. \
         Once in a while under load is expected (see SHELL_NOISE); every time is not: look at what \
         the shell is complaining about."
    );
}

#[test]
fn only_the_shells_own_warning_counts_as_noise() {
    // As it was drawn on a baseline window when the test first failed by chance.
    let noisy = b"\x1b[?1034hready> sh ./colors.sh\r\nbash: child setpgid (36215 to 36215): \
        Operation not permitted\r\nCOLORS-DONE\r\nready> ";
    assert_eq!(shell_noise(noisy), Some("child setpgid ("));
    // The same window without it, and windows that are merely wrong.
    assert_eq!(shell_noise(b"\x1b[?1034hready> sh ./colors.sh\r\nCOLORS-DONE\r\nready> "), None);
    assert_eq!(shell_noise(b"ready> sh ./colors.sh\r\nCOLORS-DONE\r\nCOLORS-DONE\r\nready> "), None);
    assert_eq!(shell_noise(b"ready> sh ./colors.sh\r\nbash: sh: command not found\r\nready> "), None);
    assert_eq!(shell_noise(b"ready> \x1b[31mrad\x1b[0m\r\nOperation not permitted\r\n"), None);
    assert_eq!(shell_noise(b""), None);
}

#[tokio::test]
async fn a_noisy_run_is_repeated_and_the_first_clean_one_is_final() {
    let mut runs = 0;
    let kept = without_shell_noise("a made-up window", || {
        runs += 1;
        let run = runs;
        async move { if run < 3 { Err("child setpgid (") } else { Ok(run) } }
    })
    .await;
    assert_eq!((kept, runs), (3, 3), "two noisy runs thrown away, the third kept, nothing after it");

    let mut runs = 0;
    let kept = without_shell_noise("a made-up window", || {
        runs += 1;
        async { Ok("the first run") }
    })
    .await;
    assert_eq!((kept, runs), ("the first run", 1), "a clean run is never repeated");
}

#[tokio::test]
#[should_panic(expected = "in 4 windows in a row")]
async fn noise_in_every_run_fails_and_says_why() {
    let mut runs = 0;
    without_shell_noise("a made-up window", || {
        runs += 1;
        assert!(runs <= NOISE_ATTEMPTS, "it went on after the last attempt");
        async { Err::<(), _>("child setpgid (") }
    })
    .await;
}

// ---- what the made-up window answers by itself ----

/// A program may ask the terminal what kind it is and where the cursor is,
/// and a terminal answers on the keyboard side. fish asks the first whenever
/// it starts (4.1 and later) and waits ten seconds in a window that does not
/// answer, so the made-up window answers, as a terminal would.
#[test]
fn the_made_up_window_answers_what_a_terminal_answers_by_itself() {
    use rustix::termios::{OptionalActions, SpecialCodeIndex, tcgetattr, tcsetattr};

    let window = Pty::open(80, 24);
    // The program's side of the window, held the way a program that asks
    // holds it: nothing typed is shown, every byte arrives as it is. A read
    // gives up after two seconds, so that a window that does not answer
    // fails the test instead of holding it up.
    let mut program = window.window_file();
    let mut mode = tcgetattr(&program).unwrap();
    mode.make_raw();
    mode.special_codes[SpecialCodeIndex::VMIN] = 0;
    mode.special_codes[SpecialCodeIndex::VTIME] = 20;
    tcsetattr(&program, OptionalActions::Now, &mode).unwrap();
    // What arrives on the keyboard side, `ESC` standing for the escape character.
    let answer = |program: &mut std::fs::File, length: usize| {
        let (mut answer, mut byte) = (Vec::new(), [0u8; 1]);
        while answer.len() < length && program.read(&mut byte).unwrap() == 1 {
            answer.push(byte[0]);
        }
        String::from_utf8_lossy(&answer).replace('\x1b', "ESC")
    };

    // Two letters, a new line, two letters: the cursor is in row 2, column 3.
    program.write_all(b"ab\r\ncd\x1b[6n").unwrap();
    assert_eq!(answer(&mut program, 6), "ESC[2;3R");
    // What kind of terminal it is. The question arrives in two pieces.
    program.write_all(b"\x1b[0").unwrap();
    eventually("the first piece to be taken", || window.raw().ends_with(b"\x1b[0").then_some(()));
    program.write_all(b"c").unwrap();
    assert_eq!(answer(&mut program, 9), "ESC[?62;22c");
    // The same question in its short form.
    program.write_all(b"\x1b[c").unwrap();
    assert_eq!(answer(&mut program, 9), "ESC[?62;22c");
}

// ---- (가) the outer window shows the screen the inner program drew ----

fn write_drawing_programs(home: &Path) {
    std::fs::write(
        home.join("colors.sh"),
        r"printf '\033[31mred\033[0m \033[1;32mbold green\033[0m \033[4;34munderlined blue\033[0m\n'
printf '\033[38;5;208morange\033[0m \033[48;5;57mviolet ground\033[0m \033[38;2;10;200;120mtrue color\033[0m\n'
printf '\033[7minverse\033[0m \033[3mitalic\033[0m \033[1;4;7;35mall at once\033[0m plain\n'
printf 'COLORS-DONE\n'
",
    )
    .unwrap();
    std::fs::write(
        home.join("full.sh"),
        r"printf '\033[?1049h\033[2J\033[H'
printf '\033[2;4H\033[44;97m+----------------+\033[0m'
printf '\033[3;4H\033[44;97m|  FULL  SCREEN  |\033[0m'
printf '\033[4;4H\033[44;97m+----------------+\033[0m'
printf '\033[10;30H\033[38;5;208mmiddle\033[0m'
printf '\033[24;1H\033[7m FULL-SCREEN-READY \033[0m'
printf '\033[6;11H'
read answer
printf '\033[?1049l'
printf 'LEFT-FULL-SCREEN\n'
",
    )
    .unwrap();
}

/// The screens of one window along the way (see [`drive`]).
type Screens = Vec<(&'static str, vt100::Screen)>;

/// Use the shell in `window` the same way every time and return the screens
/// along the way: the first prompt, colored output, a full-screen program
/// with the cursor parked inside it, and the screen after it left.
fn drive(window: &mut Pty) -> Screens {
    let mut screens = Vec::new();
    window.wait_text(PROMPT);
    screens.push(("first prompt", window.settled_screen()));

    window.type_line("sh ./colors.sh");
    window.wait_screen("the colored output and a prompt", |screen| {
        screen.contents().contains("COLORS-DONE\n") && prompts(screen) >= 2
    });
    screens.push(("colors", window.settled_screen()));

    window.type_line("sh ./full.sh");
    // The program's last act is to park the cursor. (Waiting for it, instead
    // of looking once the screen was quiet for a moment: on a busy computer
    // the program can be kept waiting between two of its lines.)
    window.wait_screen("the full-screen program with its cursor parked", |screen| {
        screen.alternate_screen()
            && screen.contents().contains("FULL-SCREEN-READY")
            && screen.cursor_position() == (5, 10)
    });
    screens.push(("full screen", window.settled_screen()));

    window.type_bytes(b"\r");
    window.wait_screen("the ordinary screen again", |screen| {
        !screen.alternate_screen() && screen.contents().contains("LEFT-FULL-SCREEN\n") && prompts(screen) >= 3
    });
    screens.push(("after the full-screen program", window.settled_screen()));
    screens
}

/// The captured sessions that are running now.
async fn live_captured_sessions(engine: &SocketEngine) -> Vec<Terminal> {
    engine.list(&ListQuery { all: false, ..captured_query() }).await.unwrap()
}

/// Open a window, use it ([`drive`]) and give its screens and the window.
/// A window on which the shell printed its own warning ([`SHELL_NOISE`]) is
/// closed and the whole thing done again in a new one.
async fn driven_window(
    space: &EngineSpace,
    engine: &SocketEngine,
    shell: Shell,
    what: &str,
) -> (Screens, Pty) {
    without_shell_noise(&format!("{}: {what}", shell.name()), || async {
        let mut window = open_window(space, shell);
        let screens = drive(&mut window);
        let Some(words) = shell_noise(&window.raw()) else { return Ok((screens, window)) };
        // Closing the window ends its session, if it had one: the next
        // window starts from the same place.
        drop(window);
        eventually_async("the closed window's session to end", || async {
            live_captured_sessions(engine).await.is_empty().then_some(())
        })
        .await;
        Err(words)
    })
    .await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_window_shows_exactly_the_screen_the_inner_program_drew() {
    for shell in shells() {
        let space = capturing_space(shell);
        let engine = client(&space);
        write_drawing_programs(&space.home());

        // The screens of the program in an ordinary terminal: the same shell
        // and start-up file with capture switched off.
        write_settings(&space, false, PATIENT_LIMIT_MS);
        let (expected, ordinary) = driven_window(&space, &engine, shell, "the ordinary window").await;
        assert!(all_sessions(&engine).await.is_empty(), "switched off: nothing is captured");
        drop(ordinary);

        // The same in a captured window.
        write_settings(&space, true, PATIENT_LIMIT_MS);
        let (drawn, window) = driven_window(&space, &engine, shell, "the captured window").await;
        let live = live_captured_sessions(&engine).await;
        assert_eq!(live.len(), 1, "the window is one live captured session: {live:?}");
        let holder = Holder::from_labels(&live[0].labels).expect("the session names its holder");
        assert!(holder.is_alive(), "the window is not attached: capture gave up");

        // One comparison of what the two windows showed. Nothing here is
        // repeated: a difference is a difference.
        for ((what, inner), (_, outer)) in expected.iter().zip(&drawn) {
            if let Err(differences) = same_screen(inner, outer) {
                panic!("{}: the captured window differs at `{what}`:\n{differences}", shell.name());
            }
        }
        assert_eq!(expected.len(), drawn.len());
        // The comparison looked at real content: colors, attributes, both screens.
        let colors = &drawn[1].1;
        let cell = |text: &str| {
            let row = colors.contents().lines().position(|line| line.contains(text)).unwrap();
            let col = colors.contents().lines().nth(row).unwrap().find(text).unwrap();
            colors.cell(u16::try_from(row).unwrap(), u16::try_from(col).unwrap()).unwrap().clone()
        };
        assert_eq!(cell("red").fgcolor(), vt100::Color::Idx(1));
        assert!(cell("bold green").bold());
        assert_eq!(cell("orange").fgcolor(), vt100::Color::Idx(208));
        assert_eq!(cell("violet ground").bgcolor(), vt100::Color::Idx(57));
        assert_eq!(cell("true color").fgcolor(), vt100::Color::Rgb(10, 200, 120));
        assert!(cell("inverse").inverse() && cell("italic").italic());
        assert!(drawn[2].1.alternate_screen() && !drawn[3].1.alternate_screen());
        drop(window);
    }
}

/// The words of [`SHELL_NOISE`] as bash prints them.
const BASH_WARNING: &str = "bash: child setpgid (4242 to 4242): Operation not permitted";

/// Make the next shell that starts in the space's home print bash's warning
/// on its screen, once: a stand-in for the chance event.
fn warn_once_in_the_next_shell(space: &EngineSpace, shell: Shell) -> PathBuf {
    let home = space.home();
    let (script, pending) = (home.join("warn-once.sh"), home.join("warning-pending"));
    let text = format!(
        "if [ -e '{pending}' ]; then rm '{pending}'; echo '{BASH_WARNING}'; fi\n",
        pending = pending.display()
    );
    std::fs::write(&script, text).unwrap();
    let file = startup_file(space, shell);
    let startup = std::fs::read_to_string(&file).unwrap();
    let call = format!("sh '{}'\n", script.display());
    if !startup.contains(&call) {
        std::fs::write(&file, format!("{startup}{call}")).unwrap();
    }
    std::fs::write(&pending, "").unwrap();
    pending
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_window_showing_the_shells_own_warning_is_closed_and_the_next_one_is_used() {
    for shell in shells() {
        let space = capturing_space(shell);
        let engine = client(&space);
        write_drawing_programs(&space.home());
        let shows_warning =
            |screens: &Screens| screens.iter().any(|(_, screen)| screen.contents().contains(BASH_WARNING));

        // An ordinary window.
        write_settings(&space, false, PATIENT_LIMIT_MS);
        let pending = warn_once_in_the_next_shell(&space, shell);
        let (expected, ordinary) = driven_window(&space, &engine, shell, "the ordinary window").await;
        assert!(!pending.exists(), "a window showed the warning");
        assert!(
            !shows_warning(&expected) && shell_noise(&ordinary.raw()).is_none(),
            "and it is not this one"
        );
        drop(ordinary);

        // A captured window: the one that showed the warning is closed, its
        // session ended, and the next window is a session of its own.
        write_settings(&space, true, PATIENT_LIMIT_MS);
        let pending = warn_once_in_the_next_shell(&space, shell);
        let (drawn, window) = driven_window(&space, &engine, shell, "the captured window").await;
        assert!(!pending.exists(), "a window showed the warning");
        assert!(!shows_warning(&drawn) && shell_noise(&window.raw()).is_none(), "and it is not this one");
        // The session of the window that was thrown away leaves nothing behind.
        let sessions = eventually_async("the thrown-away window's session to be gone", || async {
            let sessions = all_sessions(&engine).await;
            (sessions.len() == 1).then_some(sessions)
        })
        .await;
        assert!(sessions[0].is_live(), "the window in use has its session: {sessions:?}");

        // The two windows that are used show the same screens.
        for ((what, inner), (_, outer)) in expected.iter().zip(&drawn) {
            if let Err(differences) = same_screen(inner, outer) {
                panic!("{}: the captured window differs at `{what}`:\n{differences}", shell.name());
            }
        }
        drop(window);
    }
}

// ---- inheritance, size changes, the exit code ----

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_session_inherits_the_windows_folder_environment_and_size() {
    for shell in shells() {
        let space = capturing_space(shell);
        let engine = client(&space);
        let folder = space.home().join("some folder");
        std::fs::create_dir_all(&folder).unwrap();
        let env = [WINDOW_ENV[0], ("MY_SETTING", "from the window")];
        let mut window = Pty::spawn(&space, &interactive_argv(shell), &folder, &env, 97, 31);
        let session = captured_session(&engine, &window).await;
        assert_eq!(session.labels.get(LABEL_ORIGIN).map(String::as_str), Some(ORIGIN_CAPTURED));
        let holder = Holder::from_labels(&session.labels).unwrap();
        assert_ne!(Some(holder.pid), window.child_id(), "the holder is the capture command, not the shell");
        assert_eq!(session.argv, [shell.name()], "the same shell runs inside");
        assert_eq!(PathBuf::from(&session.cwd).canonicalize().unwrap(), folder.canonicalize().unwrap());
        assert_eq!((session.cols, session.rows), (97, 31));

        // Seen from inside: the folder, the variable, the size, and that it is an engine session.
        window.type_line("echo \"dir=[$(basename \"$PWD\")] var=[$MY_SETTING] size=[$(stty size)]\"");
        window.wait_text("dir=[some folder] var=[from the window] size=[31 97]");
        window
            .type_line("echo \"inside=[$(printenv HC_TERMINAL_ID >/dev/null && echo yes)] level=[$SHLVL]\"");
        // The inner shell stands where the window's shell stood: the same nesting level.
        window.wait_text("inside=[yes] level=[1]");

        // (나) A change of the window's size reaches the inner program.
        window.resize(110, 40);
        eventually_async("the new size in the engine", || async {
            let now = engine.get(&session.address).await.unwrap();
            ((now.cols, now.rows) == (110, 40)).then_some(())
        })
        .await;
        window.type_line("echo \"now=[$(stty size)]\"");
        window.wait_text("now=[40 110]");
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_login_shell_is_captured_as_a_login_shell() {
    for shell in shells() {
        let space = capturing_space(shell);
        let engine = client(&space);
        // A login shell may rebuild `PATH` from the system's files before it
        // reads the line, so the line names the program by its full path.
        let program = install_helper(&space).display().to_string();
        write_startup_file_calling(&space, shell, Some(&program));
        let argv = [shell.name().to_string(), "-l".to_string(), "-i".to_string()];
        let mut window = Pty::spawn(&space, &argv, &space.home(), &WINDOW_ENV, 80, 24);
        let session = captured_session(&engine, &window).await;
        assert_eq!(session.argv, [shell.name(), "-l"]);
        window.type_line("exit 0");
        assert_eq!(window.wait_exit(), 0);
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_window_ends_with_the_inner_shells_exit_code() {
    for shell in shells() {
        let space = capturing_space(shell);
        let engine = client(&space);
        let mut window = open_window(&space, shell);
        let session = captured_session(&engine, &window).await;
        // A lot of output right before the end: all of it must reach the window.
        window.type_line("seq 1 20000; echo the-very-last-line; exit 7");
        assert_eq!(
            window.wait_exit(),
            7,
            "{}: the window's shell leaves with the inner exit code",
            shell.name()
        );
        eventually("the window to be closed by its shell", || window.closed_by_program().then_some(()));
        let text = window.text();
        assert!(text.contains("20000\n") && text.contains("the-very-last-line"), "{text}");
        // The session has ended and nothing needs its record: it went
        // before the window's shell was given the exit code.
        assert!(engine.get(&session.address).await.unwrap_err().is_not_found(), "{}", shell.name());
        assert!(all_sessions(&engine).await.is_empty(), "{}", shell.name());
    }
}

// ---- when capture does not happen ----

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_shell_already_inside_an_engine_session_is_not_captured_again() {
    for shell in shells() {
        let space = capturing_space(shell);
        let engine = client(&space);
        let mut window = open_window(&space, shell);
        let session = captured_session(&engine, &window).await;
        // The shell inside read the same start-up file and was not captured.
        // Neither is another interactive shell started inside it.
        window.type_line(&format!("{} -i", shell.name()));
        window.wait_screen("the nested shell's prompt", |screen| prompts(screen) >= 2);
        window.type_line("echo \"nested=[$HC_TERMINAL_ID]\"");
        window.wait_text(&format!("nested=[{}]", session.address));
        let sessions = all_sessions(&engine).await;
        assert_eq!(sessions.len(), 1, "{sessions:?}");
        // Leaving the nested shell leaves the session; leaving the session's shell ends the window.
        window.type_line("exit 3");
        window.wait_screen("the session's prompt again", |screen| prompts(screen) >= 4);
        window.type_line("exit 5");
        assert_eq!(window.wait_exit(), 5);
    }
}

/// How long `shell` takes from opening the window to its first prompt.
fn time_to_prompt(space: &EngineSpace, shell: Shell) -> (Duration, Pty) {
    let window = open_window(space, shell);
    window.wait_text(PROMPT);
    let took = window.opened().elapsed();
    (took, window)
}

// (다) With the engine switched off the ordinary shell opens, promptly.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn with_the_engine_off_the_ordinary_shell_opens_promptly() {
    // The rule: capture may cost at most its time limit, one second here.
    let limit = Duration::from_millis(1000);
    for shell in shells() {
        // A space whose engine was never started; its service runs.
        let space = EngineSpace::new().unwrap();
        serve_inside_channel(&space);
        write_settings(&space, true, 1000);

        // What the line costs is the difference between two shell starts,
        // each of which a busy computer can make longer from outside. So it
        // is measured a few times when it comes out over the limit (see
        // `fastest_of`): a line that really costs more does so every time.
        let cost = fastest_of(limit, || {
            write_startup_file(&space, shell, false);
            let (without_line, window) = time_to_prompt(&space, shell);
            drop(window);

            write_startup_file(&space, shell, true);
            let (with_line, mut window) = time_to_prompt(&space, shell);
            // It is the ordinary shell, and it works (every time).
            window.type_line(&format!("echo \"plain=[{SESSION_OR_NONE}] $(expr 6 \\* 7)\""));
            window.wait_text("plain=[no session] 42");
            assert!(!space.engine_running(), "the line never starts an engine");
            window.type_line("exit 4");
            assert_eq!(window.wait_exit(), 4);

            let cost = with_line.saturating_sub(without_line);
            say(&format!(
                "TIMING {}: engine off: prompt after {with_line:?} with the capture line, {without_line:?} without (capture cost {cost:?})",
                shell.name()
            ));
            cost
        });
        assert!(
            cost < limit,
            "{}: the capture line cost {cost:?} at best in {TIMING_ATTEMPTS} measurements although the \
             engine is off (the limit is {limit:?})",
            shell.name()
        );
    }
}

/// How many starts of each kind are always measured and reported.
const TIMING_SAMPLES: usize = 5;

/// How many more are measured, at most, while none was within the bound.
const TIMING_MORE_SAMPLES: usize = 10;

/// What a thing itself costs, from samples taken on a computer that may be
/// busy: the fastest of them (a busy computer adds to a sample from outside
/// and never takes anything away). When none of `samples` is within `bound`,
/// a few more are taken; something that really costs more than the bound
/// does so in every one of them.
fn fastest_sample(samples: &[Duration], bound: Duration, more: impl FnMut() -> Duration) -> Duration {
    let fastest = samples.iter().min().copied().expect("at least one sample");
    if fastest < bound { fastest } else { fastest.min(fastest_of_up_to(TIMING_MORE_SAMPLES, bound, more)) }
}

#[test]
fn fastest_sample_takes_more_only_when_none_of_the_first_fits() {
    let ms = Duration::from_millis;
    // One of the first samples fits: it is the answer and nothing more is measured.
    let mut taken = 0;
    let fastest = fastest_sample(&[ms(900), ms(40), ms(300)], ms(100), || {
        taken += 1;
        ms(1)
    });
    assert_eq!((fastest, taken), (ms(40), 0));
    // None fits: more are taken, until one does.
    let more = [ms(400), ms(60), ms(1)];
    let fastest = fastest_sample(&[ms(900), ms(300)], ms(100), || {
        taken += 1;
        more[taken - 1]
    });
    assert_eq!((fastest, taken), (ms(60), 2));
    // Something that is slower every time stays over the bound, after a
    // limited number of samples.
    let mut taken = 0;
    let fastest = fastest_sample(&[ms(900), ms(700)], ms(100), || {
        taken += 1;
        ms(500)
    });
    assert_eq!((fastest, taken), (ms(500), TIMING_MORE_SAMPLES));
}

/// How long the capture command itself takes, without any shell around it.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn how_long_capture_takes() {
    let command = |space: &EngineSpace| {
        let program = install_helper(space).display().to_string();
        [program.as_str(), "capture", "run", "--shell", "bash"].map(str::to_string).to_vec()
    };

    // The failure path: the engine is off (the service runs). From start to "not captured".
    let off = EngineSpace::new().unwrap();
    serve_inside_channel(&off);
    write_settings(&off, true, 1000);
    let mut not_captured = || {
        let mut window = Pty::spawn(&off, &command(&off), &off.home(), &WINDOW_ENV, 80, 24);
        assert_eq!(window.wait_exit(), 0);
        let took = window.opened().elapsed();
        assert!(window.raw().is_empty(), "nothing is drawn or printed when capture does not happen");
        took
    };
    let failures: Vec<Duration> = (0..TIMING_SAMPLES).map(|_| not_captured()).collect();

    // The success path: from start to the first paint of the session on the window.
    let on = capturing_space(Shell::Bash);
    let engine = client(&on);
    let mut captured = || {
        let mut window = Pty::spawn(&on, &command(&on), &on.home(), &WINDOW_ENV, 80, 24);
        let painted = eventually("the first paint", || window.first_output());
        let took = painted.duration_since(window.opened());
        window.wait_text(PROMPT);
        window.type_line("exit 0");
        assert_eq!(window.wait_exit(), 0);
        // Directly in a window the command's answer lands on the screen: the exit code.
        window.wait_text("\n0");
        took
    };
    let successes: Vec<Duration> = (0..TIMING_SAMPLES).map(|_| captured()).collect();

    let worst = |times: &[Duration]| times.iter().max().copied().unwrap();
    let median = |times: &[Duration]| {
        let mut sorted = times.to_vec();
        sorted.sort();
        sorted[sorted.len() / 2]
    };
    say(&format!(
        "TIMING capture command: engine off (not captured): median {:?}, worst {:?}; engine on (start to first paint): median {:?}, worst {:?}",
        median(&failures),
        worst(&failures),
        median(&successes),
        worst(&successes)
    ));
    // Median and worst are reported, not asserted: they say how busy this
    // computer is as much as what capture costs (the worst is usually the
    // first start of a freshly built program while every other test starts
    // an engine). What capture itself costs is at most its fastest start.
    let (quick, painted_soon) = (Duration::from_millis(250), Duration::from_millis(500));
    let fastest = fastest_sample(&failures, quick, &mut not_captured);
    assert!(fastest < quick, "not captured after {fastest:?} at best; the first samples: {failures:?}");
    let fastest = fastest_sample(&successes, painted_soon, &mut captured);
    assert!(
        fastest < painted_soon,
        "first paint after {fastest:?} at best; the first samples: {successes:?}"
    );
    // Every window was a session (it printed what its session ended with),
    // and no session is left: not running, and not as a record either.
    let sessions = all_sessions(&engine).await;
    assert!(sessions.is_empty(), "every window's session ended and left no record: {sessions:?}");
}

// ---- (라) the window goes away ----

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn closing_the_window_ends_the_session_at_once() {
    for shell in shells() {
        let space = capturing_space(shell);
        let engine = client(&space);
        let mut window = open_window(&space, shell);
        let session = captured_session(&engine, &window).await;
        let holder = Holder::from_labels(&session.labels).unwrap();
        let mut changes = changes_of(&engine).await;

        window.close();
        let reason = ended_and_removed(&mut changes, &session.address).await;
        assert_eq!(reason, "killed", "{}: ended by the holder", shell.name());
        eventually("the holder to leave", || (!holder.is_alive()).then_some(()));
        assert!(all_sessions(&engine).await.is_empty(), "{}: no record is left", shell.name());
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_kept_session_stays_when_its_window_is_closed() {
    for shell in shells() {
        let space = capturing_space(shell);
        let engine = client(&space);
        let mut window = open_window(&space, shell);
        let session = captured_session(&engine, &window).await;
        let holder = Holder::from_labels(&session.labels).unwrap();
        let kept = BTreeMap::from([(LABEL_KEPT.to_string(), "true".to_string())]);
        engine.label(&session.address, &kept).await.unwrap();

        window.close();
        eventually("the holder to leave", || (!holder.is_alive()).then_some(()));
        let now = engine.get(&session.address).await.unwrap();
        assert!(now.is_live(), "{}: a kept session outlives its window", shell.name());

        // The service's decision agrees: kept, so it stays. Without "keep" it would be ended.
        let sessions = all_sessions(&engine).await;
        assert!(sessions_without_holder(&sessions, Holder::is_alive).is_empty());
        engine
            .label(&session.address, &BTreeMap::from([(LABEL_KEPT.to_string(), String::new())]))
            .await
            .unwrap();
        let sessions = all_sessions(&engine).await;
        assert_eq!(
            sessions_without_holder(&sessions, Holder::is_alive),
            std::slice::from_ref(&session.address)
        );
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_holder_killed_by_force_leaves_a_session_the_service_can_find() {
    for shell in shells() {
        let space = capturing_space(shell);
        let engine = client(&space);
        let mut window = open_window(&space, shell);
        let session = captured_session(&engine, &window).await;
        let holder = Holder::from_labels(&session.labels).unwrap();
        assert!(sessions_without_holder(&all_sessions(&engine).await, Holder::is_alive).is_empty());

        // The process holding the window dies without a chance to do anything.
        let killed = Command::new("/bin/kill")
            .args(["-9", &holder.pid.to_string()])
            .stdin(Stdio::null())
            .status()
            .unwrap();
        assert!(killed.success());
        eventually("the holder to be gone", || (!holder.is_alive()).then_some(()));

        // The session is still there, and the decision names it.
        let sessions = all_sessions(&engine).await;
        let live: Vec<&Terminal> = sessions.iter().filter(|session| session.is_live()).collect();
        assert_eq!(live.len(), 1);
        assert!(is_captured(&live[0].labels));
        assert_eq!(live[0].labels.get(LABEL_HOLDER), Some(&holder.to_string()));
        assert_eq!(
            sessions_without_holder(&sessions, Holder::is_alive),
            std::slice::from_ref(&session.address)
        );

        // The window itself falls back to its own shell, which still works.
        window.type_line(&format!("echo \"fallback=[{SESSION_OR_NONE}]\""));
        window.wait_text("fallback=[no session]");
        engine.kill(&session.address).await.unwrap();
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_holder_told_to_end_ends_its_session_and_gives_the_window_back() {
    for shell in shells() {
        // Told to terminate, or told that its terminal hung up.
        for signal in ["-TERM", "-HUP"] {
            let space = capturing_space(shell);
            let engine = client(&space);
            let mut window = open_window(&space, shell);
            let session = captured_session(&engine, &window).await;
            let holder = Holder::from_labels(&session.labels).unwrap();
            let mut changes = changes_of(&engine).await;

            // Asked to end (not killed): the holder can still follow the rule itself.
            let told = Command::new("/bin/kill")
                .args([signal, &holder.pid.to_string()])
                .stdin(Stdio::null())
                .status()
                .unwrap();
            assert!(told.success());
            let reason = ended_and_removed(&mut changes, &session.address).await;
            assert_eq!(reason, "killed", "{} {signal}", shell.name());
            eventually("the holder to leave", || (!holder.is_alive()).then_some(()));
            // The window's own shell goes on.
            window.type_line(&format!("echo \"fallback=[{SESSION_OR_NONE}]\""));
            window.wait_text("fallback=[no session]");
            window.type_line("exit 2");
            assert_eq!(window.wait_exit(), 2, "{} {signal}", shell.name());
        }
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_captured_window_survives_a_restart_of_the_engine() {
    for shell in shells() {
        let space = capturing_space(shell);
        let engine = client(&space);
        let mut window = open_window(&space, shell);
        let session = captured_session(&engine, &window).await;
        let holder = Holder::from_labels(&session.labels).unwrap();
        // A variable of the shell inside (fish sets one in its own words).
        window.type_line(match shell {
            Shell::Zsh | Shell::Bash => "mark=before-the-restart",
            Shell::Fish => "set mark before-the-restart",
        });

        // The engine restarts (as it does for an update); its terminals keep running.
        let restarted = space.hc_output(&["server", "restart", "--json"]).unwrap();
        assert!(restarted.status.success(), "{}", String::from_utf8_lossy(&restarted.stderr));

        // The window is attached to the same session again, with the same shell in it.
        window.type_line("echo \"again=[$HC_TERMINAL_ID] mark=[$mark]\"");
        window.wait_text(&format!("again=[{}] mark=[before-the-restart]", session.address));
        assert!(holder.is_alive());
        assert!(sessions_without_holder(&all_sessions(&engine).await, Holder::is_alive).is_empty());
        window.type_line("exit 4");
        assert_eq!(window.wait_exit(), 4, "{}", shell.name());
    }
}

/// The engine ends every program when it is stopped. The session is over,
/// and the window ends with it: its shell leaves with the code the capture
/// command answers, and that is how the engine said the session ended.
///
/// Which code that is depends on the shell inside: the engine hangs up on
/// it, and bash dies of that signal (129) while zsh leaves by itself with
/// 1. A shell that leaves by itself with 0 when it is hung up ends the
/// window with 0 (the fish of the first Linux run did): so the code is
/// compared with what the engine said, not with a number. What was seen is
/// printed for every shell, also when the test passes.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn stopping_the_engine_ends_the_session_and_with_it_the_window() {
    for shell in shells() {
        let mut space = capturing_space(shell);
        let engine = client(&space);
        // The capture command notes its answer where the test can read it.
        let answers = space.root().join("capture-answers");
        let env = [WINDOW_ENV[0], ("TENAWA_CAPTURE_HELPER_LOG", answers.to_str().unwrap())];
        let mut window = Pty::spawn(&space, &interactive_argv(shell), &space.home(), &env, 80, 24);
        let session = captured_session(&engine, &window).await;
        let mut changes = changes_of(&engine).await;

        space.stop_engine().unwrap();
        let left_with = window.wait_exit();

        // What the engine said about the session before it was gone.
        let mut said = Vec::new();
        while let Ok(Some(change)) = tokio::time::timeout(Duration::from_secs(2), changes.next()).await {
            if let Change::Event(event) = change
                && event.terminal.as_deref() == Some(session.address.as_str())
            {
                said.push((event.kind.clone(), event.data.clone()));
            }
        }
        let answered = std::fs::read_to_string(&answers).unwrap_or_default();
        let seen = format!(
            "{}: the window's shell left with {left_with}; the capture command answered {:?}; the engine \
             said {said:?}\n--- screen ---\n{}",
            shell.name(),
            answered.trim_end(),
            window.text()
        );
        say(&format!("ENGINE STOPPED {}", seen.lines().next().unwrap_or_default()));

        // The engine ended the session, and said how.
        let ended = said.iter().find(|(kind, _)| kind == "finished").map(|(_, data)| data);
        let ended = ended.unwrap_or_else(|| panic!("the engine never said that the session ended. {seen}"));
        assert_eq!(ended["reason"], "server_stop", "the session did not end by the engine's stop. {seen}");
        let ended_with = exit_code_for(ended["exit_code"].as_i64(), ended["signal"].as_i64());
        // The capture command answered exactly that, as a session that ended ...
        let expected = format!("Ended {{ session: {:?}, exit_code: {ended_with} }}", session.address);
        assert_eq!(answered.trim_end(), expected, "{seen}");
        // ... and the window's shell left with it.
        assert_eq!(left_with, u32::from(ended_with), "{seen}");
    }
}

/// A shell that was started with a command (`zsh -i -c '<command>'`: what
/// `ssh -t host 'zsh -ic …'` does, or a tool that starts its shell with
/// `-i`) reads the start-up file as an interactive shell, with the window on
/// its standard input, capture on and the service running. It is not
/// captured: the command runs in it and its exit code comes back. Captured,
/// the window would wait at the inner shell's prompt and the command would
/// never run.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_shell_started_with_a_command_runs_it_and_is_not_captured() {
    for shell in shells() {
        if shell == Shell::Fish {
            // fish gives its start-up file no way to see the command string
            // (see the `line` module): `fish -i -c` in a window is captured.
            continue;
        }
        let space = capturing_space(shell);
        let engine = client(&space);
        let argv = [shell.name(), "-i", "-c", "echo the-command-ran; exit 9"].map(str::to_string);
        let mut window = Pty::spawn(&space, &argv, &space.home(), &WINDOW_ENV, 80, 24);
        assert_eq!(window.wait_exit(), 9, "{}: the command's own exit code", shell.name());
        window.wait_text("the-command-ran");
        assert!(!window.text().contains(PROMPT), "{}: no inner shell opened", shell.name());
        let sessions = engine.list(&captured_query()).await.unwrap();
        assert!(sessions.is_empty(), "{}: no session was made: {sessions:?}", shell.name());
    }
}
