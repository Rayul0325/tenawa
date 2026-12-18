#![cfg(unix)]
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
//! The attach-and-relay part against the in-memory engine, with a real
//! pseudo-terminal standing in for the window.

mod common;

use common::{Pty, eventually};
use rustix::termios::{LocalModes, OutputModes, Termios, tcgetattr};
use serde_json::json;
use std::fs::File;
use std::time::Duration;
use tenawa_capture::{RelayEnd, RelayError, RelayOptions, Window, WindowNotifier, attach_window, relay};
use tenawa_engine::fake::FakeEngine;
use tenawa_engine::{AttachBackend, AttachEvent, Attachment, Engine, EngineError, Terminal};
use tokio::task::JoinHandle;

type Relaying = JoinHandle<Result<RelayEnd, RelayError>>;

struct Scene {
    fake: FakeEngine,
    session: String,
    pty: Pty,
    /// A second handle on the window's terminal, to look at its mode.
    tty: File,
    mode_before: Termios,
    notifier: WindowNotifier,
    relaying: Relaying,
}

/// A window of 80x24 attached to a fresh session of the in-memory engine.
async fn attached(options: RelayOptions) -> Scene {
    let fake = FakeEngine::new();
    let session = fake.add_terminal(json!({}));
    let pty = Pty::open(80, 24);
    let tty = pty.window_file();
    let mode_before = tcgetattr(&tty).unwrap();
    let mut window = Window::new(pty.window_file()).unwrap();
    let notifier = window.notifier();
    let relaying = tokio::spawn({
        let (fake, session) = (fake.clone(), session.clone());
        async move { attach_window(&fake, &session, &mut window, &options).await }
    });
    eventually("the window to be attached in raw mode", || {
        let attached = !fake.calls_of("terminal.attach").is_empty();
        (attached && !tcgetattr(&tty).unwrap().local_modes.contains(LocalModes::ICANON)).then_some(())
    });
    Scene { fake, session, pty, tty, mode_before, notifier, relaying }
}

fn same_mode(a: &Termios, b: &Termios) -> bool {
    // PENDIN is not a setting: the system raises it by itself whenever line
    // editing is switched back on, until the next read.
    a.input_modes == b.input_modes
        && a.output_modes == b.output_modes
        && a.control_modes == b.control_modes
        && a.local_modes.difference(LocalModes::PENDIN) == b.local_modes.difference(LocalModes::PENDIN)
}

impl Scene {
    fn drawn(&self) -> Vec<u8> {
        self.pty.raw()
    }

    fn wait_drawn(&self, bytes: &[u8]) {
        eventually("the session's output on the window", || {
            self.drawn().windows(bytes.len()).any(|window| window == bytes).then_some(())
        });
    }

    fn wait_typed(&self, bytes: &[u8]) {
        eventually("the typed keys in the session", || {
            (self.fake.typed(&self.session) == bytes).then_some(())
        });
    }

    async fn end(&mut self) -> RelayEnd {
        tokio::time::timeout(common::PATIENCE, &mut self.relaying)
            .await
            .expect("the relay did not end")
            .unwrap()
            .unwrap()
    }

    fn mode_is_restored(&self) -> bool {
        same_mode(&tcgetattr(&self.tty).unwrap(), &self.mode_before)
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn every_byte_flows_both_ways_unchanged() {
    let mut scene = attached(RelayOptions::default()).await;
    assert_eq!(
        scene.fake.calls_of("terminal.attach")[0],
        json!({"terminal": scene.session, "cols": 80, "rows": 24})
    );
    let every_byte: Vec<u8> = (0..=255).collect();

    // Session to window: nothing is translated on the way (not even a line feed).
    scene.fake.output(&scene.session, &every_byte);
    scene.wait_drawn(&every_byte);
    assert_eq!(scene.drawn(), every_byte);

    // Window to session: every key as typed, the ones a terminal usually
    // acts on itself included (Ctrl+C, Ctrl+D, Ctrl+\, Ctrl+S, Enter).
    scene.pty.type_bytes(&every_byte);
    scene.wait_typed(&every_byte);

    // While attached the window does not echo or translate by itself.
    let mode = tcgetattr(&scene.tty).unwrap();
    assert!(!mode.local_modes.intersects(LocalModes::ECHO | LocalModes::ICANON | LocalModes::ISIG));
    assert!(!mode.output_modes.contains(OutputModes::OPOST));

    scene.fake.finish(&scene.session, 0);
    assert!(matches!(scene.end().await, RelayEnd::Exited { exit_code: 0, .. }));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_program_ending_ends_the_relay_with_its_exit_code() {
    let mut scene = attached(RelayOptions::default()).await;
    scene.fake.output(&scene.session, b"last words");
    scene.fake.finish(&scene.session, 7);
    let RelayEnd::Exited { exit_code, end } = scene.end().await else { panic!("not an exit") };
    assert_eq!(exit_code, 7);
    assert_eq!(end.exit_code(), Some(7));
    assert!(scene.mode_is_restored(), "the terminal's mode comes back");
    // What the program printed last is on the window, and nothing was added after it.
    scene.wait_drawn(b"last words");
    assert!(scene.drawn().ends_with(b"last words"), "{:?}", String::from_utf8_lossy(&scene.drawn()));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_killed_program_ends_the_relay_like_a_shell_would_report_it() {
    let mut scene = attached(RelayOptions::default()).await;
    scene.fake.output(&scene.session, b"\x1b[?1049h\x1b[?25lFULL SCREEN");
    scene
        .pty
        .wait_screen("the full-screen program", |screen| screen.alternate_screen() && screen.hide_cursor());
    scene.fake.call("terminal.kill", json!({"terminal": scene.session}), None).await.unwrap();
    // Hang-up is signal 1: 128 + 1.
    assert!(matches!(scene.end().await, RelayEnd::Exited { exit_code: 129, .. }));
    assert!(scene.mode_is_restored());
    // The program could not tidy up after itself, so the relay does.
    scene
        .pty
        .wait_screen("the ordinary screen", |screen| !screen.alternate_screen() && !screen.hide_cursor());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn everything_printed_is_drawn_before_the_relay_lets_go_of_the_window() {
    let mut scene = attached(RelayOptions::default()).await;
    // The window is not taking output at the moment, and the program prints
    // many times what a terminal holds back, right before it ends.
    scene.pty.hold_output();
    let printed: Vec<u8> = (0..3_000).flat_map(|number| format!("line {number}\n").into_bytes()).collect();
    assert!(printed.len() > 25_000, "{} bytes", printed.len());
    scene.fake.output(&scene.session, &printed);
    scene.fake.call("terminal.kill", json!({"terminal": scene.session}), None).await.unwrap();

    // The relay knows the session is over, and it still has output the
    // window has not taken: it does not let go of the window yet. (A short
    // real wait: the relay itself gives a window two seconds for this.)
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert!(!scene.relaying.is_finished(), "the relay let go of a window with output still to draw");
    assert!(scene.drawn().is_empty(), "the window was not held: {} bytes drawn", scene.drawn().len());

    // The window takes output again: all of it arrives, byte for byte
    // (nothing is drawn after the terminal's own mode came back, which would
    // translate the line feeds), and only then is the window tidied.
    scene.pty.release_output();
    assert!(matches!(scene.end().await, RelayEnd::Exited { .. }));
    scene.pty.settled_screen();
    let drawn = scene.drawn();
    assert!(drawn.starts_with(&printed), "the output arrived changed, cut short or out of order");
    let after = String::from_utf8_lossy(&drawn[printed.len()..]).into_owned();
    assert!(after.starts_with("\x1b[!p") && after.ends_with("\r\n"), "{after:?}");
    assert_eq!(drawn.iter().filter(|byte| **byte == b'\r').count(), 1, "a line feed was translated");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_window_that_takes_the_last_output_slowly_still_gets_all_of_it() {
    let mut scene = attached(RelayOptions::default()).await;
    // A slow window: about ten kilobytes a second, without ever stopping.
    // The last output is six seconds' worth of that (in real time: the
    // relay's patience with a window is counted in real seconds). It has to
    // keep the relay well beyond the two seconds it waits for a window that
    // takes nothing, and the relay is done as soon as everything is handed
    // over: what the terminal itself holds back counts as taken. On Linux a
    // terminal holds back about ten kilobytes, and three seconds' worth
    // kept the relay for 1.9 seconds only: too short to tell anything.
    scene.pty.take_output_slowly(1024, Duration::from_millis(100));
    let printed: Vec<u8> = (0..6_000).flat_map(|number| format!("line {number}\n").into_bytes()).collect();
    assert!(printed.len() > 55_000, "{} bytes", printed.len());
    scene.fake.output(&scene.session, &printed);
    let ended_at = std::time::Instant::now();
    scene.fake.finish(&scene.session, 0);
    assert!(matches!(scene.end().await, RelayEnd::Exited { exit_code: 0, .. }));
    let stayed = ended_at.elapsed();
    // Everything had been handed to the window by then (the little a
    // terminal holds back may still be on its way in): it all arrives, byte
    // for byte (nothing was written after the terminal's own mode came
    // back, which would translate the line feeds), and nothing after it.
    scene.pty.take_output_slowly(8192, Duration::ZERO);
    scene.pty.settled_screen();
    let drawn = scene.drawn();
    assert_eq!(drawn.len(), printed.len(), "the relay let go after {stayed:?} with output still to draw");
    assert!(drawn == printed, "the output arrived changed");
    // And that took longer than the relay waits for a window that takes
    // nothing (two seconds): it stayed because the window kept taking output.
    assert!(stayed > Duration::from_millis(2300), "the window was not slow enough to tell: {stayed:?}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_window_that_takes_nothing_any_more_does_not_hold_the_relay_for_ever() {
    let mut scene = attached(RelayOptions::default()).await;
    scene.pty.hold_output();
    let printed: Vec<u8> = (0..3_000).flat_map(|number| format!("line {number}\n").into_bytes()).collect();
    scene.fake.output(&scene.session, &printed);
    let ended_at = std::time::Instant::now();
    scene.fake.finish(&scene.session, 5);
    // The session's exit code is still passed on, after a bounded wait.
    assert!(matches!(scene.end().await, RelayEnd::Exited { exit_code: 5, .. }));
    let stayed = ended_at.elapsed();
    assert!(stayed >= Duration::from_millis(1900), "it did not wait for the window at all: {stayed:?}");
    assert!(scene.mode_is_restored());
    assert!(scene.drawn().is_empty(), "the window was not held");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_size_change_reaches_the_session() {
    let mut scene = attached(RelayOptions::default()).await;
    let size = |scene: &Scene| {
        let record = scene.fake.record(&scene.session).unwrap();
        (record["cols"].as_u64().unwrap(), record["rows"].as_u64().unwrap())
    };
    assert_eq!(size(&scene), (80, 24), "attaching gives the session the window's size");
    scene.pty.resize(101, 33);
    scene.notifier.resized();
    eventually("the new size in the session", || (size(&scene) == (101, 33)).then_some(()));
    scene.fake.finish(&scene.session, 0);
    scene.end().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_detach_key_leaves_without_ending_the_session() {
    let options = RelayOptions { detach_key: Some(0x1c) };
    let mut scene = attached(options).await;
    scene.fake.output(&scene.session, b"\x1b[?1049h\x1b[?25lFULL SCREEN");
    scene.pty.wait_screen("the full-screen program", |screen| screen.alternate_screen());
    scene.pty.type_bytes(b"ab\x1ccd");
    assert_eq!(scene.end().await, RelayEnd::Detached);
    // Keys before the detach key were typed; the key itself and what followed were not.
    assert_eq!(scene.fake.typed(&scene.session), b"ab");
    assert_eq!(scene.fake.record(&scene.session).unwrap()["state"], "live");
    assert!(scene.mode_is_restored());
    // The window is left usable: the ordinary screen, a visible cursor.
    scene
        .pty
        .wait_screen("the ordinary screen", |screen| !screen.alternate_screen() && !screen.hide_cursor());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_window_that_closes_ends_the_relay_and_leaves_the_session_alone() {
    let mut scene = attached(RelayOptions::default()).await;
    scene.pty.close();
    assert_eq!(scene.end().await, RelayEnd::WindowGone);
    assert_eq!(scene.fake.record(&scene.session).unwrap()["state"], "live");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_hang_up_note_ends_the_relay_and_restores_the_mode() {
    let mut scene = attached(RelayOptions::default()).await;
    scene.notifier.gone();
    assert_eq!(scene.end().await, RelayEnd::WindowGone);
    assert!(scene.mode_is_restored());
    assert_eq!(scene.fake.record(&scene.session).unwrap()["state"], "live");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_lost_engine_ends_the_relay_and_tidies_the_window() {
    let pty = Pty::open(80, 24);
    let tty = pty.window_file();
    let mode_before = tcgetattr(&tty).unwrap();
    let mut window = Window::new(pty.window_file()).unwrap();
    let terminal = Terminal::from_raw(json!({"address": "t1"})).unwrap();
    let (attachment, AttachBackend { events, commands }) = Attachment::open(terminal, json!({}));
    let relaying =
        tokio::spawn(async move { relay(attachment, &mut window, &RelayOptions::default()).await });
    events.send(AttachEvent::Output(b"\x1b[?1049hFULL SCREEN".to_vec())).await.unwrap();
    pty.wait_screen("the full-screen program", |screen| screen.alternate_screen());
    // The engine goes away without a word.
    drop((events, commands));
    let end = tokio::time::timeout(common::PATIENCE, relaying).await.unwrap().unwrap().unwrap();
    assert!(matches!(&end, RelayEnd::Lost { error } if error.is_down()), "{end:?}");
    assert!(same_mode(&tcgetattr(&tty).unwrap(), &mode_before));
    pty.wait_screen("the ordinary screen", |screen| !screen.alternate_screen());
}

#[tokio::test(start_paused = true)]
async fn a_detach_the_engine_never_confirms_still_leaves() {
    let mut pty = Pty::open(80, 24);
    let tty = pty.window_file();
    let mut window = Window::new(pty.window_file()).unwrap();
    let terminal = Terminal::from_raw(json!({"address": "t1"})).unwrap();
    // The far side takes the request to leave and never answers it.
    let (attachment, silent_engine) = Attachment::open(terminal, json!({}));
    let options = RelayOptions { detach_key: Some(0x1c) };
    let relaying = tokio::spawn(async move { relay(attachment, &mut window, &options).await });
    while tcgetattr(&tty).unwrap().local_modes.contains(LocalModes::ICANON) {
        tokio::task::yield_now().await;
    }
    pty.type_bytes(b"\x1c");
    // (No time limit of the test's own here: with the clock paused it would
    // run out before the key has travelled through the real terminal.)
    let started = tokio::time::Instant::now();
    assert_eq!(relaying.await.unwrap().unwrap(), RelayEnd::Detached);
    assert!(started.elapsed() <= Duration::from_secs(30), "{:?}", started.elapsed());
    drop(silent_engine);
}

#[tokio::test(start_paused = true)]
async fn an_engine_that_takes_nothing_any_more_counts_as_lost() {
    let pty = Pty::open(80, 24);
    let mut window = Window::new(pty.window_file()).unwrap();
    let notifier = window.notifier();
    let terminal = Terminal::from_raw(json!({"address": "t1"})).unwrap();
    // The far side of the stream is there, but never takes anything.
    let (attachment, stuck_engine) = Attachment::open(terminal, json!({}));
    // More size changes than the stream can hold back.
    for _ in 0..200 {
        notifier.resized();
    }
    let started = tokio::time::Instant::now();
    let end = tokio::time::timeout(
        Duration::from_secs(3600),
        relay(attachment, &mut window, &RelayOptions::default()),
    )
    .await
    .expect("the relay waits for the engine forever")
    .unwrap();
    assert!(matches!(&end, RelayEnd::Lost { error } if error.is_down()), "{end:?}");
    // It waited for the engine for a while, not forever: the window can still be closed.
    let waited = started.elapsed();
    assert!(waited >= Duration::from_secs(5) && waited <= Duration::from_secs(60), "{waited:?}");
    drop(stuck_engine);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn keys_typed_between_two_relays_reach_the_second_one() {
    let fake = FakeEngine::new();
    let session = fake.add_terminal(json!({}));
    let mut pty = Pty::open(80, 24);
    let tty = pty.window_file();
    let raw = || !tcgetattr(&tty).unwrap().local_modes.contains(LocalModes::ICANON);
    let mut window = Window::new(pty.window_file()).unwrap();
    let options = RelayOptions { detach_key: Some(0x1c) };

    let first = tokio::spawn({
        let (fake, session, options) = (fake.clone(), session.clone(), options.clone());
        async move {
            let end = attach_window(&fake, &session, &mut window, &options).await.unwrap();
            (end, window)
        }
    });
    eventually("the first relay", || raw().then_some(()));
    pty.type_bytes(b"one\x1c");
    let (end, mut window) = tokio::time::timeout(common::PATIENCE, first).await.unwrap().unwrap();
    assert_eq!(end, RelayEnd::Detached);
    eventually("the keys of the first relay", || (fake.typed(&session) == b"one").then_some(()));

    // Nobody is attached while this is typed.
    assert!(!raw());
    pty.type_bytes(b"two");
    let second = tokio::spawn({
        let (fake, session) = (fake.clone(), session.clone());
        async move { attach_window(&fake, &session, &mut window, &RelayOptions::default()).await }
    });
    eventually("the keys typed in between", || (fake.typed(&session) == b"onetwo").then_some(()));
    pty.type_bytes(b"three");
    eventually("the keys of the second relay", || (fake.typed(&session) == b"onetwothree").then_some(()));
    fake.finish(&session, 0);
    assert!(matches!(second.await.unwrap().unwrap(), RelayEnd::Exited { exit_code: 0, .. }));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn nothing_is_touched_when_the_session_cannot_be_attached() {
    let fake = FakeEngine::new();
    let pty = Pty::open(80, 24);
    let tty = pty.window_file();
    let mode_before = tcgetattr(&tty).unwrap();
    let mut window = Window::new(pty.window_file()).unwrap();
    let refused = attach_window(&fake, "t404", &mut window, &RelayOptions::default()).await.unwrap_err();
    assert!(matches!(&refused, RelayError::Engine(error) if error.is_not_found()), "{refused:?}");
    fake.set_down(true);
    let down = attach_window(&fake, "t1", &mut window, &RelayOptions::default()).await.unwrap_err();
    assert!(matches!(&down, RelayError::Engine(EngineError::Down { .. })), "{down:?}");
    assert!(same_mode(&tcgetattr(&tty).unwrap(), &mode_before));
    assert!(pty.raw().is_empty());
}

#[test]
fn a_window_must_be_a_terminal() {
    let not_a_terminal = File::open("/dev/null").unwrap();
    assert!(Window::new(not_a_terminal).is_err());
    let pty = Pty::open(132, 43);
    let window = Window::new(pty.window_file()).unwrap();
    assert_eq!(window.size().unwrap(), (132, 43));
}

#[test]
fn exit_codes_as_a_shell_reports_them() {
    use tenawa_capture::exit_code_for;
    assert_eq!(exit_code_for(Some(0), None), 0);
    assert_eq!(exit_code_for(Some(7), None), 7);
    assert_eq!(exit_code_for(Some(255), None), 255);
    // An exit code wins over a signal, and only its low byte counts.
    assert_eq!(exit_code_for(Some(3), Some(9)), 3);
    assert_eq!(exit_code_for(Some(256 + 4), None), 4);
    assert_eq!(exit_code_for(Some(-1), None), 255);
    // Ended by a signal: 128 + the signal.
    assert_eq!(exit_code_for(None, Some(1)), 129);
    assert_eq!(exit_code_for(None, Some(15)), 143);
    assert_eq!(exit_code_for(None, Some(500)), 255);
    assert_eq!(exit_code_for(None, Some(-3)), 1);
    // Ended, and nobody knows how: a failure.
    assert_eq!(exit_code_for(None, None), 1);
}
