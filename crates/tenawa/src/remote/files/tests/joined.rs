//! Tests of a file of a session on a joined computer: the hand that joined
//! computer has (what it looks at, what it opens for sending, what it
//! watches), and the far path of the main computer (the making, the page, the
//! button, the transfer) over a real hub with a joined computer whose answers
//! are either its own real parts or hand-written packets.
//!
//! Time is paused where a wait is part of the story, and the clock of each
//! computer is moved by hand.

use super::*;
use crate::remote::files::far_upload::{FarAsker, FarPut};
use crate::remote::tests::bench_with_hub;
use std::io::Write as _;
use std::sync::atomic::AtomicBool;
use tenawa_link::wire::{Landed, Looked};
use tenawa_link::{
    EndAsker as _, Entrance as _, FileCarry, Hand, Hub, MemberComputers, MemberLink, Packet, Pieces, Seat,
    Timing, Transport, TransportError,
};
use tenawa_store::Secret;
use tenawa_store::chrono::TimeDelta;
use tenawa_tools::ManualClock;

const MIB: usize = 1024 * 1024;

// ---- a joined computer ----

/// A computer of its own: engine, store, clock, and one session started in a
/// folder that holds `out/chart.png` (120 KiB of sevens).
struct Machine {
    root: PathBuf,
    engine: Arc<FakeEngine>,
    clock: Arc<ManualClock>,
    context: ToolContext,
    work: PathBuf,
    session: String,
}

impl Drop for Machine {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

impl Machine {
    fn new(name: &str) -> Machine {
        Machine::over(name, |fake| fake)
    }

    /// A computer over the engine that `wrap` makes of the fake one.
    fn over(name: &str, wrap: impl FnOnce(Arc<FakeEngine>) -> Arc<dyn Engine>) -> Machine {
        let root = std::env::temp_dir().join(format!("tenawa-far-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let store = tenawa_store::Store::open(&tenawa_core::names::Dirs {
            config: root.join("config"),
            data: root.join("data"),
        })
        .unwrap();
        std::fs::write(store.config_dir().join(tenawa_store::SETTINGS_FILE), "").unwrap();
        let clock = Arc::new(ManualClock::new(start()));
        let engine = Arc::new(FakeEngine::new());
        let context = ToolContext::new(
            wrap(engine.clone()),
            store,
            tenawa_agents::AgentSet::builtin(),
            "mb",
            clock.clone(),
        );
        let work = root.join("work");
        std::fs::create_dir_all(work.join("out")).unwrap();
        std::fs::write(work.join("out/chart.png"), vec![7u8; 120 * 1024]).unwrap();
        let session = engine.add_terminal(json!({"name": "agent", "cwd": work.display().to_string()}));
        Machine { root, engine, clock, context, work, session }
    }

    fn store(&self) -> &tenawa_store::Store {
        self.context.store()
    }

    fn hand(&self) -> FileHand {
        FileHand::new(self.context.clone())
    }

    /// The session is hidden now.
    fn hide(&self) {
        self.store().set_mark(Mark::Hidden, &self.session).unwrap();
    }

    /// The session ended while it was hidden, now.
    fn end_hidden(&self) {
        self.hide();
        assert!(self.store().forget_ended_mark(Mark::Hidden, &self.session, self.context.now()).unwrap());
    }

    fn pass(&self, seconds: i64) {
        self.clock.advance(Duration::from_secs(u64::try_from(seconds).unwrap()));
    }
}

/// When every clock of these tests starts: the one of the bench of the main computer.
fn start() -> DateTime<Utc> {
    DateTime::parse_from_rfc3339("2026-03-01T10:00:00Z").unwrap().with_timezone(&Utc)
}

/// A caller the main computer sends: a `full` connection of an app.
fn bot() -> Caller {
    Caller::connection("bot", Level::Full).with_connection_id("c1")
}

fn spec(session: &str, looked: &Looked, age_s: u64) -> tenawa_link::SendSpec {
    tenawa_link::SendSpec {
        transfer: "transfer".to_string(),
        session: session.to_string(),
        name: looked.name.clone(),
        size: looked.size,
        mark: looked.mark.clone(),
        age_s,
        left: Duration::from_secs(300),
    }
}

/// Every piece a file that is open for sending gives, until it ends.
async fn read_all(sending: &mut dyn tenawa_link::Sending) -> (Vec<u8>, usize) {
    let (mut bytes, mut pieces) = (Vec::new(), 0);
    while let Some(piece) = sending.next().await.unwrap() {
        bytes.extend_from_slice(&piece);
        pieces += 1;
    }
    (bytes, pieces)
}

/// Bytes that do not repeat soon.
fn pattern(length: usize) -> Vec<u8> {
    (0..length).map(|at| (at.wrapping_mul(31).wrapping_add(at >> 8)) as u8).collect()
}

// ---- the hand: what it looks at (G33) ----

#[tokio::test]
async fn the_hand_looks_at_a_file_of_a_session_of_its_computer_and_hands_back_what_only_it_reads() {
    let machine = Machine::new("hand-looks");
    let hand = machine.hand();
    let looked = hand.look(&bot(), &machine.session, "out/chart.png").await.unwrap();
    assert_eq!((looked.name.as_str(), looked.size), ("chart.png", 120 * 1024));
    assert_eq!(looked.mark.as_object().unwrap().len(), 7, "{}", looked.mark);
    // By the full path it is the same file, and the mark says so.
    let full = machine.work.join("out").join("chart.png");
    let again = hand.look(&bot(), &machine.session, full.to_str().unwrap()).await.unwrap();
    assert_eq!(again, looked);
    // Handed back with the order, it opens that file, in pieces, with every byte.
    let mut sending = hand.open_send(&spec(&machine.session, &looked, 0)).await.unwrap();
    let (bytes, pieces) = read_all(&mut *sending).await;
    assert_eq!(bytes, vec![7u8; 120 * 1024]);
    assert_eq!(pieces, 1);
    sending.close().await;
}

#[tokio::test]
async fn the_hand_tells_nothing_of_a_session_that_is_hidden_finished_or_unknown_and_not_even_what_is_wrong_with_the_file()
 {
    let machine = Machine::new("hand-none");
    let hand = machine.hand();
    let refused = |what: &str, told: ToolResult<Looked>| {
        let error = told.unwrap_err();
        assert_eq!(error.code, ErrorCode::NotFound, "{what}: {error:?}");
    };
    refused("unknown", hand.look(&bot(), "t99", "out/chart.png").await);
    refused("by its name on another computer", hand.look(&bot(), "other/t1", "out/chart.png").await);
    // Hidden: the session is none, whatever the file is.
    machine.hide();
    refused("hidden", hand.look(&bot(), &machine.session, "out/chart.png").await);
    refused("hidden, no such file", hand.look(&bot(), &machine.session, "out/nothing.png").await);
    refused("hidden, outside", hand.look(&bot(), &machine.session, "/etc/hosts").await);
    // An inside caller of the main computer sees it, as everywhere.
    let inside = Caller::joined_cli("studio");
    assert!(hand.look(&inside, &machine.session, "out/chart.png").await.is_ok());
    machine.store().clear_mark(Mark::Hidden, &machine.session).unwrap();
    assert!(hand.look(&bot(), &machine.session, "out/chart.png").await.is_ok());
    // Finished.
    machine.engine.finish(&machine.session, 0);
    refused("finished", hand.look(&bot(), &machine.session, "out/chart.png").await);
}

#[tokio::test]
async fn the_hand_refuses_what_a_session_of_its_own_computer_is_refused() {
    let machine = Machine::new("hand-refuses");
    let hand = machine.hand();
    let invalid = |what: &str, told: ToolResult<Looked>| {
        let error = told.unwrap_err();
        assert_eq!(error.code, ErrorCode::InvalidInput, "{what}: {error:?}");
        error.message
    };
    let outside = machine.root.join("outside.txt");
    std::fs::write(&outside, b"not in the folder").unwrap();
    let said = invalid("outside", hand.look(&bot(), &machine.session, outside.to_str().unwrap()).await);
    assert!(said.contains("outside the folder"), "{said}");
    let said = invalid("upwards", hand.look(&bot(), &machine.session, "../outside.txt").await);
    assert!(said.contains("outside the folder"), "{said}");
    invalid("a folder", hand.look(&bot(), &machine.session, "out").await);
    invalid("not there", hand.look(&bot(), &machine.session, "out/nothing.png").await);
    // Through a link that leads out of the folder.
    std::os::unix::fs::symlink(&outside, machine.work.join("out/leads-out.txt")).unwrap();
    invalid("a link out", hand.look(&bot(), &machine.session, "out/leads-out.txt").await);
    // A file above the largest that is carried: told, as it is of a session of this computer.
    let huge = std::fs::File::create(machine.work.join("out/huge.bin")).unwrap();
    huge.set_len(MAX_FILE_BYTES + 1).unwrap();
    let said = invalid("huge", hand.look(&bot(), &machine.session, "out/huge.bin").await);
    assert!(said.contains("64 MiB"), "{said}");
    // And exactly the largest is carried.
    huge.set_len(MAX_FILE_BYTES).unwrap();
    assert_eq!(hand.look(&bot(), &machine.session, "out/huge.bin").await.unwrap().size, MAX_FILE_BYTES);
}

#[tokio::test]
async fn a_start_folder_that_the_engine_does_not_give_as_a_full_path_is_looked_at_by_nobody() {
    let machine = Machine::new("hand-no-full-path");
    // `src/lib.rs` is there below the folder the tests run in: a relative start folder would find it.
    assert!(Path::new("src/lib.rs").is_file());
    for (what, cwd) in [("empty", ""), ("relative", "src")] {
        let session = machine.engine.add_terminal(json!({"name": what, "cwd": cwd}));
        let refused = machine.hand().look(&bot(), &session, "lib.rs").await.unwrap_err();
        assert_eq!(refused.code, ErrorCode::EngineError, "{what}: {refused:?}");
    }
}

#[tokio::test]
async fn a_session_hidden_or_finished_while_the_engine_is_asked_is_told_nothing_of_by_the_hand() {
    for (what, hides) in [("hidden", true), ("finished", false)] {
        let meanwhile: Meanwhile = Arc::default();
        let wrapped = meanwhile.clone();
        let machine = Machine::over(&format!("hand-engine-{what}"), |fake| {
            Arc::new(HappensWhileAsked { fake, meanwhile: wrapped })
        });
        let (store, engine, address) =
            (machine.store().clone(), machine.engine.clone(), machine.session.clone());
        *meanwhile.lock().unwrap() = Some(Box::new(move || {
            if hides {
                store.set_mark(Mark::Hidden, &address).unwrap();
            } else {
                engine.finish(&address, 0);
            }
        }));
        let refused = machine.hand().look(&bot(), &machine.session, "out/chart.png").await.unwrap_err();
        assert_eq!(refused.code, ErrorCode::NotFound, "{what}: {refused:?}");
        assert!(meanwhile.lock().unwrap().is_none(), "{what}: the engine was asked while the hook was set");
    }
}

#[test]
fn a_session_hidden_while_the_engine_is_asked_is_told_nothing_by_the_hand_before_any_file_work_is_asked_of_the_pool()
 {
    runtime_with_the_pool_held().block_on(async {
        let meanwhile: Meanwhile = Arc::default();
        let wrapped = meanwhile.clone();
        let machine = Machine::over("hand-engine-pool-held", |fake| {
            Arc::new(HappensWhileAsked { fake, meanwhile: wrapped })
        });
        let (store, address) = (machine.store().clone(), machine.session.clone());
        *meanwhile.lock().unwrap() = Some(Box::new(move || {
            store.set_mark(Mark::Hidden, &address).unwrap();
        }));
        // The pool is held: a hand that asked it for anything would wait.
        let _release = hold_the_pool().await;
        let told = tokio::time::timeout(
            Duration::from_secs(5),
            machine.hand().look(&bot(), &machine.session, "out/chart.png"),
        )
        .await
        .expect("the hand answered without the pool");
        assert_eq!(told.unwrap_err().code, ErrorCode::NotFound);
    });
}

#[test]
fn a_session_hidden_or_finished_while_the_hand_looks_at_the_file_is_told_nothing_of_it() {
    // Also not what is wrong with the file.
    for (what, ends, path) in [
        ("hidden", false, "out/chart.png"),
        ("finished", true, "out/chart.png"),
        ("hidden, no such file", false, "out/nothing.png"),
    ] {
        runtime_with_the_pool_held().block_on(async {
            let machine = Machine::new(&format!("hand-pool-{what}").replace([' ', ','], "-"));
            let release = hold_the_pool().await;
            let hand = Arc::new(machine.hand());
            let (address, wanted) = (machine.session.clone(), path.to_string());
            let task = tokio::spawn(async move { hand.look(&bot(), &address, &wanted).await });
            // Driven until it is parked at the hop: the pool is held, the runtime has nothing else to do.
            for _ in 0..200 {
                tokio::task::yield_now().await;
            }
            assert!(!task.is_finished(), "{what}: the hand waits for the pool");
            if ends {
                machine.engine.finish(&machine.session, 0);
            } else {
                machine.hide();
            }
            release.send(()).unwrap();
            let refused = task.await.unwrap().unwrap_err();
            assert_eq!(refused.code, ErrorCode::NotFound, "{what}: {refused:?}");
        });
    }
}

// ---- the hand: what it opens (G15) and how (G16) ----

#[tokio::test]
async fn the_hand_opens_only_the_file_that_was_looked_at() {
    let machine = Machine::new("hand-same");
    let hand = machine.hand();
    let path = machine.work.join("out/chart.png");
    let looked = hand.look(&bot(), &machine.session, "out/chart.png").await.unwrap();
    let opens = |what: &str, mark: serde_json::Value| {
        let order = spec(&machine.session, &Looked { mark, ..looked.clone() }, 0);
        let hand = &hand;
        let what = what.to_string();
        async move { (what, hand.open_send(&order).await) }
    };
    let (what, told) = opens("as looked at", looked.mark.clone()).await;
    assert!(told.is_ok(), "{what}");

    // A file put in its place (another inode).
    let other = machine.work.join("out/other.png");
    std::fs::write(&other, vec![7u8; 120 * 1024]).unwrap();
    std::fs::rename(&other, &path).unwrap();
    let (what, told) = opens("another inode", looked.mark.clone()).await;
    assert_eq!(told.err().map(|error| error.code), Some(ErrorCode::InvalidInput), "{what}");

    // The same file, written to since (its time and its size change).
    let again = hand.look(&bot(), &machine.session, "out/chart.png").await.unwrap();
    std::fs::OpenOptions::new().append(true).open(&path).unwrap().write_all(b"more").unwrap();
    let (what, told) = opens("written to", again.mark.clone()).await;
    assert_eq!(told.err().map(|error| error.code), Some(ErrorCode::InvalidInput), "{what}");

    // Gone, or become a link, or a folder.
    let again = hand.look(&bot(), &machine.session, "out/chart.png").await.unwrap();
    std::fs::remove_file(&path).unwrap();
    let (what, told) = opens("gone", again.mark.clone()).await;
    assert_eq!(told.err().map(|error| error.code), Some(ErrorCode::InvalidInput), "{what}");
    std::os::unix::fs::symlink(machine.work.join("out/other-target"), &path).unwrap();
    let (what, told) = opens("a link", again.mark.clone()).await;
    assert_eq!(told.err().map(|error| error.code), Some(ErrorCode::InvalidInput), "{what}");
}

#[tokio::test]
async fn the_hand_refuses_a_mark_that_it_did_not_write() {
    let machine = Machine::new("hand-marks");
    let hand = machine.hand();
    let looked = hand.look(&bot(), &machine.session, "out/chart.png").await.unwrap();
    let mut bad = Vec::new();
    bad.push(("null", serde_json::Value::Null));
    bad.push(("empty", json!({})));
    bad.push(("a text", json!("out/chart.png")));
    let mut more = looked.mark.clone();
    more["extra"] = json!(1);
    bad.push(("one value more", more));
    for key in ["path", "device", "inode", "size", "changed_s", "changed_ns", "looked_at"] {
        let mut less = looked.mark.clone();
        less.as_object_mut().unwrap().remove(key);
        less["extra"] = json!(1);
        bad.push((key, less));
    }
    let mut wrong_type = looked.mark.clone();
    wrong_type["inode"] = json!("1");
    bad.push(("a text for the inode", wrong_type));
    let mut not_hex = looked.mark.clone();
    not_hex["path"] = json!("+f");
    bad.push(("a path that is no hexadecimal", not_hex));
    for (what, moment) in
        [("a moment that is no time", json!("yesterday")), ("a moment that is a number", json!(5))]
    {
        let mut no_time = looked.mark.clone();
        no_time["looked_at"] = moment;
        bad.push((what, no_time));
    }
    let mut odd = looked.mark.clone();
    odd["path"] = json!("abc");
    bad.push(("a path of an odd length", odd));
    let mut relative = looked.mark.clone();
    relative["path"] = json!("6f75742f6368617274");
    bad.push(("a path that is not a full path", relative));
    // A relative path that leads to a file that is there: it is the mark of a file of this computer
    // found by its real path, and a path that is not a full path is no mark of that.
    let there = std::fs::metadata("Cargo.toml").unwrap();
    {
        use std::os::unix::fs::MetadataExt;
        let relative = json!({
            "path": "436172676f2e746f6d6c",
            "device": there.dev(),
            "inode": there.ino(),
            "size": there.len(),
            "changed_s": there.mtime(),
            "changed_ns": there.mtime_nsec(),
            "looked_at": looked.mark["looked_at"],
        });
        bad.push(("a relative path of a file that is there", relative));
    }
    for (what, mark) in bad {
        let told = hand.open_send(&spec(&machine.session, &Looked { mark, ..looked.clone() }, 0)).await;
        assert_eq!(told.err().map(|error| error.code), Some(ErrorCode::InvalidInput), "{what}");
    }
}

#[tokio::test]
async fn the_hand_sends_the_file_in_pieces_and_no_more_than_its_size() {
    let machine = Machine::new("hand-pieces");
    let bytes = pattern(MIB + 12_345);
    std::fs::write(machine.work.join("out/big.bin"), &bytes).unwrap();
    let hand = machine.hand();
    let looked = hand.look(&bot(), &machine.session, "out/big.bin").await.unwrap();
    assert_eq!(looked.size, bytes.len() as u64);
    let mut sending = hand.open_send(&spec(&machine.session, &looked, 0)).await.unwrap();
    let (sent, pieces) = read_all(&mut *sending).await;
    assert!(sent == bytes, "every byte, in order");
    assert!(pieces >= 5, "in pieces and not in one: {pieces}");
    sending.close().await;

    // Told a smaller size, it gives that many bytes and no more.
    let told = Looked { size: 1000, ..looked.clone() };
    let mut sending = hand.open_send(&spec(&machine.session, &told, 0)).await.unwrap();
    let (sent, _) = read_all(&mut *sending).await;
    assert!(sent == bytes[..1000], "no more than the size it was told");

    // The file shorter than the size it was told: the end comes early, which whoever counts sees.
    let told = Looked { size: bytes.len() as u64 + 500, ..looked };
    let mut sending = hand.open_send(&spec(&machine.session, &told, 0)).await.unwrap();
    let (sent, _) = read_all(&mut *sending).await;
    assert_eq!(sent.len(), bytes.len());
}

/// What the hand's computer has when a session was hidden at `T0 + 0`, ended
/// so at once, and another session was made under its address ten seconds
/// later: the entry covers what was made up to then and what was made while
/// no other session was there.
fn ended_hidden_with_its_address_taken_later(machine: &Machine) {
    machine.end_hidden();
    let taken = machine.context.now() + TimeDelta::seconds(10);
    assert!(machine.store().note_address_taken(&machine.session, taken).unwrap());
    machine.pass(60);
}

#[tokio::test]
async fn the_hand_refuses_a_session_that_is_hidden_now_or_ended_hidden_since_the_address_was_made() {
    let machine = Machine::new("hand-age");
    let hand = machine.hand();
    let looked = hand.look(&bot(), &machine.session, "out/chart.png").await.unwrap();
    // Not hidden: opened, whatever the age.
    assert!(hand.open_send(&spec(&machine.session, &looked, 3600)).await.is_ok());
    // Hidden now.
    machine.hide();
    let told = hand.open_send(&spec(&machine.session, &looked, 0)).await;
    assert_eq!(told.err().map(|error| error.code), Some(ErrorCode::NotFound), "hidden now");
    machine.store().clear_mark(Mark::Hidden, &machine.session).unwrap();
    assert!(hand.open_send(&spec(&machine.session, &looked, 0)).await.is_ok());

    // It ended hidden at T0, and another session was made under its address at T0 + 10 s; it is now
    // T0 + 60 s. An address made at T0 (60 s ago) is the old session's; one made at T0 + 40 s (20 s
    // ago) is the new one's.
    ended_hidden_with_its_address_taken_later(&machine);
    let told = hand.open_send(&spec(&machine.session, &looked, 60)).await;
    assert_eq!(
        told.err().map(|error| error.code),
        Some(ErrorCode::NotFound),
        "ended hidden since it was made"
    );
    // The file looked at again now (the other session's), the address made at T0 + 40 s: it opens; made
    // at T0, which is the age that is told, it does not (the age is a bound of its own).
    let later = hand.look(&bot(), &machine.session, "out/chart.png").await.unwrap();
    assert!(hand.open_send(&spec(&machine.session, &later, 20)).await.is_ok(), "made after");
    let told = hand.open_send(&spec(&machine.session, &later, 60)).await;
    assert_eq!(told.err().map(|error| error.code), Some(ErrorCode::NotFound), "the age is a bound too");
    // At the very moment: an entry covers what was recorded up to its end.
    let told = hand.open_send(&spec(&machine.session, &looked, 3600)).await;
    assert_eq!(told.err().map(|error| error.code), Some(ErrorCode::NotFound), "much older");
}

#[tokio::test]
async fn the_hand_judges_from_the_moment_it_looked_at_the_file_and_not_from_the_age_alone() {
    let machine = Machine::new("hand-moment");
    let hand = machine.hand();
    // T0: the file is looked at. T0 + 1: the session ends hidden. Another session is made under its
    // address at T0 + 3. T0 + 4: the file is looked at again, that is, the other session's. Now T0 + 10.
    let first = hand.look(&bot(), &machine.session, "out/chart.png").await.unwrap();
    machine.pass(1);
    machine.end_hidden();
    let taken = machine.context.now() + TimeDelta::seconds(2);
    assert!(machine.store().note_address_taken(&machine.session, taken).unwrap());
    machine.pass(3);
    let second = hand.look(&bot(), &machine.session, "out/chart.png").await.unwrap();
    machine.pass(6);
    // The address is told to be five seconds old, whole seconds rounded down while the order was under
    // way: counted back from now alone it would be made at T0 + 5, after the other session came.
    let told = hand.open_send(&spec(&machine.session, &first, 5)).await;
    assert_eq!(
        told.err().map(|error| error.code),
        Some(ErrorCode::NotFound),
        "looked at before it ended hidden"
    );
    assert!(
        hand.open_send(&spec(&machine.session, &second, 5)).await.is_ok(),
        "looked at after the other came"
    );
}

#[tokio::test]
async fn the_moment_of_a_look_is_taken_after_the_session_was_asked_for_the_last_time() {
    let meanwhile: Meanwhile = Arc::default();
    let wrapped = meanwhile.clone();
    let machine =
        Machine::over("hand-moment-taken", |fake| Arc::new(HappensWhileAsked { fake, meanwhile: wrapped }));
    let clock = machine.clock.clone();
    *meanwhile.lock().unwrap() = Some(Box::new(move || clock.advance(Duration::from_secs(10))));
    let looked = machine.hand().look(&bot(), &machine.session, "out/chart.png").await.unwrap();
    let moment = DateTime::parse_from_rfc3339(looked.mark["looked_at"].as_str().unwrap()).unwrap();
    assert!(
        moment >= start() + TimeDelta::seconds(10),
        "{moment}: not before the questions about the session"
    );
}

#[tokio::test]
async fn the_hand_says_whether_a_session_is_in_sight_by_the_age_of_the_address() {
    let machine = Machine::new("hand-sight");
    let hand = machine.hand();
    assert!(hand.in_sight(&machine.session, 0).await);
    assert!(hand.in_sight(&machine.session, 86_400).await);
    machine.hide();
    assert!(!hand.in_sight(&machine.session, 0).await, "hidden now");
    machine.store().clear_mark(Mark::Hidden, &machine.session).unwrap();
    assert!(hand.in_sight(&machine.session, 0).await);
    ended_hidden_with_its_address_taken_later(&machine);
    assert!(!hand.in_sight(&machine.session, 60).await, "it ended hidden since the address was made");
    assert!(hand.in_sight(&machine.session, 20).await, "the address was made after");
    // An age that no clock can go back by is as far back as can be told.
    assert!(!hand.in_sight(&machine.session, u64::MAX).await);
}

// ---- the hand: where a file may land, and the taking of one ----

/// What the main computer orders when a file is to be taken: the landing's answer handed back.
fn take_spec(session: &str, landed: &Landed, name: &str, age_s: u64) -> tenawa_link::TakeSpec {
    tenawa_link::TakeSpec {
        transfer: "transfer".to_string(),
        session: session.to_string(),
        folder: landed.folder.clone(),
        mark: landed.mark.clone(),
        name: name.to_string(),
        declared: None,
        age_s,
        left: Duration::from_secs(300),
    }
}

/// The folder a landing names for the session of `machine`: the real path of its start folder and `tenawa-received`.
fn received_in(machine: &Machine) -> PathBuf {
    std::fs::canonicalize(&machine.work).unwrap().join("tenawa-received")
}

/// The names in a folder, sorted (a folder that is not there has none).
fn names_of(folder: &Path) -> Vec<String> {
    let mut names: Vec<String> = std::fs::read_dir(folder)
        .map(|entries| {
            entries.map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned()).collect()
        })
        .unwrap_or_default();
    names.sort();
    names
}

fn mode_of(path: &Path) -> u32 {
    use std::os::unix::fs::PermissionsExt;
    std::fs::metadata(path).unwrap().permissions().mode() & 0o777
}

#[tokio::test]
async fn the_hand_says_where_a_file_may_land_and_makes_nothing() {
    let machine = Machine::new("hand-lands");
    let hand = machine.hand();
    let landed = hand.landing(&bot(), &machine.session).await.unwrap();
    assert_eq!(landed.folder, received_in(&machine).to_str().unwrap());
    // The mark is the folder's real path and this computer's own moment: two values.
    assert_eq!(landed.mark.as_object().unwrap().len(), 2, "{}", landed.mark);
    assert_eq!(landed.mark["looked_at"], "2026-03-01T10:00:00.000000000Z");
    assert!(!machine.work.join("tenawa-received").exists(), "nothing was made");
    // A folder that is there already is the same answer, and its mode is left alone.
    std::fs::create_dir(machine.work.join("tenawa-received")).unwrap();
    assert_eq!(hand.landing(&bot(), &machine.session).await.unwrap().folder, landed.folder);
    // The name belongs to a file: nothing can be received into it.
    std::fs::remove_dir(machine.work.join("tenawa-received")).unwrap();
    std::fs::write(machine.work.join("tenawa-received"), b"a file").unwrap();
    let refused = hand.landing(&bot(), &machine.session).await.unwrap_err();
    assert_eq!(refused.code, ErrorCode::InvalidInput, "{refused:?}");
    assert!(refused.message.contains("belongs to a link or a file"), "{refused:?}");
}

#[tokio::test]
async fn the_hand_says_nothing_of_where_a_file_may_land_in_a_session_that_is_hidden_finished_or_unknown() {
    let machine = Machine::new("hand-lands-none");
    let hand = machine.hand();
    let refused = |what: &str, told: ToolResult<Landed>| {
        let error = told.unwrap_err();
        assert_eq!(error.code, ErrorCode::NotFound, "{what}: {error:?}");
    };
    refused("unknown", hand.landing(&bot(), "t99").await);
    refused("by its name on another computer", hand.landing(&bot(), "other/t1").await);
    machine.hide();
    refused("hidden", hand.landing(&bot(), &machine.session).await);
    // An inside caller sees it, as everywhere.
    assert!(hand.landing(&Caller::joined_cli("studio"), &machine.session).await.is_ok());
    machine.store().clear_mark(Mark::Hidden, &machine.session).unwrap();
    assert!(hand.landing(&bot(), &machine.session).await.is_ok());
    machine.engine.finish(&machine.session, 0);
    refused("finished", hand.landing(&bot(), &machine.session).await);
}

#[tokio::test]
async fn a_start_folder_that_the_engine_does_not_give_as_a_full_path_is_landed_in_by_nobody() {
    // The one guard that the look and the landing share: `src/lib.rs` is there below the folder the tests run in.
    let machine = Machine::new("hand-lands-no-full-path");
    for (what, cwd) in [("empty", ""), ("relative", "src")] {
        let session = machine.engine.add_terminal(json!({"name": what, "cwd": cwd}));
        let refused = machine.hand().landing(&bot(), &session).await.unwrap_err();
        assert_eq!(refused.code, ErrorCode::EngineError, "{what}: {refused:?}");
    }
}

#[tokio::test]
async fn a_session_hidden_or_finished_while_the_engine_is_asked_for_the_landing_is_told_nothing_of() {
    for (what, hides) in [("hidden", true), ("finished", false)] {
        let meanwhile: Meanwhile = Arc::default();
        let wrapped = meanwhile.clone();
        let machine = Machine::over(&format!("hand-lands-engine-{what}"), |fake| {
            Arc::new(HappensWhileAsked { fake, meanwhile: wrapped })
        });
        let (store, engine, address) =
            (machine.store().clone(), machine.engine.clone(), machine.session.clone());
        *meanwhile.lock().unwrap() = Some(Box::new(move || {
            if hides {
                store.set_mark(Mark::Hidden, &address).unwrap();
            } else {
                engine.finish(&address, 0);
            }
        }));
        let refused = machine.hand().landing(&bot(), &machine.session).await.unwrap_err();
        assert_eq!(refused.code, ErrorCode::NotFound, "{what}: {refused:?}");
        assert!(meanwhile.lock().unwrap().is_none(), "{what}: the engine was asked while the hook was set");
    }
}

#[test]
fn a_session_hidden_or_finished_while_the_hand_looks_at_the_folder_is_told_nothing_of_it() {
    for (what, ends) in [("hidden", false), ("finished", true)] {
        runtime_with_the_pool_held().block_on(async {
            let machine = Machine::new(&format!("hand-lands-pool-{what}"));
            let release = hold_the_pool().await;
            let hand = Arc::new(machine.hand());
            let address = machine.session.clone();
            let task = tokio::spawn(async move { hand.landing(&bot(), &address).await });
            // Driven until it is parked at the hop: the pool is held, the runtime has nothing else to do.
            for _ in 0..200 {
                tokio::task::yield_now().await;
            }
            assert!(!task.is_finished(), "{what}: the hand waits for the pool");
            if ends {
                machine.engine.finish(&machine.session, 0);
            } else {
                machine.hide();
            }
            release.send(()).unwrap();
            let refused = task.await.unwrap().unwrap_err();
            assert_eq!(refused.code, ErrorCode::NotFound, "{what}: {refused:?}");
        });
    }
}

#[tokio::test]
async fn the_moment_of_a_landing_is_taken_after_the_session_was_asked_for_the_last_time() {
    let meanwhile: Meanwhile = Arc::default();
    let wrapped = meanwhile.clone();
    let machine =
        Machine::over("hand-lands-moment", |fake| Arc::new(HappensWhileAsked { fake, meanwhile: wrapped }));
    let clock = machine.clock.clone();
    *meanwhile.lock().unwrap() = Some(Box::new(move || clock.advance(Duration::from_secs(10))));
    let landed = machine.hand().landing(&bot(), &machine.session).await.unwrap();
    let moment = DateTime::parse_from_rfc3339(landed.mark["looked_at"].as_str().unwrap()).unwrap();
    assert!(
        moment >= start() + TimeDelta::seconds(10),
        "{moment}: not before the questions about the session"
    );
}

/// Write `pieces` into the taking, close it.
async fn fill(taking: &mut dyn tenawa_link::Taking, pieces: &[&[u8]]) {
    for piece in pieces {
        taking.write(piece).await.unwrap();
    }
    taking.close().await.unwrap();
}

#[tokio::test]
async fn the_hand_takes_a_file_into_a_piece_and_puts_it_under_its_name_only_when_told_to() {
    let machine = Machine::new("hand-takes");
    let hand = machine.hand();
    let landed = hand.landing(&bot(), &machine.session).await.unwrap();
    let bytes = pattern(MIB + 777);
    // The name as the sender wrote it, percent-encoded as the header holds it.
    // (The mark says where the piece goes: the text of the order is not what is used.)
    let order = tenawa_link::TakeSpec {
        folder: "/nowhere/else".to_string(),
        ..take_spec(&machine.session, &landed, "%EC%82%AC%EC%A7%84%201.jpg", 0)
    };
    let mut taking = hand.start_take(&order).await.unwrap();
    let folder = received_in(&machine);
    // The folder was made (mode 0700) and a piece in it (mode 0600); nothing is under a name.
    let piece =
        || names_of(&folder).into_iter().filter(|name| name.starts_with(".part-")).collect::<Vec<_>>();
    assert_eq!(piece().len(), 1, "{:?}", names_of(&folder));
    assert_eq!(mode_of(&folder), 0o700);
    assert_eq!(mode_of(&folder.join(&piece()[0])), 0o600);
    machine.pass(5);
    fill(&mut *taking, &[&bytes[..100_000], &bytes[100_000..]]).await;
    assert_eq!(names_of(&folder).len(), 1, "still only the piece: no name is given before it is told");
    assert_eq!(std::fs::metadata(folder.join(&piece()[0])).unwrap().len(), bytes.len() as u64);
    let saved = taking.put().await.unwrap();
    // The time of THIS computer's clock, a dash and the cleaned name; where it is and how many bytes.
    assert_eq!(saved.name, "20260301-100005-사진 1.jpg");
    assert_eq!(saved.path, folder.join(&saved.name).to_str().unwrap());
    assert_eq!(saved.bytes, bytes.len() as u64);
    assert_eq!(names_of(&folder), std::slice::from_ref(&saved.name), "the piece is gone, the file is there");
    assert!(std::fs::read(&saved.path).unwrap() == bytes, "every byte");
    assert_eq!(mode_of(Path::new(&saved.path)), 0o600);
    assert_eq!(mode_of(&folder), 0o700);
}

#[tokio::test]
async fn a_name_is_cleaned_by_the_hand_and_a_file_is_never_put_over_a_file() {
    let machine = Machine::new("hand-names");
    let hand = machine.hand();
    let landed = hand.landing(&bot(), &machine.session).await.unwrap();
    let folder = received_in(&machine);
    let take = |name: &'static str| {
        let (hand, landed, session) = (&hand, &landed, &machine.session);
        async move {
            let mut taking = hand.start_take(&take_spec(session, landed, name, 0)).await.unwrap();
            fill(&mut *taking, &[b"new"]).await;
            taking.put().await.unwrap()
        }
    };
    let saved = take("..%2F..%2FCLAUDE.md").await;
    assert!(!saved.name.contains('/') && saved.name.ends_with("....CLAUDE.md"), "{saved:?}");
    assert!(folder.join(&saved.name).is_file(), "it lies in the folder and nowhere else");
    assert!(!machine.root.join("CLAUDE.md").exists() && !machine.work.join("CLAUDE.md").exists());
    for header in ["", "%", "%zz", "%FF"] {
        let saved = take(header).await;
        assert!(saved.name.ends_with("-upload"), "{header:?}: {saved:?}");
    }
    // A file that is there under the name is not replaced: the next name is taken.
    let there = folder.join("20260301-100000-a.txt");
    std::fs::write(&there, b"old").unwrap();
    let saved = take("a.txt").await;
    assert_eq!(saved.name, "20260301-100000-2-a.txt");
    assert_eq!(std::fs::read(&there).unwrap(), b"old");
    assert_eq!(std::fs::read(folder.join(&saved.name)).unwrap(), b"new");
}

#[tokio::test]
async fn the_hand_follows_no_link_to_put_a_file_and_touches_no_file_that_it_did_not_make() {
    let machine = Machine::new("hand-links");
    let hand = machine.hand();
    let landed = hand.landing(&bot(), &machine.session).await.unwrap();
    // The folder is put in the way of a link after the landing was asked.
    let elsewhere = machine.root.join("elsewhere");
    std::fs::create_dir(&elsewhere).unwrap();
    std::os::unix::fs::symlink(&elsewhere, machine.work.join("tenawa-received")).unwrap();
    let refused = hand.start_take(&take_spec(&machine.session, &landed, "a.txt", 0)).await.err();
    assert_eq!(refused.map(|error| error.code), Some(ErrorCode::Internal));
    assert_eq!(names_of(&elsewhere), Vec::<String>::new(), "nothing was written where the link leads");
    // A piece that is there already is not used.
    std::fs::remove_file(machine.work.join("tenawa-received")).unwrap();
    std::fs::write(machine.work.join("tenawa-received"), b"a file").unwrap();
    let refused = hand.start_take(&take_spec(&machine.session, &landed, "a.txt", 0)).await.err();
    assert_eq!(refused.map(|error| error.code), Some(ErrorCode::Internal), "a file where the folder is");
    assert_eq!(std::fs::read(machine.work.join("tenawa-received")).unwrap(), b"a file");
}

#[tokio::test]
async fn the_hand_refuses_a_mark_to_take_a_file_that_it_did_not_write() {
    let machine = Machine::new("hand-take-marks");
    let hand = machine.hand();
    let landed = hand.landing(&bot(), &machine.session).await.unwrap();
    let looked = hand.look(&bot(), &machine.session, "out/chart.png").await.unwrap();
    let mut bad = vec![
        ("null", serde_json::Value::Null),
        ("empty", json!({})),
        ("a text", json!(landed.folder)),
        ("the mark of a look", looked.mark.clone()),
    ];
    let mut more = landed.mark.clone();
    more["extra"] = json!(1);
    bad.push(("one value more", more));
    for key in ["folder", "looked_at"] {
        let mut less = landed.mark.clone();
        less.as_object_mut().unwrap().remove(key);
        less["extra"] = json!(1);
        bad.push((key, less));
    }
    let mut not_hex = landed.mark.clone();
    // A path that is a full path when read the way `from_str_radix` reads `+2`: its last byte is changed.
    let text = landed.mark["folder"].as_str().unwrap();
    not_hex["folder"] = json!(format!("{}+2", &text[..text.len() - 2]));
    bad.push(("a folder that is no hexadecimal", not_hex));
    let mut odd = landed.mark.clone();
    odd["folder"] = json!("abc");
    bad.push(("a folder of an odd length", odd));
    let mut relative = landed.mark.clone();
    relative["folder"] = json!("74656e6177612d7265636569766564");
    bad.push(("a folder that is not a full path", relative));
    for (what, moment) in
        [("a moment that is no time", json!("yesterday")), ("a moment that is a number", json!(5))]
    {
        let mut no_time = landed.mark.clone();
        no_time["looked_at"] = moment;
        bad.push((what, no_time));
    }
    for (what, mark) in bad {
        let order = tenawa_link::TakeSpec { mark, ..take_spec(&machine.session, &landed, "a.txt", 0) };
        let told = hand.start_take(&order).await.err();
        assert_eq!(told.map(|error| error.code), Some(ErrorCode::InvalidInput), "{what}");
    }
    assert!(!machine.work.join("tenawa-received").exists(), "nothing was made");
    // And the mark of a landing opens no file for sending.
    let told =
        hand.open_send(&spec(&machine.session, &Looked { mark: landed.mark.clone(), ..looked }, 0)).await;
    assert_eq!(told.err().map(|error| error.code), Some(ErrorCode::InvalidInput));
}

#[tokio::test]
async fn the_hand_starts_no_piece_for_a_session_that_is_hidden_now_or_ended_hidden_since_the_address_was_made()
 {
    let machine = Machine::new("hand-take-sight");
    let hand = machine.hand();
    let landed = hand.landing(&bot(), &machine.session).await.unwrap();
    let starts = |landed: &Landed, age_s: u64| {
        let order = take_spec(&machine.session, landed, "a.txt", age_s);
        let hand = &hand;
        async move { hand.start_take(&order).await.err().map(|error| error.code) }
    };
    assert_eq!(starts(&landed, 3600).await, None, "not hidden: whatever the age");
    // Hidden now: refused, and nothing is made. (Hidden and shown again is served.)
    machine.hide();
    assert_eq!(starts(&landed, 0).await, Some(ErrorCode::NotFound), "hidden now");
    machine.store().clear_mark(Mark::Hidden, &machine.session).unwrap();
    assert_eq!(starts(&landed, 0).await, None, "hidden and shown again");
    // It ended hidden at T0, another session was made under its address at T0 + 10 s; it is T0 + 60 s.
    ended_hidden_with_its_address_taken_later(&machine);
    assert_eq!(starts(&landed, 60).await, Some(ErrorCode::NotFound), "ended hidden since it was made");
    // The landing asked again now (the other session's): an address made 20 s ago opens, one made 60 s ago does not.
    let later = hand.landing(&bot(), &machine.session).await.unwrap();
    assert_eq!(starts(&later, 20).await, None, "made after");
    assert_eq!(starts(&later, 60).await, Some(ErrorCode::NotFound), "the age is a bound too");
}

#[tokio::test]
async fn the_hand_judges_a_taking_from_the_moment_it_landed_and_not_from_the_age_alone() {
    let machine = Machine::new("hand-take-moment");
    let hand = machine.hand();
    // T0: landed. T0 + 1: the session ends hidden. Another session is made under its address at T0 + 3.
    // T0 + 4: landed again (the other session's). Now T0 + 10.
    let first = hand.landing(&bot(), &machine.session).await.unwrap();
    machine.pass(1);
    machine.end_hidden();
    let taken = machine.context.now() + TimeDelta::seconds(2);
    assert!(machine.store().note_address_taken(&machine.session, taken).unwrap());
    machine.pass(3);
    let second = hand.landing(&bot(), &machine.session).await.unwrap();
    machine.pass(6);
    // The address is told to be five seconds old: counted back from now alone it would be made at T0 + 5.
    let told = hand.start_take(&take_spec(&machine.session, &first, "a.txt", 5)).await.err();
    assert_eq!(told.map(|error| error.code), Some(ErrorCode::NotFound), "landed before it ended hidden");
    assert!(hand.start_take(&take_spec(&machine.session, &second, "a.txt", 5)).await.is_ok(), "landed after");
}

#[tokio::test]
async fn a_file_is_not_put_under_a_name_when_its_session_went_out_of_sight_since_it_was_taken() {
    let machine = Machine::new("hand-put-sight");
    let hand = machine.hand();
    let landed = hand.landing(&bot(), &machine.session).await.unwrap();
    let folder = received_in(&machine);
    // Hidden between the close and the name: refused, and no file is under a name.
    let mut taking = hand.start_take(&take_spec(&machine.session, &landed, "a.txt", 0)).await.unwrap();
    fill(&mut *taking, &[b"bytes"]).await;
    machine.hide();
    let refused = taking.put().await.unwrap_err();
    assert_eq!(refused.code, ErrorCode::NotFound, "{refused:?}");
    for _ in 0..200 {
        if names_of(&folder).is_empty() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    assert_eq!(names_of(&folder), Vec::<String>::new(), "no file, and the piece is gone");
    // Hidden and shown again before the name: served.
    machine.store().clear_mark(Mark::Hidden, &machine.session).unwrap();
    let mut taking = hand.start_take(&take_spec(&machine.session, &landed, "a.txt", 0)).await.unwrap();
    fill(&mut *taking, &[b"bytes"]).await;
    machine.hide();
    machine.store().clear_mark(Mark::Hidden, &machine.session).unwrap();
    assert!(taking.put().await.is_ok());
    // Ended hidden since the address was made: the sight is judged by the landing's moment and the age.
    let mut taking = hand.start_take(&take_spec(&machine.session, &landed, "a.txt", 0)).await.unwrap();
    fill(&mut *taking, &[b"bytes"]).await;
    machine.end_hidden();
    let refused = taking.put().await.unwrap_err();
    assert_eq!(refused.code, ErrorCode::NotFound, "ended hidden: {refused:?}");
}

#[tokio::test]
async fn a_file_is_not_put_under_a_name_when_its_session_ended_hidden_while_the_file_came_and_its_address_was_taken_again()
 {
    let machine = Machine::new("hand-put-moment");
    let hand = machine.hand();
    let folder = received_in(&machine);
    let pieces = || names_of(&folder).into_iter().filter(|name| name.starts_with(".part-")).count();
    // T0: landed (the mark holds this moment). T0 + 5: the taking starts for an address told to be five seconds old.
    let landed = hand.landing(&bot(), &machine.session).await.unwrap();
    machine.pass(5);
    let mut taker = hand.taking(&take_spec(&machine.session, &landed, "a.txt", 5)).await.unwrap();
    fill(&mut taker, &[b"bytes"]).await;
    assert_eq!(pieces(), 1);
    // T0 + 6: the session ends hidden; another session (not hidden) is made under its address at T0 + 8. The file
    // is put at T0 + 66: counted back from there by the age the address was made at T0 + 61, after the other
    // session took the address; from the moment of the landing it was the old session's.
    machine.pass(1);
    machine.end_hidden();
    let taken = machine.context.now() + TimeDelta::seconds(2);
    assert!(machine.store().note_address_taken(&machine.session, taken).unwrap());
    machine.pass(60);
    let refused = taker.put_now().unwrap_err();
    assert_eq!(refused.code, ErrorCode::NotFound, "{refused:?}");
    assert_eq!(pieces(), 0, "the piece was removed");
    assert_eq!(names_of(&folder), Vec::<String>::new(), "no file is in the folder");
    // The other session's own landing, taken now, is served.
    let later = hand.landing(&bot(), &machine.session).await.unwrap();
    let mut taker = hand.taking(&take_spec(&machine.session, &later, "a.txt", 0)).await.unwrap();
    fill(&mut taker, &[b"bytes"]).await;
    assert!(taker.put_now().is_ok(), "the session that is in sight now");
}

#[tokio::test]
async fn a_piece_is_removed_by_the_hand_itself_on_every_error_of_put_and_when_it_is_told_to() {
    let machine = Machine::new("hand-put-errors");
    let hand = machine.hand();
    let landed = hand.landing(&bot(), &machine.session).await.unwrap();
    let folder = received_in(&machine);
    let pieces = || names_of(&folder).into_iter().filter(|name| name.starts_with(".part-")).count();
    // (The taker is kept: a piece that is dropped is removed too, a moment later, by its own drop.
    // What is seen here is what the hand did before that.)
    // 1. Out of sight at the name.
    let mut taker = hand.taking(&take_spec(&machine.session, &landed, "a.txt", 0)).await.unwrap();
    fill(&mut taker, &[b"bytes"]).await;
    assert_eq!(pieces(), 1);
    machine.hide();
    assert_eq!(taker.put_now().unwrap_err().code, ErrorCode::NotFound);
    assert_eq!(pieces(), 0, "the refusal removed the piece");
    machine.store().clear_mark(Mark::Hidden, &machine.session).unwrap();
    // 2. No name can be had: every name the file could be given is taken.
    let mut taker = hand.taking(&take_spec(&machine.session, &landed, "a.txt", 0)).await.unwrap();
    fill(&mut taker, &[b"bytes"]).await;
    for number in 1..=MAX_SAME_NAME {
        let name = if number == 1 {
            "20260301-100000-a.txt".to_string()
        } else {
            format!("20260301-100000-{number}-a.txt")
        };
        std::fs::write(folder.join(name), b"there").unwrap();
    }
    assert_eq!(pieces(), 1);
    assert_eq!(taker.put_now().unwrap_err().code, ErrorCode::Internal);
    assert_eq!(pieces(), 0, "the failure removed the piece");
    assert_eq!(names_of(&folder).len(), MAX_SAME_NAME, "and nothing else was touched");
    // 3. Told to remove it.
    let mut taking = hand.start_take(&take_spec(&machine.session, &landed, "b.txt", 0)).await.unwrap();
    fill(&mut *taking, &[b"bytes"]).await;
    assert_eq!(pieces(), 1);
    taking.remove().await;
    for _ in 0..200 {
        if pieces() == 0 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    assert_eq!(pieces(), 0, "removed");
}

/// Drive a task until it is parked at a hop to the blocking pool, which the test holds.
async fn parked(task: &tokio::task::JoinHandle<impl Sized>) {
    for _ in 0..200 {
        tokio::task::yield_now().await;
    }
    assert!(!task.is_finished(), "the hand waits for the pool");
}

#[test]
fn the_hand_makes_the_piece_names_the_file_and_removes_it_in_the_blocking_pool() {
    runtime_with_the_pool_held().block_on(async {
        let machine = Machine::new("hand-take-pool");
        let hand = Arc::new(machine.hand());
        let landed = hand.landing(&bot(), &machine.session).await.unwrap();
        let order = take_spec(&machine.session, &landed, "a.txt", 0);
        // The piece is made in the pool.
        let release = hold_the_pool().await;
        let (starting, ordered) = (hand.clone(), order.clone());
        let task = tokio::spawn(async move { starting.start_take(&ordered).await.map(|_| ()) });
        parked(&task).await;
        assert!(!machine.work.join("tenawa-received").exists(), "nothing was made before the pool was free");
        release.send(()).unwrap();
        task.await.unwrap().unwrap();

        // The file is put under its name in the pool.
        let mut taking = hand.start_take(&order).await.unwrap();
        fill(&mut *taking, &[b"bytes"]).await;
        let release = hold_the_pool().await;
        let task = tokio::spawn(async move { taking.put().await });
        parked(&task).await;
        release.send(()).unwrap();
        assert!(task.await.unwrap().is_ok());

        // The piece is removed in the pool.
        let mut taking = hand.start_take(&order).await.unwrap();
        fill(&mut *taking, &[b"bytes"]).await;
        let release = hold_the_pool().await;
        let task = tokio::spawn(async move { taking.remove().await });
        parked(&task).await;
        release.send(()).unwrap();
        task.await.unwrap();

        // The written file is closed in the pool (once what was written has gone to the disk).
        let mut taking = hand.start_take(&order).await.unwrap();
        taking.write(b"bytes").await.unwrap();
        let folder = received_in(&machine);
        for _ in 0..2000 {
            let written = names_of(&folder).iter().any(|name| {
                name.starts_with(".part-") && std::fs::metadata(folder.join(name)).is_ok_and(|m| m.len() == 5)
            });
            if written {
                break;
            }
            tokio::task::yield_now().await;
            std::thread::sleep(Duration::from_millis(1));
        }
        let release = hold_the_pool().await;
        let task = tokio::spawn(async move { taking.close().await.map(|()| taking) });
        parked(&task).await;
        release.send(()).unwrap();
        task.await.unwrap().unwrap();
    });
}

#[tokio::test]
async fn a_taking_that_is_dropped_leaves_no_piece_and_writes_nothing_after_it_is_closed() {
    let machine = Machine::new("hand-take-dropped");
    let hand = machine.hand();
    let landed = hand.landing(&bot(), &machine.session).await.unwrap();
    let folder = received_in(&machine);
    let mut taking = hand.start_take(&take_spec(&machine.session, &landed, "a.txt", 0)).await.unwrap();
    taking.write(b"half").await.unwrap();
    taking.close().await.unwrap();
    assert!(taking.write(b"more").await.is_err(), "nothing is written after the close");
    drop(taking);
    for _ in 0..200 {
        if names_of(&folder).is_empty() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    assert_eq!(names_of(&folder), Vec::<String>::new());
}

// ---- the line: a joined computer and the main one, in memory ----

/// What carries a joined computer's messages and streams to the hub of the main
/// computer: no network. It can be cut, it can leave out what the computer
/// says it can do, it can lose the answers of the computer, it can refuse the
/// streams; and it keeps everything that crossed.
struct Wire {
    hub: Hub,
    cut: tokio::sync::watch::Sender<bool>,
    no_word: AtomicBool,
    lose_answers: AtomicBool,
    no_streams: AtomicBool,
    carried: std::sync::Mutex<Vec<Value>>,
    answered: std::sync::Mutex<Vec<Value>>,
    streams: std::sync::Mutex<Vec<String>>,
}

impl Wire {
    fn new(hub: &Hub) -> Arc<Wire> {
        Arc::new(Wire {
            hub: hub.clone(),
            cut: tokio::sync::watch::Sender::new(false),
            no_word: AtomicBool::new(false),
            lose_answers: AtomicBool::new(false),
            no_streams: AtomicBool::new(false),
            carried: std::sync::Mutex::default(),
            answered: std::sync::Mutex::default(),
            streams: std::sync::Mutex::default(),
        })
    }

    fn cut(&self, cut: bool) {
        self.cut.send_replace(cut);
    }

    async fn until_cut(&self) {
        let mut cut = self.cut.subscribe();
        let _ = cut.wait_for(|cut| *cut).await;
    }

    /// Every order the hub handed out, in every answer it gave.
    fn orders_handed(&self) -> Vec<Value> {
        let answered = self.answered.lock().unwrap();
        answered
            .iter()
            .filter_map(|answer| answer["reply"]["orders"].as_array())
            .flatten()
            .map(|envelope| envelope["order"].clone())
            .collect()
    }

    /// The kinds of the orders about files that the hub handed out.
    fn file_orders(&self) -> Vec<String> {
        let kinds =
            self.orders_handed().into_iter().filter_map(|order| order["kind"].as_str().map(str::to_string));
        kinds.filter(|kind| kind.starts_with("file_")).collect()
    }

    /// Everything that crossed, as one text: the messages up, the answers down
    /// and what was dialled for streams.
    fn everything(&self) -> String {
        let (up, down, streams) =
            (self.carried.lock().unwrap(), self.answered.lock().unwrap(), self.streams.lock().unwrap());
        format!("{up:?} {down:?} {streams:?}")
    }
}

impl Transport for Wire {
    fn carry(&self, packet: Packet, limit: Duration) -> BoxFuture<'_, Result<Value, TransportError>> {
        Box::pin(async move {
            if *self.cut.borrow() {
                return Err(TransportError::Unreachable);
            }
            let mut packet = packet;
            let kind = packet.body["kind"].as_str().unwrap_or_default().to_string();
            if self.no_word.load(Ordering::SeqCst)
                && kind == "wait"
                && let Some(said) = packet.body.as_object_mut()
            {
                said.remove("can");
            }
            if self.lose_answers.load(Ordering::SeqCst) && kind == "answer" {
                return Err(TransportError::Silent);
            }
            self.carried.lock().unwrap().push(packet.body.clone());
            tokio::select! {
                answer = self.hub.receive(packet) => {
                    if *self.cut.borrow() {
                        return Err(TransportError::Cut);
                    }
                    self.answered.lock().unwrap().push(answer.clone());
                    Ok(answer)
                }
                () = tokio::time::sleep(limit) => Err(TransportError::Silent),
                () = self.until_cut() => Err(TransportError::Cut),
            }
        })
    }

    /// What the route does with a stream that goes up: the body of the request
    /// is put into the sink that the entrance gave.
    fn send_stream<'a>(
        &'a self,
        key: &'a Secret,
        transfer: &'a str,
        mut body: Pieces,
        limit: Duration,
    ) -> BoxFuture<'a, Result<(), TransportError>> {
        Box::pin(async move {
            if *self.cut.borrow() {
                return Err(TransportError::Unreachable);
            }
            self.streams.lock().unwrap().push(format!("up {transfer}"));
            let refused = |status: u16| TransportError::Broken(format!("HTTP status {status}"));
            if self.no_streams.load(Ordering::SeqCst) {
                return Err(refused(404));
            }
            let seat = self.hub.open_stream(Some(key.clone()), transfer).await.map_err(|_| refused(404))?;
            let Seat::Receive { mut sink, until } = seat else { return Err(refused(409)) };
            let pumping = async {
                while let Some(piece) = body.next().await {
                    let Ok(piece) = piece else {
                        sink.fail(std::io::Error::other("the stream broke"));
                        return Err(TransportError::Cut);
                    };
                    if sink.send(piece).await.is_err() {
                        return Err(refused(410));
                    }
                }
                sink.finish();
                Ok(())
            };
            tokio::select! {
                done = pumping => done,
                () = tokio::time::sleep(limit) => Err(TransportError::Silent),
                () = tokio::time::sleep_until(until) => Err(refused(408)),
                () = self.until_cut() => Err(TransportError::Cut),
            }
        })
    }

    /// What the route does with a stream that comes down: the pieces that the entrance gave are
    /// the answer's body (they end when the main computer ends the stream, and break when it is
    /// cut).
    fn take_stream<'a>(
        &'a self,
        key: &'a Secret,
        transfer: &'a str,
        _limit: Duration,
    ) -> BoxFuture<'a, Result<Pieces, TransportError>> {
        Box::pin(async move {
            if *self.cut.borrow() {
                return Err(TransportError::Unreachable);
            }
            self.streams.lock().unwrap().push(format!("down {transfer}"));
            let refused = |status: u16| TransportError::Broken(format!("HTTP status {status}"));
            if self.no_streams.load(Ordering::SeqCst) {
                return Err(refused(404));
            }
            let seat = self.hub.open_stream(Some(key.clone()), transfer).await.map_err(|_| refused(404))?;
            let Seat::Give { pieces, .. } = seat else { return Err(refused(409)) };
            Ok(pieces)
        })
    }
}

fn stopper() -> (tokio::sync::oneshot::Sender<()>, impl Future<Output = ()>) {
    let (stop, stopped) = tokio::sync::oneshot::channel::<()>();
    (stop, async move {
        let _ = stopped.await;
    })
}

/// The main computer, a joined computer `mb` with its own real parts (engine,
/// store, clock, hand, line), and the line between them. Dropping it stops
/// what runs.
struct Line {
    bench: Bench,
    hub: Hub,
    wire: Arc<Wire>,
    machine: Machine,
    /// The id of the member connection that is `mb`.
    member: String,
    maker: String,
    _stops: Vec<tokio::sync::oneshot::Sender<()>>,
}

async fn line(name: &str) -> Line {
    line_over(name, |hand| hand).await
}

/// [`line`] where the hand of the joined computer is the one that `wrap` makes
/// of the real one.
async fn line_over(name: &str, wrap: impl FnOnce(Arc<FileHand>) -> Arc<dyn Hand>) -> Line {
    let (bench, hub) = bench_with_hub(name, OUTSIDE);
    let store = bench.remote.store();
    let (member, key) = store
        .create_connection(tenawa_store::NewConnection::Member { host: "mb".to_string() }, bench.remote.now())
        .unwrap();
    let maker = store
        .create_connection(
            tenawa_store::NewConnection::Key { name: "maker".to_string(), level: Level::Full },
            bench.remote.now(),
        )
        .unwrap()
        .0
        .id;
    let machine = Machine::new(name);
    let wire = Wire::new(&hub);
    let terminal = Arc::new(tenawa_alerts::EngineTerminalSender::new(machine.engine.clone(), "mb"));
    let link = MemberLink::new(
        machine.context.this_computer().clone(),
        wire.clone(),
        key.clone(),
        terminal,
        Timing::default(),
    );
    let context = machine.context.clone().with_computers(Arc::new(MemberComputers::new(link.clone())));
    link.set_hand(Some(wrap(Arc::new(FileHand::new(context)))));
    let (stop_link, link_stopped) = stopper();
    tokio::spawn(link.clone().run(link_stopped));
    let (stop_hub, hub_stopped) = stopper();
    tokio::spawn(hub.clone().run(hub_stopped));
    let line =
        Line { bench, hub, wire, machine, member: member.id, maker, _stops: vec![stop_link, stop_hub] };
    line.until(FileCarry::Yes).await;
    line
}

impl Line {
    /// The session as the main computer names it.
    fn id(&self) -> String {
        format!("mb/{}", self.machine.session)
    }

    fn caller(&self) -> Caller {
        Caller::connection("bot", Level::Full).with_connection_id(self.maker.as_str())
    }

    /// `file_link download` of `path` of the session.
    async fn make(&self, path: &str) -> ToolResult {
        let input = json!({"action": "download", "id": self.id(), "path": path});
        self.bench.remote.dispatcher().call(&self.caller(), "file_link", input).await
    }

    /// A link made for `path`: its ticket.
    async fn made(&self, path: &str) -> String {
        let told = self.make(path).await.unwrap();
        told["url"].as_str().unwrap().rsplit('=').next().unwrap().to_string()
    }

    async fn page(&self, ticket: &str) -> Served {
        let (remote, settings) = (&self.bench.remote, self.bench.settings());
        page(remote, &settings, &addresses(&self.bench), Some(ticket)).await
    }

    async fn press(&self, ticket: &str) -> Served {
        press(&self.bench.remote, &self.bench.settings(), Some(ticket)).await
    }

    fn state(&self, ticket: &str) -> Option<State> {
        self.bench.remote.files().state_of(ticket)
    }

    /// `file_link upload` for the session.
    async fn make_upload(&self) -> ToolResult {
        let input = json!({"action": "upload", "id": self.id()});
        self.bench.remote.dispatcher().call(&self.caller(), "file_link", input).await
    }

    /// An upload link made: `(its ticket, its request)`.
    async fn made_upload(&self) -> (String, String) {
        let told = self.make_upload().await.unwrap();
        let ticket = told["url"].as_str().unwrap().rsplit('=').next().unwrap().to_string();
        (ticket, told["request"].as_str().unwrap().to_string())
    }

    /// `GET` of an address (a far download's page or a far upload's).
    async fn get(&self, ticket: &str) -> Served {
        let (remote, settings) = (&self.bench.remote, self.bench.settings());
        get(remote, &settings, &addresses(&self.bench), Some(ticket)).await
    }

    /// The button of an upload pressed on its own task: the body is `body`, the header `x-file-name` is `name`.
    fn puts(&self, ticket: &str, name: Option<&str>, body: Fed) -> tokio::task::JoinHandle<Served> {
        let (remote, settings) = (self.bench.remote.clone(), self.bench.settings());
        let (ticket, name) = (ticket.to_string(), name.map(str::to_string));
        tokio::spawn(async move {
            crate::remote::files::put(&remote, &settings, Some(&ticket), name.as_deref(), body).await
        })
    }

    /// A whole file put through the button, answered.
    async fn put_whole(&self, ticket: &str, name: &str, bytes: &[u8]) -> Served {
        finished(self.puts(ticket, Some(name), whole(bytes))).await
    }

    /// `file_link status` of `request`.
    async fn status(&self, request: &str) -> ToolResult {
        let input = json!({"action": "status", "request": request});
        self.bench.remote.dispatcher().call(&self.caller(), "file_link", input).await
    }

    /// The folder the joined computer receives into.
    fn received(&self) -> PathBuf {
        received_in(&self.machine)
    }

    /// Time passes on every computer and on the line.
    async fn passes(&self, seconds: u64) {
        self.bench.pass(seconds);
        self.machine.pass(i64::try_from(seconds).unwrap());
        tokio::time::advance(Duration::from_secs(seconds)).await;
        settle().await;
    }

    /// Until the main computer knows the state of the joined computer that it
    /// is to be; time passes for as long as that takes (at most a minute).
    async fn until(&self, carry: FileCarry) {
        for _ in 0..600 {
            if self.hub.can_carry_files("mb") == carry {
                return;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        panic!("the computer is {:?}, not {carry:?}", self.hub.can_carry_files("mb"));
    }
}

/// What a button answered, within a bound that only a request that hangs passes: with the clock stopped an idle
/// test runs it on, so a request that waits for something that never comes fails the test at once instead of
/// hanging it. (The bound is above the 310 seconds that a lost answer is waited for.)
async fn finished(task: tokio::task::JoinHandle<Served>) -> Served {
    tokio::time::timeout(Duration::from_secs(400), task)
        .await
        .unwrap_or_else(|_| panic!("the request was never answered"))
        .unwrap()
}

/// A body of a request that holds `bytes` and declares their number, sent in pieces.
fn whole(bytes: &[u8]) -> Fed {
    let (sender, body) = fed(Some(bytes.len() as u64));
    for piece in bytes.chunks(256 * 1024) {
        sender.send(Ok(Bytes::copy_from_slice(piece))).unwrap();
    }
    body
}

/// The bytes of the answer to the button, as a person's browser takes them.
async fn bytes_of(served: Served) -> (String, Vec<u8>) {
    match served {
        Served::FarFile(download) => {
            let name = download.name.clone();
            (name, download.body.collect().await.unwrap().to_bytes().to_vec())
        }
        other => panic!("no file: {}", plainly_page(&other)),
    }
}

/// A page that opens nothing, as a person is told it.
fn gone_page(bench: &Bench) -> (u16, String) {
    (404, page::link_gone(Lang::of(&bench.settings())))
}

/// The link of an address, as the memory keeps it.
fn kept(line: &Line, ticket: &str) -> Option<Found> {
    line.bench.remote.files().peek(&secret::form_of(ticket), line.bench.remote.now())
}

#[tokio::test(start_paused = true)]
async fn a_link_for_a_file_of_a_session_on_a_joined_computer_holds_what_the_computer_said_and_no_path() {
    let line = line("far-making").await;
    let told = line.make("out/chart.png").await.unwrap();
    let ticket = told["url"].as_str().unwrap().rsplit('=').next().unwrap().to_string();
    assert_eq!(told["url"], format!("https://tenawa.test/file?ticket={ticket}"), "{told}");
    assert_eq!(told["name"], "chart.png");
    assert_eq!(told["bytes"], 120 * 1024);
    assert_eq!(told["expires_at"], rfc3339(line.bench.remote.now() + TimeDelta::seconds(life())));
    assert_eq!(told.as_object().unwrap().len(), 4, "{told}");
    assert_eq!(line.state(&ticket), Some(State::Waiting));
    // What the memory keeps is a far file, which holds the computer's name, the
    // session's address there and what the computer answered; no path of this disk.
    let found = kept(&line, &ticket).unwrap();
    assert_eq!(found.session, line.machine.session);
    let LinkKind::Far(far) = found.kind else { panic!("not a far link: {:?}", found.kind) };
    assert_eq!((far.host(), far.name(), far.size()), ("mb", "chart.png", 120 * 1024));
    // The one look was asked of the computer, for the caller as it leaves this one.
    let orders = line.wire.orders_handed();
    let looks: Vec<&Value> = orders.iter().filter(|order| order["kind"] == "file_look").collect();
    assert_eq!(looks.len(), 1, "{orders:?}");
    assert_eq!(looks[0]["session"], json!(line.machine.session));
    assert_eq!(looks[0]["path"], "out/chart.png");
    assert_eq!(looks[0]["caller"]["name"], "bot");
    assert_eq!(looks[0]["caller"]["level"], "full");
    assert_eq!(line.wire.file_orders(), ["file_look"], "nothing else was asked about a file");
    // It counts as any link does: one more alive.
    assert_eq!(line.bench.remote.files().alive(line.bench.remote.now()), 1);
}

#[tokio::test(start_paused = true)]
async fn a_file_of_a_session_on_a_joined_computer_is_downloaded_once_with_every_byte() {
    let line = line("far-download").await;
    let ticket = line.made("out/chart.png").await;
    // The page: name and size, and nothing is used up (as often as asked).
    for _ in 0..2 {
        let (status, html) = page_of(&line.page(&ticket).await);
        assert_eq!(status, 200);
        assert!(html.contains("chart.png") && html.contains("120.0 KiB"), "{html}");
        assert!(html.contains(&format!("action=\"https://tenawa.test/file?ticket={ticket}\"")), "{html}");
    }
    assert_eq!(line.state(&ticket), Some(State::Waiting));
    // The button: the file as a stream, with its name and its size.
    let served = line.press(&ticket).await;
    let Served::FarFile(download) = served else { panic!("no file: {}", plainly_page(&served)) };
    assert_eq!((download.name.as_str(), download.size), ("chart.png", 120 * 1024));
    assert_eq!(line.state(&ticket), Some(State::Claimed));
    let bytes = download.body.collect().await.unwrap().to_bytes();
    assert!(bytes == vec![7u8; 120 * 1024], "every byte");
    settle().await;
    assert_eq!(line.state(&ticket), Some(State::Done));
    assert_eq!(line.hub.open_transfers(), 0, "the hub holds nothing of it");
    assert_eq!(
        line.bench.log().matches("file transfer ended: download, 122880 bytes").count(),
        1,
        "{}",
        line.bench.log()
    );
    assert_eq!(line.wire.file_orders(), ["file_look", "file_send"]);
    // Once: the next button is the page of an address that opens nothing.
    assert_eq!(page_of(&line.press(&ticket).await), gone_page(&line.bench));
    assert_eq!(page_of(&line.page(&ticket).await), gone_page(&line.bench));
}

#[tokio::test(start_paused = true)]
async fn a_file_of_five_mebibytes_comes_whole_from_the_session_of_a_joined_computer() {
    let line = line("far-five-mebibytes").await;
    let bytes = pattern(5 * MIB);
    std::fs::write(line.machine.work.join("out/big.bin"), &bytes).unwrap();
    let ticket = line.made("out/big.bin").await;
    let (name, got) = bytes_of(line.press(&ticket).await).await;
    assert_eq!(name, "big.bin");
    assert!(got == bytes, "every byte of five mebibytes, in order");
    settle().await;
    assert_eq!(line.state(&ticket), Some(State::Done));
}

#[tokio::test(start_paused = true)]
async fn a_name_is_cleaned_for_the_browser_as_the_name_of_a_file_of_this_computer_is() {
    let line = line("far-name").await;
    let name = "a\u{202e}b.txt";
    std::fs::write(line.machine.work.join("out").join(name), b"x").unwrap();
    let ticket = line.made(&format!("out/{name}")).await;
    let (sent, _) = bytes_of(line.press(&ticket).await).await;
    assert_eq!(sent, "ab.txt", "the mark that turns a name around is not sent");
    assert_eq!(sent, cleaned_download_name(name));
}

#[tokio::test(start_paused = true)]
async fn a_view_connection_makes_no_link_for_a_file_of_a_session_on_a_joined_computer() {
    let line = line("far-view").await;
    let input = json!({"action": "download", "id": line.id(), "path": "out/chart.png"});
    let viewer = Caller::connection("viewer", Level::View).with_connection_id(line.maker.as_str());
    let refused = line.bench.remote.dispatcher().call(&viewer, "file_link", input).await.unwrap_err();
    assert_eq!(refused.code, ErrorCode::ForbiddenLevel, "{refused:?}");
    assert_eq!(line.wire.file_orders(), Vec::<String>::new());
}

#[tokio::test(start_paused = true)]
async fn what_the_computer_refuses_to_the_look_is_the_refusal_of_the_tool() {
    let line = line("far-refused").await;
    let outside = line.machine.root.join("outside.txt");
    std::fs::write(&outside, b"not in the folder").unwrap();
    let refused = line.make(outside.to_str().unwrap()).await.unwrap_err();
    assert_eq!(
        (refused.code, refused.message.contains("outside the folder")),
        (ErrorCode::InvalidInput, true),
        "{refused:?}"
    );
    let refused = line.make("out/nothing.png").await.unwrap_err();
    assert_eq!(refused.code, ErrorCode::InvalidInput, "{refused:?}");
    // The session hidden there is none, as it is for a session of this computer.
    line.machine.hide();
    let refused = line.make("out/chart.png").await.unwrap_err();
    assert_eq!(refused.code, ErrorCode::NotFound, "{refused:?}");
    assert_eq!(line.bench.remote.files().kept(), 0);
}

// ---- the page of a link: what the computer says (G14) ----

/// The page of the link, with the count of what opens nothing one short of its
/// bound: the answer is the page of an address that opens nothing and it is
/// counted like one (the next is told to wait), and nothing was used up.
async fn counted_as_wrong_by_the_page(line: &Line, ticket: &str) {
    fill_the_count(&line.bench, WRONG_TICKETS_PER_MINUTE - 1);
    assert_eq!(page_of(&line.page(ticket).await), gone_page(&line.bench), "the last that is answered");
    assert!(matches!(line.page(ticket).await, Served::Wait { .. }), "the first was counted");
    assert_eq!(line.state(ticket), Some(State::Waiting), "nothing was used up");
}

#[tokio::test(start_paused = true)]
async fn the_page_of_a_link_of_a_computer_that_cannot_be_reached_is_the_page_of_an_address_that_opens_nothing()
 {
    let line = line("far-page-out-of-reach").await;
    let ticket = line.made("out/chart.png").await;
    line.wire.cut(true);
    line.until(FileCarry::OutOfReach).await;
    counted_as_wrong_by_the_page(&line, &ticket).await;
    // Joined again: the same address opens.
    line.wire.cut(false);
    line.until(FileCarry::Yes).await;
    line.passes(61).await;
    let (status, html) = page_of(&line.page(&ticket).await);
    assert_eq!(status, 200, "{html}");
    assert!(html.contains("chart.png"), "{html}");
}

#[tokio::test(start_paused = true)]
async fn the_page_of_a_link_of_a_computer_that_does_not_say_what_the_session_is_is_the_page_of_an_address_that_opens_nothing()
 {
    let line = line("far-page-no-answer").await;
    let ticket = line.made("out/chart.png").await;
    // It carries files, and does not answer when asked whether the session is hidden.
    line.wire.lose_answers.store(true, Ordering::SeqCst);
    assert_eq!(line.hub.can_carry_files("mb"), FileCarry::Yes);
    counted_as_wrong_by_the_page(&line, &ticket).await;
    line.wire.lose_answers.store(false, Ordering::SeqCst);
    line.passes(61).await;
    assert_eq!(page_of(&line.page(&ticket).await).0, 200, "answering again, it opens");
}

#[tokio::test(start_paused = true)]
async fn the_page_of_a_link_of_a_session_hidden_on_its_computer_is_the_page_of_an_address_that_opens_nothing()
{
    let line = line("far-page-hidden").await;
    let ticket = line.made("out/chart.png").await;
    line.machine.hide();
    counted_as_wrong_by_the_page(&line, &ticket).await;
    // Not hidden any more, it opens (the page uses nothing up).
    line.machine.store().clear_mark(Mark::Hidden, &line.machine.session).unwrap();
    line.passes(61).await;
    assert_eq!(page_of(&line.page(&ticket).await).0, 200);
}

#[tokio::test(start_paused = true)]
async fn the_page_of_a_link_of_a_session_that_ended_hidden_since_the_link_was_made_is_the_page_of_an_address_that_opens_nothing()
 {
    let line = line("far-page-ended-hidden").await;
    let ticket = line.made("out/chart.png").await;
    line.passes(5).await;
    line.machine.end_hidden();
    // Another session was made under its address ten seconds later, and it is a minute since: what
    // the entry covers is what was made up to then, and the link was made before.
    let taken = line.machine.context.now() + TimeDelta::seconds(10);
    assert!(line.machine.store().note_address_taken(&line.machine.session, taken).unwrap());
    line.passes(60).await;
    counted_as_wrong_by_the_page(&line, &ticket).await;
}

#[tokio::test(start_paused = true)]
async fn the_page_of_a_link_of_a_computer_that_does_not_say_that_it_carries_files_is_the_page_of_an_address_that_opens_nothing()
 {
    let line = line("far-page-no-word").await;
    let ticket = line.made("out/chart.png").await;
    // It still answers what is asked of it (the session is not hidden there), but it does not
    // say that it can carry a file.
    line.wire.no_word.store(true, Ordering::SeqCst);
    line.until(FileCarry::NoWord).await;
    counted_as_wrong_by_the_page(&line, &ticket).await;
    line.wire.no_word.store(false, Ordering::SeqCst);
    line.until(FileCarry::Yes).await;
    line.passes(61).await;
    assert_eq!(page_of(&line.page(&ticket).await).0, 200, "saying it again, it opens");
}

// ---- the button: the state of the computer before the claim (G13) ----

/// A main computer with a hub and one joined computer `mb` whose messages the
/// test writes (nothing answers for it), and a hand-made link for a far file.
struct Raw {
    bench: Bench,
    hub: Hub,
    key: Secret,
    /// The id of the member connection that is `mb`.
    connection: String,
    maker: String,
    _stop: tokio::sync::oneshot::Sender<()>,
}

const TICKET: &str = "0123456789abcdef0123456789abcdef";
const REQUEST: &str = "fedcba9876543210fedcba9876543210";

async fn raw(name: &str) -> Raw {
    let (bench, hub) = bench_with_hub(name, OUTSIDE);
    let store = bench.remote.store();
    let new = tenawa_store::NewConnection::Member { host: "mb".to_string() };
    let (member, key) = store.create_connection(new, bench.remote.now()).unwrap();
    let new = tenawa_store::NewConnection::Key { name: "maker".to_string(), level: Level::Full };
    let maker = store.create_connection(new, bench.remote.now()).unwrap().0.id;
    let (stop, stopped) = stopper();
    tokio::spawn(hub.clone().run(stopped));
    Raw { bench, hub, key, connection: member.id, maker, _stop: stop }
}

impl Raw {
    async fn say(&self, body: Value) -> Value {
        self.hub.receive(Packet { key: Some(self.key.clone()), body }).await
    }

    async fn hello(&self) {
        assert_eq!(self.say(json!({"kind": "hello"})).await["ok"], true);
    }

    /// The standing question; with `word` it says that the computer can carry files. The task
    /// ends with the hub's answer: at once when an order waits, else after the hub's hold.
    fn asks(&self, word: bool) -> tokio::task::JoinHandle<Value> {
        let (hub, key) = (self.hub.clone(), self.key.clone());
        tokio::spawn(async move {
            let body =
                if word { json!({"kind": "wait", "can": ["files1"]}) } else { json!({"kind": "wait"}) };
            hub.receive(Packet { key: Some(key), body }).await
        })
    }

    async fn answers(&self, order: u64, outcome: Value) {
        let said = self.say(json!({"kind": "answer", "order": order, "answer": outcome})).await;
        assert_eq!(said["ok"], true, "{said}");
    }

    /// A link for a file of the session `t1` of `mb`, as a look of it answered.
    fn link(&self, size: u64) -> String {
        let looked = Looked { name: "chart.png".to_string(), size, mark: json!({"opaque": true}) };
        let far = FarFile::new("mb", &self.connection, looked);
        let made = self.bench.remote.files().make(
            secret::form_of(TICKET),
            &self.maker,
            "t1",
            LinkKind::Far(far),
            self.bench.remote.now(),
        );
        made.unwrap();
        TICKET.to_string()
    }

    fn state(&self) -> Option<State> {
        self.bench.remote.files().state_of(TICKET)
    }

    /// A link for the folder of the session `t1` of `mb`, as the landing of that computer answered it.
    fn upload_link(&self) -> String {
        let landed =
            Landed { folder: "/somewhere/tenawa-received".to_string(), mark: json!({"opaque": true}) };
        let far = FarLanding::new("mb", &self.connection, landed);
        let made = self.bench.remote.files().make_far_upload(
            secret::form_of(TICKET),
            REQUEST.to_string(),
            &self.maker,
            "t1",
            far,
            self.bench.remote.now(),
        );
        made.unwrap();
        TICKET.to_string()
    }

    /// The button of an upload pressed on its own task, with the body `body`.
    fn puts_with(&self, body: Fed) -> tokio::task::JoinHandle<Served> {
        let (remote, settings) = (self.bench.remote.clone(), self.bench.settings());
        tokio::spawn(async move {
            crate::remote::files::put(&remote, &settings, Some(TICKET), Some("a.txt"), body).await
        })
    }

    /// The button of an upload pressed with a short file, answered.
    async fn put_whole(&self) -> Served {
        finished(self.puts_with(whole(b"hello"))).await
    }

    async fn press(&self) -> Served {
        press(&self.bench.remote, &self.bench.settings(), Some(TICKET)).await
    }

    /// The button pressed on its own task.
    fn presses(&self) -> tokio::task::JoinHandle<Served> {
        let (remote, settings) = (self.bench.remote.clone(), self.bench.settings());
        tokio::spawn(async move { press(&remote, &settings, Some(TICKET)).await })
    }

    /// Every place for a transfer is free.
    fn places_are_free(&self) -> bool {
        let slots: Vec<_> = (0..MAX_TRANSFERS).map(|_| self.bench.remote.files().slot()).collect();
        slots.iter().all(Option::is_some)
    }

    /// Whether the answer just given was counted as an address that opens nothing: the count was one short of its
    /// bound before it, so the next such answer is told to wait only when it was.
    fn counted_since(&self) -> bool {
        let lang = Lang::of(&self.bench.settings());
        matches!(wrong(&self.bench.remote, lang, self.bench.remote.now()), Served::Wait { .. })
    }
}

/// The order that the computer's standing question was answered with.
fn the_order(handed: &Value) -> Value {
    let orders = handed["reply"]["orders"].as_array().unwrap_or_else(|| panic!("no orders: {handed}"));
    assert_eq!(orders.len(), 1, "{handed}");
    json!({"id": orders[0]["id"], "order": orders[0]["order"]})
}

#[tokio::test(start_paused = true)]
async fn a_button_for_a_computer_that_is_known_not_to_carry_files_claims_nothing_and_answers_as_the_page_does()
 {
    for (state, expected) in [
        ("never joined", FileCarry::OutOfReach),
        ("out of reach", FileCarry::OutOfReach),
        ("not heard", FileCarry::NotHeard),
        ("no word", FileCarry::NoWord),
    ] {
        let raw = raw(&format!("far-button-{}", state.replace(' ', "-"))).await;
        let ticket = raw.link(10);
        match state {
            "never joined" => {}
            "out of reach" => {
                raw.hello().await;
                raw.asks(true).await.unwrap();
                tokio::time::sleep(Duration::from_secs(5)).await;
            }
            "not heard" => raw.hello().await,
            _ => {
                raw.hello().await;
                raw.asks(false).await.unwrap();
            }
        }
        assert_eq!(raw.hub.can_carry_files("mb"), expected, "{state}");
        let lang = Lang::of(&raw.bench.settings());
        fill_the_count(&raw.bench, WRONG_TICKETS_PER_MINUTE - 1);
        assert_eq!(
            page_of(&raw.press().await),
            (404, page::link_gone(lang)),
            "{state}: the last that is answered"
        );
        assert!(matches!(raw.press().await, Served::Wait { .. }), "{state}: the first was counted");
        assert_eq!(raw.state(), Some(State::Waiting), "{state}: not claimed, so the link is as it was");
        assert!(
            raw.bench.remote.files().peek(&secret::form_of(&ticket), raw.bench.remote.now()).is_some(),
            "{state}"
        );
        assert!(raw.places_are_free(), "{state}");
        assert_eq!(raw.hub.open_transfers(), 0, "{state}");
        assert!(raw.bench.log().is_empty() || !raw.bench.log().contains("file transfer ended"), "{state}");
    }
}

// ---- after the claim, whatever goes wrong ends the link (G27) ----

#[tokio::test(start_paused = true)]
async fn a_start_order_that_was_not_sent_ends_the_link_and_frees_the_place() {
    let raw = raw("far-g27-not-sent").await;
    // The computer is there for the grace after its last question, and no question of it is held.
    raw.hello().await;
    raw.asks(true).await.unwrap();
    raw.link(10);
    let lang = Lang::of(&raw.bench.settings());
    fill_the_count(&raw.bench, WRONG_TICKETS_PER_MINUTE - 1);
    let pressed = raw.presses();
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(raw.state(), Some(State::Claimed), "the order waits for the computer's next question");
    // It does not come back: the order that was never handed over fails as not sent.
    tokio::time::sleep(Duration::from_secs(5)).await;
    let served = pressed.await.unwrap();
    assert_eq!(page_of(&served), (404, page::link_gone(lang)));
    assert_eq!(raw.state(), Some(State::Failed), "the link is over and not left claimed");
    assert!(raw.places_are_free());
    assert_eq!(raw.hub.open_transfers(), 0);
    assert!(!raw.counted_since(), "uncounted: nothing is told of why");
    // Back, it is handed nothing: the order was not kept.
    raw.hello().await;
    let again = raw.asks(true).await.unwrap();
    assert_eq!(again["reply"]["orders"], json!([]), "{again}");
}

#[tokio::test(start_paused = true)]
async fn a_start_order_that_was_handed_over_and_not_answered_ends_the_link_and_frees_the_place() {
    let raw = raw("far-g27-not-answered").await;
    raw.hello().await;
    let held = raw.asks(true);
    tokio::time::sleep(Duration::from_millis(100)).await;
    raw.link(1234);
    raw.bench.pass(7);
    let lang = Lang::of(&raw.bench.settings());
    fill_the_count(&raw.bench, WRONG_TICKETS_PER_MINUTE - 1);
    let pressed = raw.presses();
    let handed = held.await.unwrap();
    // It is told the session, the answer to the look as it came, the age of the address and the size.
    let order = the_order(&handed);
    assert_eq!(order["order"]["kind"], "file_send", "{order}");
    assert_eq!(order["order"]["session"], "t1");
    assert_eq!(order["order"]["name"], "chart.png");
    assert_eq!(order["order"]["size"], 1234);
    assert_eq!(order["order"]["mark"], json!({"opaque": true}));
    assert_eq!(order["order"]["age_s"], 7, "whole seconds since the link was made, by this computer's clock");
    let number = order["order"]["transfer"].as_str().unwrap().to_string();
    assert_eq!(number.len(), 32);
    assert_ne!(number, TICKET);
    // Never answered: the order may have crossed, and the transfer fails at the time of a short question.
    let served = pressed.await.unwrap();
    assert_eq!(page_of(&served), (404, page::link_gone(lang)));
    assert_eq!(raw.state(), Some(State::Failed));
    assert!(raw.places_are_free());
    assert_eq!(raw.hub.open_transfers(), 0);
    assert!(!raw.counted_since(), "uncounted");
}

#[tokio::test(start_paused = true)]
async fn a_stream_that_does_not_come_after_the_start_order_ended_the_link_and_frees_the_place() {
    let raw = raw("far-g27-no-stream").await;
    raw.hello().await;
    let held = raw.asks(true);
    tokio::time::sleep(Duration::from_millis(100)).await;
    raw.link(10);
    let lang = Lang::of(&raw.bench.settings());
    fill_the_count(&raw.bench, WRONG_TICKETS_PER_MINUTE - 1);
    let pressed = raw.presses();
    let order = the_order(&held.await.unwrap());
    raw.answers(order["id"].as_u64().unwrap(), json!({"ok": {"opened": true}})).await;
    // The computer said that it opened the file, and never dials the stream.
    let began = tokio::time::Instant::now();
    let served = pressed.await.unwrap();
    let waited = began.elapsed();
    assert!(
        waited >= Duration::from_secs(10) && waited < Duration::from_secs(11),
        "the stream is waited for the time of a short question: {waited:?}"
    );
    assert_eq!(page_of(&served), (404, page::link_gone(lang)));
    assert_eq!(raw.state(), Some(State::Failed));
    assert!(raw.places_are_free());
    assert_eq!(raw.hub.open_transfers(), 0);
    assert!(!raw.counted_since(), "uncounted");
}

#[tokio::test(start_paused = true)]
async fn a_computer_that_says_the_session_is_not_in_sight_is_counted_and_any_other_refusal_is_not() {
    for (what, refusal, counted) in [
        (
            "not found",
            ToolError::new(ErrorCode::NotFound, "There is no such session on this computer."),
            true,
        ),
        ("invalid", ToolError::new(ErrorCode::InvalidInput, "That is not a mark."), false),
        ("internal", ToolError::new(ErrorCode::Internal, "Something."), false),
    ] {
        let raw = raw(&format!("far-g27-refused-{}", what.replace(' ', "-"))).await;
        raw.hello().await;
        let held = raw.asks(true);
        tokio::time::sleep(Duration::from_millis(100)).await;
        raw.link(10);
        let lang = Lang::of(&raw.bench.settings());
        fill_the_count(&raw.bench, WRONG_TICKETS_PER_MINUTE - 1);
        let pressed = raw.presses();
        let order = the_order(&held.await.unwrap());
        raw.answers(order["id"].as_u64().unwrap(), json!({"error": refusal.to_json()})).await;
        let served = pressed.await.unwrap();
        assert_eq!(page_of(&served), (404, page::link_gone(lang)), "{what}");
        assert_eq!(raw.state(), Some(State::Failed), "{what}: over");
        assert!(raw.places_are_free(), "{what}");
        assert_eq!(
            raw.counted_since(),
            counted,
            "{what}: counted only when the session is out of sight there"
        );
    }
}

#[tokio::test(start_paused = true)]
async fn a_file_that_the_computer_streams_is_taken_into_the_answer_and_the_hub_lets_go_of_it_at_the_end() {
    let raw = raw("far-by-hand").await;
    raw.hello().await;
    let held = raw.asks(true);
    tokio::time::sleep(Duration::from_millis(100)).await;
    raw.link(11);
    let pressed = raw.presses();
    let order = the_order(&held.await.unwrap());
    raw.answers(order["id"].as_u64().unwrap(), json!({"ok": {"opened": true}})).await;
    // The computer dials the stream of the transfer it was told, with its key, and puts the file in.
    let number = order["order"]["transfer"].as_str().unwrap();
    let seat = raw.hub.open_stream(Some(raw.key.clone()), number).await.unwrap();
    let Seat::Receive { mut sink, .. } = seat else { panic!("not a stream that comes in") };
    sink.send(bytes::Bytes::from_static(b"hello ")).await.unwrap();
    sink.send(bytes::Bytes::from_static(b"world")).await.unwrap();
    sink.finish();
    let (name, bytes) = bytes_of(pressed.await.unwrap()).await;
    assert_eq!((name.as_str(), bytes.as_slice()), ("chart.png", b"hello world".as_slice()));
    settle().await;
    assert_eq!(raw.state(), Some(State::Done));
    assert_eq!(raw.hub.open_transfers(), 0);
    assert!(raw.places_are_free());
}

#[tokio::test(start_paused = true)]
async fn a_file_that_ends_short_of_its_size_is_a_failed_transfer_and_the_stream_never_makes_it_whole() {
    let raw = raw("far-short").await;
    raw.hello().await;
    let held = raw.asks(true);
    tokio::time::sleep(Duration::from_millis(100)).await;
    raw.link(20);
    let pressed = raw.presses();
    let order = the_order(&held.await.unwrap());
    raw.answers(order["id"].as_u64().unwrap(), json!({"ok": {"opened": true}})).await;
    let number = order["order"]["transfer"].as_str().unwrap();
    let Seat::Receive { mut sink, .. } = raw.hub.open_stream(Some(raw.key.clone()), number).await.unwrap()
    else {
        panic!("not a stream that comes in")
    };
    sink.send(bytes::Bytes::from_static(b"too short")).await.unwrap();
    sink.finish();
    // A clean end of the stream is not a proof that it was whole: the body counts what it was promised.
    let Served::FarFile(download) = pressed.await.unwrap() else { panic!("no file") };
    let mut body = download.body;
    let mut got = 0usize;
    while let Some(frame) = body.frame().await {
        got += frame.unwrap().into_data().map(|data| data.len()).unwrap_or(0);
    }
    assert_eq!(got, 9);
    settle().await;
    assert_eq!(raw.state(), Some(State::Failed), "short of its size is failed, not done");
    assert_eq!(raw.hub.open_transfers(), 0);
}

// ---- the making, when the computer's state is known (G12, and what is sent) ----

/// The tool of a main computer whose layer for other computers lists the session `t1` of `mb` (the
/// stand-in of the tests of the near path), and whose hub is the one of `raw`.
fn tool_over(raw: &Raw) -> tenawa_tools::Dispatcher {
    let context = raw.bench.remote.dispatcher().context().clone();
    let others = Arc::new(WithAnotherComputer {
        this: tenawa_tools::ThisComputerOnly(context.this_computer().clone()),
    });
    let links = raw.bench.remote.files().clone();
    tenawa_tools::Dispatcher::new(
        context.with_computers(others),
        tenawa_tools::builtin_tools(tools(links)).unwrap(),
    )
}

fn making(dispatcher: tenawa_tools::Dispatcher) -> tokio::task::JoinHandle<ToolResult> {
    tokio::spawn(async move {
        let input = json!({"action": "download", "id": "mb/t1", "path": "out/chart.png"});
        dispatcher.call(&app(), "file_link", input).await
    })
}

#[tokio::test(start_paused = true)]
async fn a_computer_that_cannot_carry_files_is_asked_nothing_and_the_refusal_says_which_it_is() {
    for (state, code, said) in [
        ("never joined", ErrorCode::HostUnavailable, "out of reach"),
        ("out of reach", ErrorCode::HostUnavailable, "out of reach"),
        ("not heard", ErrorCode::HostUnavailable, "not been heard"),
        ("no word", ErrorCode::Unsupported, "does not say that it can carry files"),
    ] {
        let raw = raw(&format!("far-making-{}", state.replace(' ', "-"))).await;
        match state {
            "never joined" => {}
            "out of reach" => {
                raw.hello().await;
                raw.asks(true).await.unwrap();
                tokio::time::sleep(Duration::from_secs(5)).await;
            }
            "not heard" => raw.hello().await,
            _ => {
                raw.hello().await;
                raw.asks(false).await.unwrap();
            }
        }
        let refused = making(tool_over(&raw)).await.unwrap().unwrap_err();
        assert_eq!(refused.code, code, "{state}: {refused:?}");
        assert!(refused.message.contains(said), "{state}: {refused:?}");
        assert!(refused.message.contains("\"mb\""), "{state}: it says which computer: {refused:?}");
        assert!(refused.message.contains("nothing was sent"), "{state}: {refused:?}");
        assert_eq!(raw.bench.remote.files().kept(), 0, "{state}");
        // Nothing was queued for it: when it asks again it is handed nothing.
        raw.hello().await;
        let asked = raw.asks(true).await.unwrap();
        assert_eq!(asked["reply"]["orders"], json!([]), "{state}: {asked}");
    }
}

#[tokio::test(start_paused = true)]
async fn a_look_is_asked_of_a_computer_that_carries_files_and_its_answer_is_kept_as_it_came() {
    let raw = raw("far-making-look").await;
    raw.hello().await;
    let held = raw.asks(true);
    tokio::time::sleep(Duration::from_millis(100)).await;
    let made = making(tool_over(&raw));
    let order = the_order(&held.await.unwrap());
    assert_eq!(order["order"]["kind"], "file_look", "{order}");
    assert_eq!(order["order"]["session"], "t1", "the address on that computer, without its name");
    assert_eq!(order["order"]["path"], "out/chart.png");
    assert_eq!(order["order"]["caller"], json!({"kind": "connection", "name": "bot", "level": "full"}));
    let said = json!({"name": "chart.png", "size": 4321, "mark": {"anything": [1, "two", null]}});
    raw.answers(order["id"].as_u64().unwrap(), json!({"ok": said})).await;
    let told = made.await.unwrap().unwrap();
    assert_eq!((told["name"].as_str(), told["bytes"].as_u64()), (Some("chart.png"), Some(4321)));
    // The memory holds it: the mark as it came, never read here.
    let ticket = told["url"].as_str().unwrap().rsplit('=').next().unwrap();
    let found = raw.bench.remote.files().peek(&secret::form_of(ticket), raw.bench.remote.now()).unwrap();
    assert_eq!(found.session, "t1");
    let LinkKind::Far(far) = found.kind else { panic!("not a far link") };
    assert_eq!(far.looked().mark, json!({"anything": [1, "two", null]}));
}

#[tokio::test(start_paused = true)]
async fn a_look_that_is_above_the_largest_file_is_refused_by_the_main_computer_whatever_the_computer_says() {
    for (size, allowed) in [(MAX_FILE_BYTES + 1, false), (MAX_FILE_BYTES, true), (u64::MAX, false)] {
        let raw = raw(&format!("far-making-size-{size}")).await;
        raw.hello().await;
        let held = raw.asks(true);
        tokio::time::sleep(Duration::from_millis(100)).await;
        let made = making(tool_over(&raw));
        let order = the_order(&held.await.unwrap());
        let said = json!({"name": "big.bin", "size": size, "mark": {}});
        raw.answers(order["id"].as_u64().unwrap(), json!({"ok": said})).await;
        let told = made.await.unwrap();
        if allowed {
            assert_eq!(told.unwrap()["bytes"], size);
            assert_eq!(raw.bench.remote.files().kept(), 1);
        } else {
            let refused = told.unwrap_err();
            assert_eq!(refused.code, ErrorCode::InvalidInput, "{size}: {refused:?}");
            assert!(refused.message.contains("64 MiB"), "{refused:?}");
            assert_eq!(raw.bench.remote.files().kept(), 0, "no link was made");
        }
    }
}

#[tokio::test(start_paused = true)]
async fn the_refusal_of_a_computer_to_the_look_is_the_refusal_of_the_tool_as_it_came() {
    let raw = raw("far-making-refused").await;
    raw.hello().await;
    let held = raw.asks(true);
    tokio::time::sleep(Duration::from_millis(100)).await;
    let made = making(tool_over(&raw));
    let order = the_order(&held.await.unwrap());
    let refusal = ToolError::new(
        ErrorCode::InvalidInput,
        "That file is outside the folder this session was started in.",
    );
    raw.answers(order["id"].as_u64().unwrap(), json!({"error": refusal.to_json()})).await;
    let refused = made.await.unwrap().unwrap_err();
    assert_eq!((refused.code, refused.message.as_str()), (refusal.code, refusal.message.as_str()));
    assert_eq!(raw.bench.remote.files().kept(), 0);
}

// ---- the button, when the session is hidden after the link was made ----

#[tokio::test(start_paused = true)]
async fn the_button_of_a_link_of_a_session_hidden_on_its_computer_after_the_link_was_made_opens_nothing_and_counts()
 {
    let line = line("far-button-hidden").await;
    let ticket = line.made("out/chart.png").await;
    line.machine.hide();
    fill_the_count(&line.bench, WRONG_TICKETS_PER_MINUTE - 1);
    assert_eq!(page_of(&line.press(&ticket).await), gone_page(&line.bench), "the last that is answered");
    assert!(matches!(line.press(&ticket).await, Served::Wait { .. }), "the first was counted");
    assert_eq!(line.state(&ticket), Some(State::Failed), "over for good");
    assert_eq!(line.hub.open_transfers(), 0);
    assert_eq!(line.wire.file_orders(), ["file_look", "file_send"]);
}

#[tokio::test(start_paused = true)]
async fn the_button_of_a_link_of_a_session_that_ended_hidden_since_the_link_was_made_opens_nothing() {
    // The age of the address is what the computer judges by: it is told how old it is.
    let line = line("far-button-ended-hidden").await;
    let ticket = line.made("out/chart.png").await;
    line.passes(5).await;
    line.machine.end_hidden();
    line.passes(5).await;
    let served = line.press(&ticket).await;
    assert_eq!(page_of(&served).0, 404);
    assert_eq!(line.state(&ticket), Some(State::Failed));
    let sent = line.wire.orders_handed().into_iter().find(|order| order["kind"] == "file_send").unwrap();
    assert_eq!(sent["age_s"], 10);
}

// ---- a transfer under way: the main computer's watch, and what is let go of (G31) ----

/// A transfer of a big file that is under way and read by nobody: `(line, ticket, download)`.
async fn under_way(name: &str) -> (Line, String, FarDownload) {
    let line = line(name).await;
    std::fs::write(line.machine.work.join("out/big.bin"), pattern(8 * MIB)).unwrap();
    let ticket = line.made("out/big.bin").await;
    let Served::FarFile(download) = line.press(&ticket).await else { panic!("no file") };
    settle().await;
    assert_eq!(line.state(&ticket), Some(State::Claimed));
    assert_eq!(line.hub.open_transfers(), 1, "the hub holds the transfer while it is under way");
    (line, ticket, *download)
}

#[tokio::test(start_paused = true)]
async fn a_download_is_cut_within_the_watch_interval_when_its_link_is_forgotten_with_its_connection() {
    let (line, ticket, mut download) = under_way("far-g31-forgotten").await;
    // As long as nothing changed, it goes on.
    tokio::time::advance(WATCH_EVERY * 3).await;
    settle().await;
    assert_eq!((line.state(&ticket), line.hub.open_transfers()), (Some(State::Claimed), 1));
    line.bench.remote.connection_gone(&line.maker);
    tokio::time::advance(WATCH_EVERY + Duration::from_secs(1)).await;
    settle().await;
    assert!(line.state(&ticket).is_none(), "the link went with its connection");
    // Nothing reads the body, and the browser's connection still holds it: the hub holds nothing of the transfer.
    assert_eq!(line.hub.open_transfers(), 0, "let go of at the moment the transfer ended");
    assert_eq!(line.bench.log().matches("file transfer ended").count(), 1, "{}", line.bench.log());
    assert!(download.body.frame().await.is_none(), "what is read next is the end");
}

#[tokio::test(start_paused = true)]
async fn a_download_is_cut_within_the_watch_interval_when_the_store_forgets_its_connection() {
    let (line, ticket, mut download) = under_way("far-g31-revoked").await;
    tokio::time::advance(WATCH_EVERY * 3).await;
    settle().await;
    assert_eq!(
        (line.state(&ticket), line.hub.open_transfers()),
        (Some(State::Claimed), 1),
        "admitted: it goes on"
    );
    assert!(line.bench.remote.store().revoke_connection(&line.maker).unwrap());
    assert!(line.bench.remote.files().holds(&secret::form_of(&ticket)), "the memory still keeps the link");
    tokio::time::advance(WATCH_EVERY + Duration::from_secs(1)).await;
    settle().await;
    assert_eq!(line.state(&ticket), Some(State::Failed));
    assert_eq!(line.hub.open_transfers(), 0, "let go of at the moment the transfer ended");
    assert!(download.body.frame().await.is_none());
}

#[tokio::test(start_paused = true)]
async fn the_hub_lets_go_of_the_transfer_when_it_ends_whatever_ends_it() {
    // The last piece, a body that is dropped, and the transfer's own time: each ends it, and each lets go.
    let (line, ticket, download) = under_way("far-g31-dropped").await;
    drop(download);
    settle().await;
    assert_eq!(
        (line.state(&ticket), line.hub.open_transfers()),
        (Some(State::Failed), 0),
        "a body that is dropped"
    );

    let (line, ticket, download) = under_way("far-g31-time").await;
    tokio::time::advance(TRANSFER_TIME + Duration::from_secs(1)).await;
    settle().await;
    assert_eq!(
        (line.state(&ticket), line.hub.open_transfers()),
        (Some(State::Failed), 0),
        "the time of the transfer"
    );
    drop(download);
}

// ---- nothing of a ticket goes to the joined computer (G26) ----

#[tokio::test(start_paused = true)]
async fn nothing_of_a_ticket_goes_to_the_joined_computer_in_a_message_or_in_a_request_of_a_stream() {
    let line = line("far-g26").await;
    let ticket = line.made("out/chart.png").await;
    let form = secret::form_of(&ticket);
    let _ = page_of(&line.page(&ticket).await);
    let (_, bytes) = bytes_of(line.press(&ticket).await).await;
    assert_eq!(bytes.len(), 120 * 1024);
    settle().await;
    let all = line.wire.everything();
    // What the test looks through is whole: the orders about the file, the session, a stream, the
    // transfer's number, and the key that the computer dials with (not shown).
    for known in ["file_look", "file_send", "out/chart.png", &line.machine.session, "up "] {
        assert!(all.contains(known), "{known} did not cross: {all}");
    }
    assert!(all.len() > 1000);
    assert!(!all.contains(&ticket), "the ticket crossed the line");
    assert!(!all.contains(&form), "the SHA-256 of the ticket crossed the line");
    // Nor is it in what this computer wrote down, the other computer's folders, or the stored files.
    assert!(!line.bench.log().contains(&ticket) && !line.bench.log().contains(&form));
    for root in [&line.machine.root, &line.bench.root] {
        for file in files_below(root) {
            let content = std::fs::read(&file).unwrap_or_default();
            let text = String::from_utf8_lossy(&content);
            assert!(!text.contains(&ticket) && !text.contains(&form), "{} holds it", file.display());
        }
    }
}

/// Every file below `folder`.
fn files_below(folder: &Path) -> Vec<PathBuf> {
    let mut found = Vec::new();
    let mut open = vec![folder.to_path_buf()];
    while let Some(folder) = open.pop() {
        for entry in std::fs::read_dir(&folder).into_iter().flatten().flatten() {
            let path = entry.path();
            if path.is_dir() {
                open.push(path);
            } else {
                found.push(path);
            }
        }
    }
    found
}

// ---- a place first (the four places of all transfers) ----

#[tokio::test(start_paused = true)]
async fn a_fifth_transfer_from_a_joined_computer_finds_no_place_and_its_link_still_waits() {
    let line = line("far-places").await;
    std::fs::write(line.machine.work.join("out/big.bin"), pattern(8 * MIB)).unwrap();
    let mut held = Vec::new();
    for _ in 0..MAX_TRANSFERS {
        let ticket = line.made("out/big.bin").await;
        let Served::FarFile(download) = line.press(&ticket).await else { panic!("no file") };
        held.push(download);
    }
    let fifth = line.made("out/big.bin").await;
    assert!(matches!(line.press(&fifth).await, Served::Busy), "no place for a fifth");
    assert_eq!(line.state(&fifth), Some(State::Waiting), "nothing was claimed");
    assert_eq!(line.hub.open_transfers(), MAX_TRANSFERS, "nothing was asked of the computer for it");
    let sent = line.wire.file_orders().iter().filter(|kind| *kind == "file_send").count();
    assert_eq!(sent, MAX_TRANSFERS);
    // A place is free again when one of them ends, and the same link goes.
    held.pop();
    settle().await;
    let Served::FarFile(download) = line.press(&fifth).await else { panic!("no file once a place is free") };
    let got = download.body.collect().await.unwrap().to_bytes();
    assert_eq!(got.len(), 8 * MIB);
}

// ---- the hand asks for its own computer's sessions and nobody else ----

/// A layer for other computers that knows this one only and says whom it was asked about.
struct Spy {
    this: tenawa_tools::ThisComputerOnly,
    asked: std::sync::Mutex<Vec<Option<String>>>,
}

impl tenawa_tools::Computers for Spy {
    fn this_host(&self) -> &str {
        self.this.0.host()
    }

    fn hosts(&self) -> Vec<String> {
        vec![self.this.0.host().to_string()]
    }

    fn sessions<'a>(
        &'a self,
        audience: tenawa_session::Audience,
        host: Option<&'a str>,
    ) -> BoxFuture<'a, Vec<tenawa_tools::ComputerSessions>> {
        self.asked.lock().unwrap().push(host.map(str::to_string));
        Box::pin(async move { tenawa_tools::Computers::sessions(&self.this, audience, host).await })
    }

    fn hidden(&self) -> BoxFuture<'_, ToolResult<tenawa_tools::HiddenSessions>> {
        Box::pin(async { Ok(tenawa_tools::HiddenSessions::new()) })
    }

    fn run<'a>(
        &'a self,
        _host: &'a str,
        _caller: &'a Caller,
        _tool: &'a str,
        _input: Value,
    ) -> BoxFuture<'a, ToolResult> {
        Box::pin(async { Err(ToolError::new(ErrorCode::Internal, "nothing is handed over here")) })
    }
}

#[tokio::test]
async fn the_hand_asks_for_the_session_by_the_name_of_its_own_computer_and_asks_no_other_computer() {
    let machine = Machine::new("hand-asks-itself");
    let spy = Arc::new(Spy {
        this: tenawa_tools::ThisComputerOnly(machine.context.this_computer().clone()),
        asked: std::sync::Mutex::default(),
    });
    let hand = FileHand::new(machine.context.clone().with_computers(spy.clone()));
    hand.look(&bot(), &machine.session, "out/chart.png").await.unwrap();
    hand.landing(&bot(), &machine.session).await.unwrap();
    // Each time the session is looked for it is on this computer alone: another computer that has an
    // address like it is not this one, and nothing is asked of the main computer.
    let asked = spy.asked.lock().unwrap().clone();
    assert!(!asked.is_empty() && asked.iter().all(|host| host.as_deref() == Some("mb")), "{asked:?}");
}

// ---- the same memory, the same counting ----

#[tokio::test(start_paused = true)]
async fn links_for_files_of_a_joined_computer_count_like_the_others_and_live_ten_minutes() {
    let line = line("far-count").await;
    let mut tickets = Vec::new();
    for _ in 0..MAX_FILE_LINKS {
        tickets.push(line.made("out/chart.png").await);
    }
    let refused = line.make("out/chart.png").await.unwrap_err();
    assert_eq!(refused.code, ErrorCode::SlowDown, "{refused:?}");
    assert_eq!(refused.to_json()["retry_after_s"], life());
    assert_eq!(line.bench.remote.files().kept(), MAX_FILE_LINKS);
    // Half of the ten minutes: still kept after the sweep, and it opens.
    line.passes(300).await;
    line.bench.remote.files().sweep(line.bench.remote.now());
    assert_eq!(line.bench.remote.files().kept(), MAX_FILE_LINKS);
    assert_eq!(page_of(&line.page(&tickets[0]).await).0, 200);
    // Past the ten minutes: forgotten by the sweep, and the page is the one of an address that opens nothing.
    line.passes(301).await;
    assert_eq!(page_of(&line.page(&tickets[0]).await), gone_page(&line.bench));
    line.bench.remote.files().sweep(line.bench.remote.now());
    assert_eq!(line.bench.remote.files().kept(), 0);
    // And room is made for a new one.
    assert!(line.make("out/chart.png").await.is_ok());
}

// ---- a link is of one joined connection and not of a name ----

/// A link made for `mb`; then that computer is removed and another joins under its name, says that it
/// can carry files, and has its standing question held (the task ends when anything is handed to it).
async fn replaced(name: &str) -> (Line, String, Arc<std::sync::Mutex<Vec<Value>>>) {
    let line = line(name).await;
    let ticket = line.made("out/chart.png").await;
    line.bench.remote.store().revoke_connection(&line.member).unwrap();
    line.hub.removed("mb");
    // Nothing is of the removed computer any more, and no other has the name yet.
    assert_eq!(line.hub.member_connection("mb"), None);
    line.passes(61).await;
    assert_eq!(page_of(&line.page(&ticket).await), gone_page(&line.bench), "no computer has the name");
    let new = tenawa_store::NewConnection::Member { host: "mb".to_string() };
    let (other, key) = line.bench.remote.store().create_connection(new, line.bench.remote.now()).unwrap();
    assert_ne!(other.id, line.member);
    let ask = |body: Value| {
        let (hub, key) = (line.hub.clone(), key.clone());
        async move { hub.receive(Packet { key: Some(key), body }).await }
    };
    assert_eq!(ask(json!({"kind": "hello"})).await["ok"], true);
    // It asks again and again, as a joined computer does, and keeps every order it was handed.
    let handed: Arc<std::sync::Mutex<Vec<Value>>> = Arc::default();
    let keeping = handed.clone();
    let hub = line.hub.clone();
    let asking = key.clone();
    tokio::spawn(async move {
        loop {
            let body = json!({"kind": "wait", "can": ["files1"]});
            let said = hub.receive(Packet { key: Some(asking.clone()), body }).await;
            if let Some(orders) = said["reply"]["orders"].as_array() {
                keeping.lock().unwrap().extend(orders.iter().cloned());
            }
        }
    });
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(line.hub.member_connection("mb").as_deref(), Some(other.id.as_str()));
    line.passes(61).await;
    (line, ticket, handed)
}

#[tokio::test(start_paused = true)]
async fn the_page_of_a_link_of_a_computer_that_was_replaced_under_its_name_opens_nothing_and_asks_the_new_one_nothing()
 {
    let (line, ticket, handed) = replaced("far-replaced-page").await;
    counted_as_wrong_by_the_page(&line, &ticket).await;
    assert_eq!(
        *handed.lock().unwrap(),
        Vec::<Value>::new(),
        "nothing was handed to the computer that has the name now"
    );
}

#[tokio::test(start_paused = true)]
async fn the_button_of_a_link_of_a_computer_that_was_replaced_under_its_name_claims_nothing_and_hands_nothing_to_the_new_one()
 {
    let (line, ticket, handed) = replaced("far-replaced-button").await;
    fill_the_count(&line.bench, WRONG_TICKETS_PER_MINUTE - 1);
    assert_eq!(page_of(&line.press(&ticket).await), gone_page(&line.bench), "the last that is answered");
    assert!(matches!(line.press(&ticket).await, Served::Wait { .. }), "the first was counted");
    assert_eq!(line.state(&ticket), Some(State::Waiting), "not claimed");
    assert_eq!(
        *handed.lock().unwrap(),
        Vec::<Value>::new(),
        "nothing was handed to the computer that has the name now"
    );
    assert_eq!(line.hub.open_transfers(), 0);
}

#[tokio::test(start_paused = true)]
async fn a_link_is_of_the_joined_connection_that_had_the_name_before_the_look_was_asked() {
    let raw = raw("far-id-before-look").await;
    raw.hello().await;
    let held = raw.asks(true);
    tokio::time::sleep(Duration::from_millis(100)).await;
    let made = making(tool_over(&raw));
    let order = the_order(&held.await.unwrap());
    assert_eq!(order["order"]["kind"], "file_look");
    // The computer is replaced while its look is under way; its owed answer still comes in.
    raw.bench.remote.store().revoke_connection(&raw.connection).unwrap();
    raw.hub.removed("mb");
    let new = tenawa_store::NewConnection::Member { host: "mb".to_string() };
    let (other, _) = raw.bench.remote.store().create_connection(new, raw.bench.remote.now()).unwrap();
    let said = json!({"name": "chart.png", "size": 10, "mark": {}});
    raw.answers(order["id"].as_u64().unwrap(), json!({"ok": said})).await;
    let told = made.await.unwrap().unwrap();
    let ticket = told["url"].as_str().unwrap().rsplit('=').next().unwrap();
    let found = raw.bench.remote.files().peek(&secret::form_of(ticket), raw.bench.remote.now()).unwrap();
    let LinkKind::Far(far) = found.kind else { panic!("not a far link") };
    assert_eq!(far.connection(), raw.connection, "of the computer that was asked");
    assert_ne!(far.connection(), other.id);
}

#[tokio::test(start_paused = true)]
async fn a_computer_the_hub_holds_that_no_joined_connection_has_the_name_of_is_asked_nothing_and_no_link_is_made()
 {
    let raw = raw("far-making-no-connection").await;
    raw.hello().await;
    let held = raw.asks(true);
    tokio::time::sleep(Duration::from_millis(100)).await;
    // The hub holds the computer as connected and heard with the word ...
    assert_eq!(raw.hub.can_carry_files("mb"), FileCarry::Yes);
    // ... while the store has lost its connection (the hub was not told).
    raw.bench.remote.store().revoke_connection(&raw.connection).unwrap();
    assert_eq!(raw.hub.member_connection("mb"), None);
    assert_eq!(raw.hub.can_carry_files("mb"), FileCarry::Yes);
    let refused = making(tool_over(&raw)).await.unwrap().unwrap_err();
    assert_eq!(refused.code, ErrorCode::HostUnavailable, "{refused:?}");
    assert!(refused.message.contains("nothing was sent"), "{refused:?}");
    // No look was handed to the computer (its held question was not answered), no link, no transfer.
    assert!(!held.is_finished(), "an order was handed to the computer");
    assert_eq!(raw.bench.remote.files().kept(), 0);
    assert_eq!(raw.hub.open_transfers(), 0);
}

// ================ a far upload: a file for the folder of a session on a joined computer ================

// ---- the making ----

#[tokio::test(start_paused = true)]
async fn a_link_for_a_folder_on_a_joined_computer_holds_what_the_computer_said_and_no_path() {
    let line = line("far-up-making").await;
    let told = line.make_upload().await.unwrap();
    let ticket = told["url"].as_str().unwrap().rsplit('=').next().unwrap().to_string();
    let request = told["request"].as_str().unwrap().to_string();
    assert_eq!(told["url"], format!("https://tenawa.test/file?ticket={ticket}"), "{told}");
    // The folder is the text that the computer answered: its own real path.
    assert_eq!(told["folder"], line.received().to_str().unwrap(), "{told}");
    assert_ne!(request, ticket, "the request is not the ticket");
    assert_eq!(told["expires_at"], rfc3339(line.bench.remote.now() + TimeDelta::seconds(life())));
    let mut keys: Vec<&str> = told.as_object().unwrap().keys().map(String::as_str).collect();
    keys.sort_unstable();
    assert_eq!(keys, ["expires_at", "folder", "request", "url"], "{told}");
    assert_eq!(line.state(&ticket), Some(State::Waiting));
    // What the memory keeps is a far folder: the computer's name, its connection, the text and the
    // mark as they came; no path of this disk.
    let found = kept(&line, &ticket).unwrap();
    assert_eq!(found.session, line.machine.session);
    let LinkKind::FarUpload(far) = found.kind else { panic!("not a far upload link: {:?}", found.kind) };
    assert_eq!((far.host(), far.folder()), ("mb", line.received().to_str().unwrap()));
    assert_eq!(far.connection(), line.member);
    // The one question where a file may land was asked of the computer, for the caller as it leaves
    // this one, and nothing else about a file.
    let orders = line.wire.orders_handed();
    let landings: Vec<&Value> = orders.iter().filter(|order| order["kind"] == "file_landing").collect();
    assert_eq!(landings.len(), 1, "{orders:?}");
    assert_eq!(landings[0]["session"], json!(line.machine.session));
    assert_eq!(landings[0]["caller"]["name"], "bot");
    assert_eq!(landings[0]["caller"]["level"], "full");
    assert_eq!(line.wire.file_orders(), ["file_landing"]);
    // Nothing was made by making a link, there or here.
    assert!(!line.machine.work.join("tenawa-received").exists());
    assert_eq!(line.bench.remote.files().alive(line.bench.remote.now()), 1, "it counts as any link does");
    assert_eq!(line.status(&request).await.unwrap(), json!({"state": "waiting"}));
}

#[tokio::test(start_paused = true)]
async fn an_upload_into_a_session_on_a_joined_computer_is_refused_where_a_download_is_and_in_the_same_order()
{
    let line = line("far-up-refusals").await;
    let upload = |id: String| {
        let input = json!({"action": "upload", "id": id});
        let (dispatcher, caller) = (line.bench.remote.dispatcher().clone(), line.caller());
        async move { dispatcher.call(&caller, "file_link", input).await.unwrap_err() }
    };
    let viewer = Caller::connection("viewer", Level::View).with_connection_id(line.maker.as_str());
    let input = json!({"action": "upload", "id": line.id()});
    let refused = line.bench.remote.dispatcher().call(&viewer, "file_link", input).await.unwrap_err();
    assert_eq!(refused.code, ErrorCode::ForbiddenLevel, "{refused:?}");
    // Where a link can be made at all comes before the session is looked at.
    line.bench.remote.set_bound(None);
    let refused = upload("mb/t99".to_string()).await;
    assert_eq!(refused.code, ErrorCode::Unsupported, "the entrance does not listen: {refused:?}");
    line.bench.remote.set_bound(Some(crate::remote::http::loopback(4100)));
    // The session, as that computer says it: one that is not there, a hidden one, a finished one.
    assert_eq!(upload("mb/t99".to_string()).await.code, ErrorCode::NotFound);
    line.machine.hide();
    assert_eq!(upload(line.id()).await.code, ErrorCode::NotFound, "hidden there");
    line.machine.store().clear_mark(Mark::Hidden, &line.machine.session).unwrap();
    // The folder, as that computer says it: its refusals are the tool's as they came.
    let none = line.machine.engine.add_terminal(json!({"name": "none", "cwd": ""}));
    let refused = upload(format!("mb/{none}")).await;
    assert_eq!(refused.code, ErrorCode::EngineError, "{refused:?}");
    std::fs::write(line.machine.work.join("tenawa-received"), b"a file").unwrap();
    let refused = upload(line.id()).await;
    assert_eq!(refused.code, ErrorCode::InvalidInput, "{refused:?}");
    assert!(refused.message.contains("belongs to a link or a file"), "{refused:?}");
    std::fs::remove_file(line.machine.work.join("tenawa-received")).unwrap();
    line.machine.engine.finish(&line.machine.session, 0);
    assert_eq!(upload(line.id()).await.code, ErrorCode::NotFound, "finished there");
    assert_eq!(line.bench.remote.files().kept(), 0);
    assert_eq!(line.hub.open_transfers(), 0);
}

#[tokio::test(start_paused = true)]
async fn a_computer_without_a_hub_gets_no_upload_link_for_a_session_of_another_computer() {
    let bench = bench("far-up-no-hub", OUTSIDE);
    let context = bench.remote.dispatcher().context().clone();
    let others = Arc::new(WithAnotherComputer {
        this: tenawa_tools::ThisComputerOnly(context.this_computer().clone()),
    });
    let links = bench.remote.files().clone();
    let dispatcher = tenawa_tools::Dispatcher::new(
        context.with_computers(others),
        tenawa_tools::builtin_tools(tools(links.clone())).unwrap(),
    );
    let input = json!({"action": "upload", "id": "mb/t1"});
    let refused = dispatcher.call(&app(), "file_link", input).await.unwrap_err();
    assert_eq!(refused.code, ErrorCode::Unsupported, "{refused:?}");
    assert_eq!(refused.message, "Putting a file into a session on another computer is not available yet.");
    assert_eq!(links.kept(), 0);
}

fn making_upload(dispatcher: tenawa_tools::Dispatcher) -> tokio::task::JoinHandle<ToolResult> {
    tokio::spawn(async move {
        let input = json!({"action": "upload", "id": "mb/t1"});
        dispatcher.call(&app(), "file_link", input).await
    })
}

#[tokio::test(start_paused = true)]
async fn a_computer_that_cannot_carry_files_is_asked_nothing_for_an_upload_and_the_refusal_says_which_it_is()
{
    for (state, code, said) in [
        ("never joined", ErrorCode::HostUnavailable, "out of reach"),
        ("out of reach", ErrorCode::HostUnavailable, "out of reach"),
        ("not heard", ErrorCode::HostUnavailable, "not been heard"),
        ("no word", ErrorCode::Unsupported, "does not say that it can carry files"),
    ] {
        let raw = raw(&format!("far-up-making-{}", state.replace(' ', "-"))).await;
        match state {
            "never joined" => {}
            "out of reach" => {
                raw.hello().await;
                raw.asks(true).await.unwrap();
                tokio::time::sleep(Duration::from_secs(5)).await;
            }
            "not heard" => raw.hello().await,
            _ => {
                raw.hello().await;
                raw.asks(false).await.unwrap();
            }
        }
        let refused = making_upload(tool_over(&raw)).await.unwrap().unwrap_err();
        assert_eq!(refused.code, code, "{state}: {refused:?}");
        assert!(refused.message.contains(said), "{state}: {refused:?}");
        assert!(refused.message.contains("\"mb\""), "{state}: it says which computer: {refused:?}");
        assert!(refused.message.contains("nothing was sent"), "{state}: {refused:?}");
        assert_eq!(raw.bench.remote.files().kept(), 0, "{state}");
        // Nothing was queued for it: when it asks again it is handed nothing.
        raw.hello().await;
        let asked = raw.asks(true).await.unwrap();
        assert_eq!(asked["reply"]["orders"], json!([]), "{state}: {asked}");
    }
}

#[tokio::test(start_paused = true)]
async fn a_computer_the_hub_holds_that_no_joined_connection_has_the_name_of_is_asked_nothing_for_an_upload() {
    let raw = raw("far-up-making-no-connection").await;
    raw.hello().await;
    let held = raw.asks(true);
    tokio::time::sleep(Duration::from_millis(100)).await;
    raw.bench.remote.store().revoke_connection(&raw.connection).unwrap();
    assert_eq!((raw.hub.member_connection("mb"), raw.hub.can_carry_files("mb")), (None, FileCarry::Yes));
    let refused = making_upload(tool_over(&raw)).await.unwrap().unwrap_err();
    assert_eq!(refused.code, ErrorCode::HostUnavailable, "{refused:?}");
    assert!(refused.message.contains("nothing was sent"), "{refused:?}");
    assert!(!held.is_finished(), "an order was handed to the computer");
    assert_eq!(raw.bench.remote.files().kept(), 0);
}

#[tokio::test(start_paused = true)]
async fn where_a_computer_says_a_file_may_land_is_kept_as_it_came() {
    let raw = raw("far-up-making-landing").await;
    raw.hello().await;
    let held = raw.asks(true);
    tokio::time::sleep(Duration::from_millis(100)).await;
    let made = making_upload(tool_over(&raw));
    let order = the_order(&held.await.unwrap());
    assert_eq!(order["order"]["kind"], "file_landing", "{order}");
    assert_eq!(order["order"]["session"], "t1", "the address on that computer, without its name");
    assert_eq!(order["order"]["caller"], json!({"kind": "connection", "name": "bot", "level": "full"}));
    let said = json!({"folder": "/work/tenawa-received", "mark": {"anything": [1, "two", null]}});
    raw.answers(order["id"].as_u64().unwrap(), json!({"ok": said})).await;
    let told = made.await.unwrap().unwrap();
    assert_eq!(told["folder"], "/work/tenawa-received", "the text as the computer said it: {told}");
    let ticket = told["url"].as_str().unwrap().rsplit('=').next().unwrap();
    let found = raw.bench.remote.files().peek(&secret::form_of(ticket), raw.bench.remote.now()).unwrap();
    assert_eq!(found.session, "t1");
    let LinkKind::FarUpload(far) = found.kind else { panic!("not a far upload link") };
    assert_eq!(far.landed().mark, json!({"anything": [1, "two", null]}), "the mark, never read here");
}

#[tokio::test(start_paused = true)]
async fn the_refusal_of_a_computer_to_the_question_where_a_file_may_land_is_the_refusal_of_the_tool_as_it_came()
 {
    let raw = raw("far-up-making-refused").await;
    raw.hello().await;
    let held = raw.asks(true);
    tokio::time::sleep(Duration::from_millis(100)).await;
    let made = making_upload(tool_over(&raw));
    let order = the_order(&held.await.unwrap());
    let refusal = ToolError::new(ErrorCode::InvalidInput, "Nothing can be received into it.");
    raw.answers(order["id"].as_u64().unwrap(), json!({"error": refusal.to_json()})).await;
    let refused = made.await.unwrap().unwrap_err();
    assert_eq!((refused.code, refused.message.as_str()), (refusal.code, refusal.message.as_str()));
    assert_eq!(raw.bench.remote.files().kept(), 0);
}

#[tokio::test(start_paused = true)]
async fn an_upload_link_is_of_the_joined_connection_that_had_the_name_before_the_landing_was_asked() {
    let raw = raw("far-up-id-before-landing").await;
    raw.hello().await;
    let held = raw.asks(true);
    tokio::time::sleep(Duration::from_millis(100)).await;
    let made = making_upload(tool_over(&raw));
    let order = the_order(&held.await.unwrap());
    assert_eq!(order["order"]["kind"], "file_landing");
    // The computer is replaced while the question is under way; its owed answer still comes in.
    raw.bench.remote.store().revoke_connection(&raw.connection).unwrap();
    raw.hub.removed("mb");
    let new = tenawa_store::NewConnection::Member { host: "mb".to_string() };
    let (other, _) = raw.bench.remote.store().create_connection(new, raw.bench.remote.now()).unwrap();
    let said = json!({"folder": "/work/tenawa-received", "mark": {}});
    raw.answers(order["id"].as_u64().unwrap(), json!({"ok": said})).await;
    let told = made.await.unwrap().unwrap();
    let ticket = told["url"].as_str().unwrap().rsplit('=').next().unwrap();
    let found = raw.bench.remote.files().peek(&secret::form_of(ticket), raw.bench.remote.now()).unwrap();
    let LinkKind::FarUpload(far) = found.kind else { panic!("not a far upload link") };
    assert_eq!(far.connection(), raw.connection, "of the computer that was asked");
    assert_ne!(far.connection(), other.id);
}

// ---- the whole of it (G29: a far upload makes nothing on the main computer's disk) ----

/// Whether anything is named `name` anywhere below `folder`, a folder or a file.
fn has_below(folder: &Path, name: &str) -> bool {
    let mut open = vec![folder.to_path_buf()];
    while let Some(folder) = open.pop() {
        for entry in std::fs::read_dir(&folder).into_iter().flatten().flatten() {
            if entry.file_name() == name {
                return true;
            }
            if entry.path().is_dir() {
                open.push(entry.path());
            }
        }
    }
    false
}

#[tokio::test(start_paused = true)]
async fn a_far_upload_makes_nothing_on_the_disk_of_the_main_computer_and_asks_its_engine_nothing() {
    let line = line("far-upload").await;
    // The hazard: the main computer's OWN session under the same address, started in a real folder.
    let own_folder = line.bench.root.join("main-work");
    std::fs::create_dir_all(&own_folder).unwrap();
    let own = line.bench.fake.add_terminal(json!({"name": "own", "cwd": own_folder.display().to_string()}));
    assert_eq!(own, line.machine.session, "the same address on both computers");
    let (ticket, request) = line.made_upload().await;
    assert_eq!(plainly(line.put_whole(&ticket, "a.txt", b"hello").await), (201, RECEIVED));
    settle().await;
    assert_eq!(line.status(&request).await.unwrap()["state"], "received");
    // The file is where the session lives.
    assert_eq!(names_of(&line.received()).len(), 1);
    // Nothing was made on the main computer's disk, the folder of its own session of that address included
    // ... and its engine was not asked for that session's folder.
    assert!(!own_folder.join("tenawa-received").exists());
    assert!(
        !has_below(&line.bench.root, "tenawa-received"),
        "nothing named so anywhere below the main computer's folders"
    );
    assert!(!files_below(&line.bench.root).iter().any(|file| file.to_string_lossy().contains(".part-")));
    assert_eq!(
        line.bench.fake.calls_of("terminal.get"),
        Vec::<Value>::new(),
        "the engine of the main computer was not asked"
    );
    assert_eq!(line.hub.open_transfers(), 0);
}

#[tokio::test(start_paused = true)]
async fn a_file_is_put_into_the_folder_of_a_session_on_a_joined_computer_once_with_every_byte() {
    let line = line("far-up-whole").await;
    let (ticket, request) = line.made_upload().await;
    // The page: as often as asked, and nothing is used up.
    let lang = Lang::of(&line.bench.settings());
    for _ in 0..2 {
        let Served::UploadPage(shown) = line.get(&ticket).await else { panic!("no upload page") };
        assert_eq!(shown, page::upload(lang));
    }
    assert_eq!(line.state(&ticket), Some(State::Waiting));
    // A file of three mebibytes, named as a browser names it.
    let bytes = pattern(3 * MIB);
    line.machine.pass(7);
    let served = line.put_whole(&ticket, "%EC%82%AC%EC%A7%84%201.jpg", &bytes).await;
    assert_eq!(plainly(served), (201, RECEIVED));
    settle().await;
    assert_eq!(line.state(&ticket), Some(State::Done));
    // What `status` tells is what the joined computer said it saved.
    let told = line.status(&request).await.unwrap();
    let folder = line.received();
    let saved = "20260301-100007-사진 1.jpg";
    assert_eq!(
        told,
        json!({"state": "received", "path": folder.join(saved).to_str().unwrap(), "name": saved, "bytes": 3 * MIB}),
        "{told}"
    );
    // On the computer of the session: the time of ITS clock, equal bytes, mode 0600 in a folder 0700, no piece.
    assert_eq!(names_of(&folder), [saved]);
    assert!(std::fs::read(folder.join(saved)).unwrap() == bytes, "every byte");
    assert_eq!((mode_of(&folder.join(saved)), mode_of(&folder)), (0o600, 0o700));
    // The main computer holds nothing of it.
    assert_eq!(line.hub.open_transfers(), 0);
    assert!(
        (0..MAX_TRANSFERS).map(|_| line.bench.remote.files().slot()).all(|place| place.is_some()),
        "free"
    );
    assert_eq!(
        line.bench.log().matches("file transfer ended: upload, 3145728 bytes").count(),
        1,
        "{}",
        line.bench.log()
    );
    assert_eq!(line.wire.file_orders(), ["file_landing", "file_take"]);
    // Once: the next button, and the page, are the page of an address that opens nothing; the result stays.
    assert_eq!(page_of(&line.put_whole(&ticket, "again.txt", b"again").await), gone_page(&line.bench));
    assert_eq!(page_of(&line.get(&ticket).await), gone_page(&line.bench));
    assert_eq!(line.status(&request).await.unwrap()["state"], "received");
    assert_eq!(names_of(&folder), [saved], "nothing more was written");
}

#[tokio::test(start_paused = true)]
async fn a_name_that_leads_out_of_the_folder_is_cleaned_and_a_file_above_the_bound_is_refused() {
    let line = line("far-up-bounds").await;
    let (ticket, request) = line.made_upload().await;
    // A declared length of nothing, and above the bound: refused before anything is claimed or asked.
    for (declared, status) in [(0, 400), (MAX_FILE_BYTES + 1, 413)] {
        let (_sender, body) = fed(Some(declared));
        assert_eq!(plainly(finished(line.puts(&ticket, Some("a.txt"), body)).await).0, status, "{declared}");
        assert_eq!(line.state(&ticket), Some(State::Waiting), "{declared}: not claimed");
        assert_eq!(line.wire.file_orders(), ["file_landing"], "{declared}: nothing was asked");
        assert_eq!(line.hub.open_transfers(), 0);
    }
    assert!(!line.machine.work.join("tenawa-received").exists());
    // Exactly the bound is not refused for its length (the body that never comes is another matter).
    let (exact, request_exact) = line.made_upload().await;
    let (sender, body) = fed(Some(MAX_FILE_BYTES));
    drop(sender);
    let told = plainly(finished(line.puts(&exact, Some("a.txt"), body)).await);
    assert_ne!(told.0, 413, "{told:?}");
    assert_eq!(
        line.status(&request_exact).await.unwrap()["state"],
        "failed",
        "it was taken: its body was empty"
    );
    // The name that leads out: the saved name has no `/` and the file lies in the folder.
    let served = line.put_whole(&ticket, "..%2F..%2FCLAUDE.md", b"not a name").await;
    assert_eq!(plainly(served), (201, RECEIVED));
    settle().await;
    let told = line.status(&request).await.unwrap();
    let name = told["name"].as_str().unwrap();
    assert!(!name.contains('/') && name.ends_with("....CLAUDE.md"), "{told}");
    assert_eq!(names_of(&line.received()), [name]);
    assert!(!line.machine.work.join("CLAUDE.md").exists() && !line.machine.root.join("CLAUDE.md").exists());
}

#[tokio::test(start_paused = true)]
async fn a_body_that_passes_the_bound_while_it_comes_is_refused_and_leaves_no_piece_there() {
    let line = line("far-up-too-much").await;
    let (ticket, request) = line.made_upload().await;
    let (sender, body) = fed(None);
    let sending = line.puts(&ticket, Some("big.bin"), body);
    let piece = pattern(MIB);
    for _ in 0..=(MAX_FILE_BYTES / MIB as u64) {
        if sender.send(Ok(Bytes::copy_from_slice(&piece))).is_err() {
            break;
        }
        tokio::task::yield_now().await;
    }
    assert_eq!(plainly(finished(sending).await), (413, TOO_BIG));
    settle().await;
    assert_eq!(line.state(&ticket), Some(State::Failed));
    assert_eq!(line.status(&request).await.unwrap()["state"], "failed");
    for _ in 0..400 {
        if names_of(&line.received()).is_empty() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert_eq!(names_of(&line.received()), Vec::<String>::new(), "no file and no piece on the computer");
    assert_eq!(line.hub.open_transfers(), 0);
}

#[tokio::test(start_paused = true)]
async fn a_far_upload_link_is_not_a_download_link_and_a_download_link_is_not_an_upload_link() {
    let line = line("far-up-directions").await;
    let (ticket, request) = line.made_upload().await;
    // The button of a download on an upload link opens nothing and leaves it waiting.
    assert_eq!(page_of(&line.press(&ticket).await), gone_page(&line.bench));
    assert_eq!(line.state(&ticket), Some(State::Waiting));
    // And a file is put on a link of a download: the same page, the same.
    let download = line.made("out/chart.png").await;
    assert_eq!(page_of(&line.put_whole(&download, "a.txt", b"hello").await), gone_page(&line.bench));
    assert_eq!(line.state(&download), Some(State::Waiting));
    assert_eq!(line.status(&request).await.unwrap()["state"], "waiting");
    // The upload still goes.
    assert_eq!(plainly(line.put_whole(&ticket, "a.txt", b"hello").await), (201, RECEIVED));
}

// ---- the page and `status`: what the computer says (G14, G24) ----

/// The page of the upload link, with the count of what opens nothing one short of its bound: the answer is
/// the page of an address that opens nothing and it is counted like one, and nothing was used up.
async fn counted_as_wrong_by_the_upload_page(line: &Line, ticket: &str) {
    fill_the_count(&line.bench, WRONG_TICKETS_PER_MINUTE - 1);
    assert_eq!(page_of(&line.get(ticket).await), gone_page(&line.bench), "the last that is answered");
    assert!(matches!(line.get(ticket).await, Served::Wait { .. }), "the first was counted");
    assert_eq!(line.state(ticket), Some(State::Waiting), "nothing was used up");
}

/// `status` of `request` is the one answer that a request nobody made gets.
async fn is_told_as_nothing(line: &Line, request: &str) {
    let refused = line.status(request).await.unwrap_err();
    let unknown = line.status("a request nobody made").await.unwrap_err();
    assert_eq!(refused.code, ErrorCode::NotFound, "{refused:?}");
    assert_eq!((refused.code, refused.message), (unknown.code, unknown.message));
}

#[tokio::test(start_paused = true)]
async fn the_page_and_the_state_of_an_upload_for_a_computer_that_cannot_be_reached_are_told_as_nothing() {
    let line = line("far-up-out-of-reach").await;
    let (ticket, request) = line.made_upload().await;
    line.wire.cut(true);
    line.until(FileCarry::OutOfReach).await;
    counted_as_wrong_by_the_upload_page(&line, &ticket).await;
    is_told_as_nothing(&line, &request).await;
    // Joined again: the same address opens, and the state is told.
    line.wire.cut(false);
    line.until(FileCarry::Yes).await;
    line.passes(61).await;
    assert!(matches!(line.get(&ticket).await, Served::UploadPage(_)));
    assert_eq!(line.status(&request).await.unwrap(), json!({"state": "waiting"}));
}

#[tokio::test(start_paused = true)]
async fn the_page_and_the_state_of_an_upload_for_a_computer_that_does_not_say_what_the_session_is_are_told_as_nothing()
 {
    let line = line("far-up-no-answer").await;
    let (ticket, request) = line.made_upload().await;
    // It carries files, and does not answer when asked whether the session is hidden.
    line.wire.lose_answers.store(true, Ordering::SeqCst);
    assert_eq!(line.hub.can_carry_files("mb"), FileCarry::Yes);
    counted_as_wrong_by_the_upload_page(&line, &ticket).await;
    is_told_as_nothing(&line, &request).await;
    line.wire.lose_answers.store(false, Ordering::SeqCst);
    line.passes(61).await;
    assert!(matches!(line.get(&ticket).await, Served::UploadPage(_)), "answering again, it opens");
    assert_eq!(line.status(&request).await.unwrap()["state"], "waiting");
}

#[tokio::test(start_paused = true)]
async fn the_page_and_the_state_of_an_upload_for_a_session_hidden_on_its_computer_are_told_as_nothing() {
    let line = line("far-up-hidden").await;
    let (ticket, request) = line.made_upload().await;
    line.machine.hide();
    counted_as_wrong_by_the_upload_page(&line, &ticket).await;
    is_told_as_nothing(&line, &request).await;
    // Hidden and shown again: served (the page uses nothing up).
    line.machine.store().clear_mark(Mark::Hidden, &line.machine.session).unwrap();
    line.passes(61).await;
    assert!(matches!(line.get(&ticket).await, Served::UploadPage(_)));
    assert_eq!(line.status(&request).await.unwrap()["state"], "waiting");
}

#[tokio::test(start_paused = true)]
async fn the_page_and_the_state_of_an_upload_for_a_session_that_ended_hidden_since_the_link_was_made_are_told_as_nothing()
 {
    let line = line("far-up-ended-hidden").await;
    let (ticket, request) = line.made_upload().await;
    line.passes(5).await;
    line.machine.end_hidden();
    // Another session was made under its address ten seconds later, and it is a minute since: what the entry
    // covers is what was made up to then, and the link was made before.
    let taken = line.machine.context.now() + TimeDelta::seconds(10);
    assert!(line.machine.store().note_address_taken(&line.machine.session, taken).unwrap());
    line.passes(60).await;
    counted_as_wrong_by_the_upload_page(&line, &ticket).await;
    is_told_as_nothing(&line, &request).await;
}

#[tokio::test(start_paused = true)]
async fn the_page_and_the_state_of_an_upload_for_a_computer_that_does_not_say_that_it_carries_files_are_told_as_nothing()
 {
    let line = line("far-up-no-word").await;
    let (ticket, request) = line.made_upload().await;
    line.wire.no_word.store(true, Ordering::SeqCst);
    line.until(FileCarry::NoWord).await;
    counted_as_wrong_by_the_upload_page(&line, &ticket).await;
    is_told_as_nothing(&line, &request).await;
    line.wire.no_word.store(false, Ordering::SeqCst);
    line.until(FileCarry::Yes).await;
    line.passes(61).await;
    assert!(matches!(line.get(&ticket).await, Served::UploadPage(_)), "saying it again, it opens");
    assert_eq!(line.status(&request).await.unwrap()["state"], "waiting");
}

/// That computer is removed and another joins under its name, says that it can carry files, and has its
/// standing question held: what it was handed.
async fn replace_the_computer(line: &Line) -> Arc<std::sync::Mutex<Vec<Value>>> {
    line.bench.remote.store().revoke_connection(&line.member).unwrap();
    line.hub.removed("mb");
    line.passes(61).await;
    let new = tenawa_store::NewConnection::Member { host: "mb".to_string() };
    let (other, key) = line.bench.remote.store().create_connection(new, line.bench.remote.now()).unwrap();
    let hub = line.hub.clone();
    let said = hub.receive(Packet { key: Some(key.clone()), body: json!({"kind": "hello"}) }).await;
    assert_eq!(said["ok"], true);
    let handed: Arc<std::sync::Mutex<Vec<Value>>> = Arc::default();
    let keeping = handed.clone();
    tokio::spawn(async move {
        loop {
            let body = json!({"kind": "wait", "can": ["files1"]});
            let said = hub.receive(Packet { key: Some(key.clone()), body }).await;
            if let Some(orders) = said["reply"]["orders"].as_array() {
                keeping.lock().unwrap().extend(orders.iter().cloned());
            }
        }
    });
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(line.hub.member_connection("mb").as_deref(), Some(other.id.as_str()));
    line.passes(61).await;
    handed
}

/// A link made for `mb`; then that computer is replaced under its name: `(line, ticket, request, what the new
/// one was handed)`.
async fn replaced_with_an_upload(name: &str) -> (Line, String, String, Arc<std::sync::Mutex<Vec<Value>>>) {
    let line = line(name).await;
    let (ticket, request) = line.made_upload().await;
    let handed = replace_the_computer(&line).await;
    (line, ticket, request, handed)
}

#[tokio::test(start_paused = true)]
async fn the_page_and_the_state_of_an_upload_for_a_computer_that_was_replaced_under_its_name_are_told_as_nothing_and_the_new_one_is_asked_nothing()
 {
    let (line, ticket, request, handed) = replaced_with_an_upload("far-up-replaced").await;
    counted_as_wrong_by_the_upload_page(&line, &ticket).await;
    is_told_as_nothing(&line, &request).await;
    assert_eq!(
        *handed.lock().unwrap(),
        Vec::<Value>::new(),
        "nothing was handed to the computer that has the name now"
    );
}

/// A far upload that came to `received`, as the bench has it: `(line, request, what `status` told)`.
async fn received_upload(name: &str) -> (Line, String, Value) {
    let line = line(name).await;
    let (ticket, request) = line.made_upload().await;
    assert_eq!(plainly(line.put_whole(&ticket, "a.txt", b"hello").await), (201, RECEIVED));
    settle().await;
    let told = line.status(&request).await.unwrap();
    assert_eq!(told["state"], "received");
    assert_eq!(told["bytes"], 5);
    assert!(told["name"].as_str().unwrap().ends_with("-a.txt"), "{told}");
    assert_eq!(
        told["path"].as_str().unwrap(),
        line.received().join(told["name"].as_str().unwrap()).to_string_lossy()
    );
    (line, request, told)
}

/// `status` of an upload that is over is the one answer that a request nobody made gets, and says nothing of
/// the file: not its path, its name nor its size.
async fn tells_nothing_of_the_file(line: &Line, request: &str, told: &Value, what: &str) {
    let refused = line.status(request).await.unwrap_err();
    let unknown = line.status("a request nobody made").await.unwrap_err();
    assert_eq!(refused.code, ErrorCode::NotFound, "{what}: {refused:?}");
    assert_eq!((refused.code, refused.message.clone()), (unknown.code, unknown.message), "{what}");
    let text = refused.to_json().to_string();
    for secret in [told["path"].as_str().unwrap(), told["name"].as_str().unwrap(), "tenawa-received"] {
        assert!(!text.contains(secret), "{what}: the refusal holds {secret}: {text}");
    }
}

#[tokio::test(start_paused = true)]
async fn the_path_name_and_size_of_a_file_received_in_a_session_are_told_only_while_the_session_is_in_sight()
{
    // Hidden on its computer: nothing; shown again: told again (the near rule).
    let (line, request, told) = received_upload("far-up-received-hidden").await;
    line.machine.hide();
    tells_nothing_of_the_file(&line, &request, &told, "hidden").await;
    line.machine.store().clear_mark(Mark::Hidden, &line.machine.session).unwrap();
    line.passes(61).await;
    assert_eq!(line.status(&request).await.unwrap(), told, "hidden and shown again");

    // The computer does not answer the question whether the session is hidden.
    let (line, request, told) = received_upload("far-up-received-no-answer").await;
    line.wire.lose_answers.store(true, Ordering::SeqCst);
    tells_nothing_of_the_file(&line, &request, &told, "no answer").await;
    line.wire.lose_answers.store(false, Ordering::SeqCst);
    line.passes(61).await;
    assert_eq!(line.status(&request).await.unwrap(), told, "answering again");

    // The computer is out of reach, and back.
    let (line, request, told) = received_upload("far-up-received-out-of-reach").await;
    line.wire.cut(true);
    line.until(FileCarry::OutOfReach).await;
    tells_nothing_of_the_file(&line, &request, &told, "out of reach").await;
    line.wire.cut(false);
    line.until(FileCarry::Yes).await;
    line.passes(61).await;
    assert_eq!(line.status(&request).await.unwrap(), told, "back in reach");

    // The computer says no word of carrying files, and says it again.
    let (line, request, told) = received_upload("far-up-received-no-word").await;
    line.wire.no_word.store(true, Ordering::SeqCst);
    line.until(FileCarry::NoWord).await;
    tells_nothing_of_the_file(&line, &request, &told, "no word").await;
    line.wire.no_word.store(false, Ordering::SeqCst);
    line.until(FileCarry::Yes).await;
    line.passes(61).await;
    assert_eq!(line.status(&request).await.unwrap(), told, "saying it again");

    // The session ended hidden after the link was made, and another session has its address.
    let (line, request, told) = received_upload("far-up-received-ended-hidden").await;
    line.passes(5).await;
    line.machine.end_hidden();
    let taken = line.machine.context.now() + TimeDelta::seconds(10);
    assert!(line.machine.store().note_address_taken(&line.machine.session, taken).unwrap());
    line.passes(60).await;
    tells_nothing_of_the_file(&line, &request, &told, "ended hidden").await;

    // The computer was replaced under its name: nothing, and the new one is asked nothing.
    let (line, request, told) = received_upload("far-up-received-replaced").await;
    let handed = replace_the_computer(&line).await;
    tells_nothing_of_the_file(&line, &request, &told, "replaced").await;
    assert_eq!(*handed.lock().unwrap(), Vec::<Value>::new(), "nothing was handed to the new computer");
}

#[tokio::test(start_paused = true)]
async fn the_state_of_an_upload_that_failed_or_expired_is_told_only_while_its_session_is_in_sight() {
    let line = line("far-up-over-hidden").await;
    let (_, unused) = line.made_upload().await;
    let (ticket, failed) = line.made_upload().await;
    let (sender, body) = fed(None);
    let sending = line.puts(&ticket, Some("a.txt"), body);
    sender.send(Ok(Bytes::from_static(b"some"))).unwrap();
    sender.send(Err(std::io::Error::other("the browser went away"))).unwrap();
    assert_eq!(plainly(answered(sending).await).0, 400);
    settle().await;
    line.passes(u64::try_from(life()).unwrap() + 1).await;
    assert_eq!(line.status(&failed).await.unwrap(), json!({"state": "failed"}));
    assert_eq!(line.status(&unused).await.unwrap(), json!({"state": "expired"}));
    // Hidden on its computer: the state of neither is told.
    line.machine.hide();
    is_told_as_nothing(&line, &failed).await;
    is_told_as_nothing(&line, &unused).await;
    // Shown again: told again.
    line.machine.store().clear_mark(Mark::Hidden, &line.machine.session).unwrap();
    line.passes(61).await;
    assert_eq!(line.status(&failed).await.unwrap(), json!({"state": "failed"}));
    assert_eq!(line.status(&unused).await.unwrap(), json!({"state": "expired"}));
}

#[tokio::test(start_paused = true)]
async fn the_state_of_an_upload_is_told_for_the_connection_that_made_it_and_for_no_other() {
    let line = line("far-up-maker").await;
    let (_, request) = line.made_upload().await;
    let other = Caller::connection("other", Level::Full).with_connection_id("c-other");
    let input = json!({"action": "status", "request": request});
    let refused = line.bench.remote.dispatcher().call(&other, "file_link", input).await.unwrap_err();
    assert_eq!(refused.code, ErrorCode::NotFound);
    assert_eq!(line.status(&request).await.unwrap()["state"], "waiting");
}

#[tokio::test(start_paused = true)]
async fn a_computer_without_a_hub_tells_nothing_of_a_link_for_a_folder_of_another_one_and_opens_nothing() {
    // A link that nothing but a hub could have made, in a memory that has no hub: it opens nothing.
    let bench = bench("far-up-no-hub-link", OUTSIDE);
    let landed = Landed { folder: "/work/tenawa-received".to_string(), mark: json!({}) };
    let far = FarLanding::new("mb", "c-member", landed);
    let made = bench.remote.files().make_far_upload(
        secret::form_of(TICKET),
        "r1".to_string(),
        "c1",
        "t1",
        far,
        bench.remote.now(),
    );
    made.unwrap();
    let lang = Lang::of(&bench.settings());
    fill_the_count(&bench, WRONG_TICKETS_PER_MINUTE - 2);
    let shown = get(&bench.remote, &bench.settings(), &addresses(&bench), Some(TICKET)).await;
    assert_eq!(page_of(&shown), (404, page::link_gone(lang)));
    let pressed = crate::remote::files::put(
        &bench.remote,
        &bench.settings(),
        Some(TICKET),
        Some("a.txt"),
        whole(b"hello"),
    )
    .await;
    assert_eq!(page_of(&pressed), (404, page::link_gone(lang)));
    // Both were counted: the third is told to wait.
    let third = get(&bench.remote, &bench.settings(), &addresses(&bench), Some(TICKET)).await;
    assert!(matches!(third, Served::Wait { .. }));
    assert_eq!(bench.remote.files().state_of(TICKET), Some(State::Waiting), "not claimed");
    let input = json!({"action": "status", "request": "r1"});
    let refused = bench.remote.dispatcher().call(&app(), "file_link", input).await.unwrap_err();
    assert_eq!(refused.code, ErrorCode::NotFound);
}

#[tokio::test(start_paused = true)]
async fn the_page_of_this_computers_own_sessions_opens_nothing_for_a_link_for_a_folder_of_another_computer() {
    let bench = bench("far-up-look", OUTSIDE);
    let landed = Landed { folder: "/work/tenawa-received".to_string(), mark: json!({}) };
    let far = FarLanding::new("mb", "c-member", landed);
    let made = bench.remote.files().make_far_upload(
        secret::form_of(TICKET),
        "r1".to_string(),
        "c1",
        "t1",
        far,
        bench.remote.now(),
    );
    made.unwrap();
    let shown = look(&bench.remote, &bench.settings(), &addresses(&bench), Some(TICKET));
    assert_eq!(page_of(&shown), (404, page::link_gone(Lang::of(&bench.settings()))));
}

// ---- the button: the state of the computer before the claim (G28 = G13 for `PUT`) ----

/// The button of an upload pressed on a link that stays waiting: the page of an address that opens nothing,
/// counted, nothing asked of any computer, nothing claimed, every place free.
async fn put_claims_nothing(line: &Line, ticket: &str, state: &str) {
    let orders = line.wire.file_orders();
    fill_the_count(&line.bench, WRONG_TICKETS_PER_MINUTE - 1);
    let served = line.put_whole(ticket, "a.txt", b"hello").await;
    assert_eq!(page_of(&served), gone_page(&line.bench), "{state}: the last that is answered");
    let served = line.put_whole(ticket, "a.txt", b"hello").await;
    assert!(matches!(served, Served::Wait { .. }), "{state}: the first was counted");
    assert_eq!(line.state(ticket), Some(State::Waiting), "{state}: not claimed, so the link is as it was");
    assert_eq!(line.wire.file_orders(), orders, "{state}: nothing was asked of any computer");
    assert_eq!(line.hub.open_transfers(), 0, "{state}");
    assert!(
        (0..MAX_TRANSFERS).map(|_| line.bench.remote.files().slot()).all(|place| place.is_some()),
        "{state}"
    );
    assert!(!line.bench.log().contains("file transfer ended"), "{state}");
}

#[tokio::test(start_paused = true)]
async fn the_button_of_an_upload_for_a_computer_that_is_known_not_to_carry_files_claims_nothing_and_the_same_link_takes_the_file_later()
 {
    for state in ["out of reach", "no word"] {
        let line = line(&format!("far-up-button-{}", state.replace(' ', "-"))).await;
        let (ticket, request) = line.made_upload().await;
        if state == "out of reach" {
            line.wire.cut(true);
            line.until(FileCarry::OutOfReach).await;
        } else {
            line.wire.no_word.store(true, Ordering::SeqCst);
            line.until(FileCarry::NoWord).await;
        }
        put_claims_nothing(&line, &ticket, state).await;
        // Joined again: the same link takes the file.
        line.wire.cut(false);
        line.wire.no_word.store(false, Ordering::SeqCst);
        line.until(FileCarry::Yes).await;
        line.passes(61).await;
        assert_eq!(plainly(line.put_whole(&ticket, "a.txt", b"hello").await), (201, RECEIVED), "{state}");
        settle().await;
        assert_eq!(line.status(&request).await.unwrap()["state"], "received", "{state}");
        assert_eq!(names_of(&line.received()).len(), 1, "{state}");
    }
}

#[tokio::test(start_paused = true)]
async fn the_button_of_an_upload_for_a_computer_that_was_replaced_under_its_name_claims_nothing_and_hands_nothing_to_the_new_one()
 {
    let (line, ticket, _, handed) = replaced_with_an_upload("far-up-replaced-button").await;
    put_claims_nothing(&line, &ticket, "replaced").await;
    assert_eq!(
        *handed.lock().unwrap(),
        Vec::<Value>::new(),
        "nothing was handed to the computer that has the name now"
    );
}

#[tokio::test(start_paused = true)]
async fn the_button_of_an_upload_for_a_computer_never_joined_or_not_heard_from_claims_nothing() {
    for (state, expected) in [("never joined", FileCarry::OutOfReach), ("not heard", FileCarry::NotHeard)] {
        let raw = raw(&format!("far-up-button-{}", state.replace(' ', "-"))).await;
        let ticket = raw.upload_link();
        if state == "not heard" {
            raw.hello().await;
        }
        assert_eq!(raw.hub.can_carry_files("mb"), expected, "{state}");
        let lang = Lang::of(&raw.bench.settings());
        fill_the_count(&raw.bench, WRONG_TICKETS_PER_MINUTE - 1);
        assert_eq!(
            page_of(&raw.put_whole().await),
            (404, page::link_gone(lang)),
            "{state}: the last that is answered"
        );
        assert!(matches!(raw.put_whole().await, Served::Wait { .. }), "{state}: the first was counted");
        assert_eq!(raw.state(), Some(State::Waiting), "{state}: not claimed");
        assert!(
            raw.bench.remote.files().peek(&secret::form_of(&ticket), raw.bench.remote.now()).is_some(),
            "{state}"
        );
        assert!(raw.places_are_free(), "{state}");
        assert_eq!(raw.hub.open_transfers(), 0, "{state}");
    }
}

#[tokio::test(start_paused = true)]
async fn a_link_that_another_request_took_between_the_look_and_the_claim_opens_nothing_for_the_second() {
    let line = line("far-up-claimed-meanwhile").await;
    let (ticket, request) = line.made_upload().await;
    let (remote, form) = (line.bench.remote.clone(), secret::form_of(&ticket));
    // Another request takes the link after this one looked at it.
    crate::remote::files::far_upload::BETWEEN_THE_LOOK_AND_THE_CLAIM.with(|hook| {
        *hook.borrow_mut() = Some(Box::new(move || {
            assert!(remote.files().claim(&form, remote.now(), Direction::Upload).is_some());
        }));
    });
    fill_the_count(&line.bench, WRONG_TICKETS_PER_MINUTE - 1);
    assert_eq!(
        page_of(&line.put_whole(&ticket, "a.txt", b"hello").await),
        gone_page(&line.bench),
        "the last answered"
    );
    assert!(matches!(line.get(&ticket).await, Served::Wait { .. }), "the first was counted");
    assert_eq!(line.wire.file_orders(), ["file_landing"], "nothing was asked of the computer");
    assert_eq!(line.hub.open_transfers(), 0);
    assert!((0..MAX_TRANSFERS).map(|_| line.bench.remote.files().slot()).all(|place| place.is_some()));
    assert_eq!(line.status(&request).await.unwrap()["state"], "receiving", "the other request holds it");
}

#[tokio::test(start_paused = true)]
async fn upload_links_for_a_joined_computer_count_like_the_others_and_live_ten_minutes() {
    let line = line("far-up-count").await;
    let mut tickets = Vec::new();
    for _ in 0..MAX_FILE_LINKS {
        tickets.push(line.made_upload().await.0);
    }
    let refused = line.make_upload().await.unwrap_err();
    assert_eq!(refused.code, ErrorCode::SlowDown, "{refused:?}");
    assert_eq!(refused.to_json()["retry_after_s"], life());
    assert_eq!(line.bench.remote.files().kept(), MAX_FILE_LINKS);
    // Half of the ten minutes: it opens. Past them: the page of an address that opens nothing.
    line.passes(300).await;
    assert!(matches!(line.get(&tickets[0]).await, Served::UploadPage(_)));
    line.passes(301).await;
    assert_eq!(page_of(&line.get(&tickets[0]).await), gone_page(&line.bench));
    // And room is made for a new one.
    assert!(line.make_upload().await.is_ok());
}

#[tokio::test(start_paused = true)]
async fn the_place_comes_first_then_the_declared_length_and_only_then_the_link_is_looked_at() {
    let line = line("far-up-place").await;
    let (ticket, _) = line.made_upload().await;
    let held: Vec<_> = (0..MAX_TRANSFERS).map(|_| line.bench.remote.files().slot()).collect();
    assert!(held.iter().all(Option::is_some));
    // No free place: told to wait, whatever else is wrong with the request.
    let (_keep, nothing) = fed(Some(0));
    assert!(matches!(finished(line.puts(&ticket, Some("a.txt"), nothing)).await, Served::Busy));
    assert!(matches!(line.put_whole(&ticket, "a.txt", b"hello").await, Served::Busy));
    assert_eq!(line.state(&ticket), Some(State::Waiting), "the link still waits");
    assert_eq!(line.wire.file_orders(), ["file_landing"], "nothing was asked of the computer");
    drop(held);
    assert_eq!(
        plainly(line.put_whole(&ticket, "a.txt", b"hello").await),
        (201, RECEIVED),
        "the same link goes"
    );
}

// ---- after the claim, whatever goes wrong ends the link (G28 = G27 for `PUT`) ----

/// A far upload by hand: the standing question held, a link for a folder of `t1` of `mb`, the button pressed with a
/// body that the test feeds, and the take order that the computer was handed: `(the answer of the button, the
/// sender of the body, the order)`.
async fn upload_by_hand(
    raw: &Raw,
    declared: Option<u64>,
) -> (tokio::task::JoinHandle<Served>, Sender, Value) {
    raw.hello().await;
    let held = raw.asks(true);
    tokio::time::sleep(Duration::from_millis(100)).await;
    raw.upload_link();
    raw.bench.pass(7);
    let (sender, body) = fed(declared);
    let pressed = raw.puts_with(body);
    let order = the_order(&held.await.unwrap());
    assert_eq!(order["order"]["kind"], "file_take", "{order}");
    // The computer goes on asking, as a joined computer does: it stays in reach while it takes the file.
    let (hub, key) = (raw.hub.clone(), raw.key.clone());
    tokio::spawn(async move {
        loop {
            let body = json!({"kind": "wait", "can": ["files1"]});
            hub.receive(Packet { key: Some(key.clone()), body }).await;
        }
    });
    (pressed, sender, order)
}

#[tokio::test(start_paused = true)]
async fn a_take_order_that_was_not_sent_ends_the_link_and_frees_the_place() {
    let raw = raw("far-up-g28-not-sent").await;
    // The computer is there for the grace after its last question, and no question of it is held.
    raw.hello().await;
    raw.asks(true).await.unwrap();
    raw.upload_link();
    fill_the_count(&raw.bench, WRONG_TICKETS_PER_MINUTE - 1);
    let (_sender, body) = fed(Some(5));
    let pressed = raw.puts_with(body);
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(raw.state(), Some(State::Claimed), "the order waits for the computer's next question");
    // It does not come back: the order that was never handed over fails as not sent.
    tokio::time::sleep(Duration::from_secs(5)).await;
    assert_eq!(plainly(finished(pressed).await), (503, NOT_SAVED));
    assert_eq!(raw.state(), Some(State::Failed), "the link is over and not left claimed");
    assert!(raw.places_are_free());
    assert_eq!(raw.hub.open_transfers(), 0);
    assert!(!raw.counted_since(), "uncounted: nothing is told of why");
    // Back, it is handed nothing: the order was not kept.
    raw.hello().await;
    let again = raw.asks(true).await.unwrap();
    assert_eq!(again["reply"]["orders"], json!([]), "{again}");
}

#[tokio::test(start_paused = true)]
async fn a_take_order_that_was_handed_over_and_never_answered_with_no_stream_ends_the_link_and_frees_the_place()
 {
    let raw = raw("far-up-g28-no-stream").await;
    fill_the_count(&raw.bench, WRONG_TICKETS_PER_MINUTE - 1);
    let (pressed, _sender, order) = upload_by_hand(&raw, Some(5)).await;
    // It is told the session, where the file may land and the mark as the landing answered them, the name as
    // the header held it, the length promised, the age of the address, and the time the transfer has left.
    assert_eq!(order["order"]["session"], "t1");
    assert_eq!(order["order"]["folder"], "/somewhere/tenawa-received");
    assert_eq!(order["order"]["mark"], json!({"opaque": true}));
    assert_eq!(order["order"]["name"], "a.txt");
    assert_eq!(order["order"]["declared"], 5);
    assert_eq!(order["order"]["age_s"], 7, "whole seconds since the link was made, by this computer's clock");
    assert!(order["order"]["left_ms"].as_u64().unwrap() <= 300_000);
    let number = order["order"]["transfer"].as_str().unwrap().to_string();
    assert_eq!(number.len(), 32);
    assert_ne!(number, TICKET);
    // The computer never dials the stream: it is waited for the time of a short question.
    let began = tokio::time::Instant::now();
    let served = finished(pressed).await;
    let waited = began.elapsed();
    assert!(
        waited >= Duration::from_secs(10) && waited < Duration::from_secs(11),
        "the stream is waited for the time of a short question: {waited:?}"
    );
    assert_eq!(plainly(served), (503, NOT_SAVED));
    assert_eq!(raw.state(), Some(State::Failed));
    assert!(raw.places_are_free());
    settle().await;
    assert_eq!(raw.hub.open_transfers(), 0, "the hub's handle was let go of");
    assert!(!raw.counted_since(), "uncounted");
}

#[tokio::test(start_paused = true)]
async fn a_computer_that_says_the_session_is_not_in_sight_to_the_take_order_is_counted_and_any_other_refusal_is_not()
 {
    for (what, refusal, counted) in [
        (
            "not found",
            ToolError::new(ErrorCode::NotFound, "There is no such session on this computer."),
            true,
        ),
        ("invalid", ToolError::new(ErrorCode::InvalidInput, "That is not a mark."), false),
        ("internal", ToolError::new(ErrorCode::Internal, "Something."), false),
    ] {
        let raw = raw(&format!("far-up-g28-refused-{}", what.replace(' ', "-"))).await;
        fill_the_count(&raw.bench, WRONG_TICKETS_PER_MINUTE - 1);
        let (pressed, _sender, order) = upload_by_hand(&raw, Some(5)).await;
        let began = tokio::time::Instant::now();
        raw.answers(order["id"].as_u64().unwrap(), json!({"error": refusal.to_json()})).await;
        let served = finished(pressed).await;
        assert!(
            began.elapsed() < Duration::from_secs(5),
            "{what}: answered when the computer refused, not when the stream did not come"
        );
        if counted {
            assert_eq!(page_of(&served), (404, page::link_gone(Lang::of(&raw.bench.settings()))), "{what}");
        } else {
            assert_eq!(plainly(served), (503, NOT_SAVED), "{what}");
        }
        assert_eq!(raw.state(), Some(State::Failed), "{what}: over");
        assert!(raw.places_are_free(), "{what}");
        assert_eq!(
            raw.counted_since(),
            counted,
            "{what}: counted only when the session is out of sight there"
        );
        settle().await;
        assert_eq!(raw.hub.open_transfers(), 0, "{what}");
    }
}

#[tokio::test(start_paused = true)]
async fn a_file_that_a_computer_says_it_saved_when_nobody_said_put_it_is_not_a_received_file() {
    let raw = raw("far-up-g28-saved-unasked").await;
    let (pressed, _sender, order) = upload_by_hand(&raw, Some(5)).await;
    let saved =
        json!({"name": "20260301-100000-a.txt", "path": "/somewhere/20260301-100000-a.txt", "bytes": 5});
    let began = tokio::time::Instant::now();
    raw.answers(order["id"].as_u64().unwrap(), json!({"ok": saved})).await;
    assert_eq!(plainly(finished(pressed).await), (503, NOT_SAVED));
    assert!(
        began.elapsed() < Duration::from_secs(5),
        "ended when the computer answered, not when the time ran out"
    );
    assert_eq!(raw.state(), Some(State::Failed));
    let told = raw.bench.remote.files().status(REQUEST, &raw.maker, raw.bench.remote.now()).unwrap();
    assert_eq!((told.state, told.received), ("failed", None));
    assert!(raw.places_are_free());
}

#[tokio::test(start_paused = true)]
async fn a_computer_that_goes_between_the_claim_and_the_opening_of_the_transfer_ends_the_link() {
    let line = line("far-up-g28-opening").await;
    let (ticket, request) = line.made_upload().await;
    let hub = line.hub.clone();
    // Between the look at the link and its claim (what a test can make happen there): the computer is removed.
    BETWEEN_THE_LOOK_AND_THE_CHANGE
        .with(|hook| *hook.borrow_mut() = Some(Box::new(move || hub.removed("mb"))));
    fill_the_count(&line.bench, WRONG_TICKETS_PER_MINUTE - 1);
    let served = finished(line.puts(&ticket, Some("a.txt"), whole(b"hello"))).await;
    assert_eq!(plainly(served), (503, NOT_SAVED));
    assert_eq!(line.state(&ticket), Some(State::Failed), "the link is over and not left claimed");
    assert!((0..MAX_TRANSFERS).map(|_| line.bench.remote.files().slot()).all(|place| place.is_some()));
    assert_eq!(line.hub.open_transfers(), 0);
    assert_eq!(line.wire.file_orders(), ["file_landing"], "no take order was handed");
    assert!(
        !matches!(
            wrong(&line.bench.remote, Lang::of(&line.bench.settings()), line.bench.remote.now()),
            Served::Wait { .. }
        ),
        "uncounted"
    );
    let told = line.bench.remote.files().status(&request, &line.maker, line.bench.remote.now()).unwrap();
    assert_eq!(told.state, "failed");
}

// ---- the end of a far upload by hand: what the computer says and what the main computer answers (G20) ----

/// The computer dials the stream of the transfer, reads what the main computer sends until the end, and says
/// how many bytes the body held: the answer of the hub, `put` or not.
async fn reads_and_says_the_end(raw: &Raw, order: &Value, claims: Option<u64>) -> (Vec<u8>, bool) {
    let number = order["order"]["transfer"].as_str().unwrap();
    let Seat::Give { mut pieces, .. } = raw.hub.open_stream(Some(raw.key.clone()), number).await.unwrap()
    else {
        panic!("not a stream that goes down")
    };
    let mut got = Vec::new();
    while let Some(piece) = pieces.next().await {
        got.extend_from_slice(&piece.unwrap());
    }
    let bytes = claims.unwrap_or(got.len() as u64);
    let said = raw.say(json!({"kind": "ended", "transfer": number, "bytes": bytes})).await;
    assert_eq!(said["ok"], true, "{said}");
    (got, said["reply"]["put"].as_bool().unwrap())
}

#[tokio::test(start_paused = true)]
async fn a_body_that_ended_whole_with_the_count_the_computer_holds_is_put_and_what_the_computer_saved_is_what_status_tells()
 {
    let raw = raw("far-up-end-yes").await;
    let (pressed, sender, order) = upload_by_hand(&raw, Some(10)).await;
    sender.send(Ok(Bytes::from_static(b"01234"))).unwrap();
    sender.send(Ok(Bytes::from_static(b"56789"))).unwrap();
    drop(sender);
    let (got, put_it) = reads_and_says_the_end(&raw, &order, None).await;
    assert_eq!((got.as_slice(), put_it), (b"0123456789".as_slice(), true));
    // The take order is answered when the file is in place: what it says is what is kept.
    let saved =
        json!({"name": "20260301-100007-a.txt", "path": "/somewhere/20260301-100007-a.txt", "bytes": 10});
    raw.answers(order["id"].as_u64().unwrap(), json!({"ok": saved})).await;
    assert_eq!(plainly(finished(pressed).await), (201, RECEIVED));
    assert_eq!(raw.state(), Some(State::Done));
    let told = raw.bench.remote.files().status(REQUEST, &raw.maker, raw.bench.remote.now()).unwrap();
    assert_eq!(told.state, "received");
    assert_eq!(
        told.received,
        Some(Received {
            path: PathBuf::from("/somewhere/20260301-100007-a.txt"),
            name: "20260301-100007-a.txt".to_string(),
            bytes: 10
        })
    );
    assert!(raw.places_are_free());
    settle().await;
    assert_eq!(raw.hub.open_transfers(), 0);
}

#[tokio::test(start_paused = true)]
async fn a_count_that_is_not_what_the_main_computer_sent_is_dropped_and_ends_the_link() {
    let raw = raw("far-up-end-count").await;
    let (pressed, sender, order) = upload_by_hand(&raw, Some(10)).await;
    sender.send(Ok(Bytes::from_static(b"0123456789"))).unwrap();
    drop(sender);
    let (_, put_it) = reads_and_says_the_end(&raw, &order, Some(11)).await;
    assert!(!put_it, "eleven bytes were not sent");
    // The link is over at once: the answer of the computer to the order does not matter.
    assert_eq!(plainly(finished(pressed).await), (503, NOT_SAVED));
    assert_eq!(raw.state(), Some(State::Failed));
    assert!(raw.places_are_free());
}

#[tokio::test(start_paused = true)]
async fn a_body_that_broke_is_refused_and_ends_the_link_and_is_never_put_whatever_the_computer_says() {
    let raw = raw("far-up-end-broke").await;
    let (pressed, sender, order) = upload_by_hand(&raw, None).await;
    assert_eq!(order["order"]["declared"], Value::Null, "no length was promised");
    // The computer dials the stream: the body is read once it has.
    let number = order["order"]["transfer"].as_str().unwrap();
    let Seat::Give { mut pieces, .. } = raw.hub.open_stream(Some(raw.key.clone()), number).await.unwrap()
    else {
        panic!("not a stream that goes down")
    };
    sender.send(Ok(Bytes::from_static(b"01234"))).unwrap();
    sender.send(Err(std::io::Error::other("the browser went away"))).unwrap();
    assert_eq!(plainly(finished(pressed).await), (400, NOTHING_TO_SAVE));
    assert_eq!(raw.state(), Some(State::Failed));
    assert!(raw.places_are_free());
    // What the computer reads is cut or ended short, and it says an end with the bytes that came: no.
    while pieces.next().await.is_some() {}
    let said = raw.say(json!({"kind": "ended", "transfer": number, "bytes": 5})).await;
    assert_eq!(said["reply"]["put"], false, "{said}");
}

// ---- the asker (G20, G21) ----

/// A far upload claimed and under way as `receive_far` has it up to the end of the body, with the question that
/// the transfer is asked: `(its hold, what it shares)`.
async fn claimed_for_asking(
    line: &Line,
    ticket: &str,
    in_sight: impl Fn() -> bool + Send + Sync + 'static,
) -> (Pressing, Arc<FarPut>) {
    let remote = &line.bench.remote;
    let form = secret::form_of(ticket);
    assert!(remote.files().claim(&form, remote.now(), Direction::Upload).is_some());
    let ending = Ending::of(remote, form, Direction::Upload);
    let pressing = Transfer::begin(remote.files().slot().unwrap(), ending, in_sight);
    let shared = Arc::new(FarPut::new(pressing.transfer().clone()));
    (pressing, shared)
}

fn saved_of(name: &str, bytes: u64) -> tenawa_link::wire::Saved {
    tenawa_link::wire::Saved { name: name.to_string(), path: format!("/somewhere/{name}"), bytes }
}

#[tokio::test(start_paused = true)]
async fn the_asker_says_yes_for_a_body_that_ended_whole_and_the_file_is_received_when_the_take_order_says_so()
{
    let line = line("far-up-asker-yes").await;
    let (ticket, request) = line.made_upload().await;
    let (_pressing, shared) = claimed_for_asking(&line, &ticket, || true).await;
    shared.ended_whole(10);
    assert!(FarAsker(shared.clone()).ended(10).await);
    assert_eq!(
        line.state(&ticket),
        Some(State::Claimed),
        "a yes is not the end: the answer of the take order is"
    );
    shared.conclude(Some(saved_of("20260301-100000-a.txt", 10)));
    assert_eq!(line.state(&ticket), Some(State::Done));
    let told = line.bench.remote.files().status(&request, &line.maker, line.bench.remote.now()).unwrap();
    assert_eq!((told.state, told.received.map(|received| received.bytes)), ("received", Some(10)));
}

#[tokio::test(start_paused = true)]
async fn the_asker_says_yes_only_to_the_count_that_the_writer_sent_and_ends_the_link_when_it_says_no() {
    for claimed in [9, 11, 0, u64::MAX] {
        let line = line(&format!("far-up-asker-count-{claimed}")).await;
        let (ticket, _) = line.made_upload().await;
        let (_pressing, shared) = claimed_for_asking(&line, &ticket, || true).await;
        shared.ended_whole(10);
        assert!(!FarAsker(shared.clone()).ended(claimed).await, "{claimed}");
        assert_eq!(line.state(&ticket), Some(State::Failed), "{claimed}: the link is over");
    }
}

#[tokio::test(start_paused = true)]
async fn the_asker_says_no_when_the_writer_did_not_end_whole_whatever_the_count() {
    let line = line("far-up-asker-not-whole").await;
    let (ticket, _) = line.made_upload().await;
    let (_pressing, shared) = claimed_for_asking(&line, &ticket, || true).await;
    // Nothing was recorded: the body broke, or was cut, and the stream ended cleanly on the computer's side.
    assert!(!FarAsker(shared.clone()).ended(0).await);
    assert!(!FarAsker(shared.clone()).ended(10).await);
    assert_eq!(line.state(&ticket), Some(State::Failed));
}

#[tokio::test(start_paused = true)]
async fn the_asker_takes_the_end_out_of_the_transfer_before_it_asks_whether_the_transfer_is_wanted() {
    let line = line("far-up-asker-order").await;
    let (ticket, _) = line.made_upload().await;
    let cell: Arc<std::sync::OnceLock<Arc<Transfer>>> = Arc::default();
    let seen = Arc::new(AtomicBool::new(false));
    let (looking, noted) = (cell.clone(), seen.clone());
    let (pressing, shared) = claimed_for_asking(&line, &ticket, move || {
        // Asked: is the end of the transfer taken already? (A transfer whose end is taken is not under way.)
        let transfer = looking.get().unwrap();
        noted.store(!transfer.under_way(std::task::Waker::noop()), Ordering::SeqCst);
        true
    })
    .await;
    cell.set(pressing.transfer().clone()).ok();
    shared.ended_whole(10);
    assert!(FarAsker(shared.clone()).ended(10).await);
    assert!(seen.load(Ordering::SeqCst), "the end was taken when the link and its maker were asked");
}

#[tokio::test(start_paused = true)]
async fn the_asker_says_no_and_ends_the_link_when_the_transfer_is_not_wanted_any_more() {
    for how in ["the link is forgotten", "the maker is revoked"] {
        let line = line(&format!("far-up-asker-{}", how.replace(' ', "-"))).await;
        let (ticket, request) = line.made_upload().await;
        let found = kept(&line, &ticket).unwrap();
        let asked = crate::remote::files::far_upload::still_admitted_question(&line.bench.remote, &found);
        let (_pressing, shared) = claimed_for_asking(&line, &ticket, asked).await;
        shared.ended_whole(10);
        if how == "the link is forgotten" {
            line.bench.remote.connection_gone(&line.maker);
        } else {
            assert!(line.bench.remote.store().revoke_connection(&line.maker).unwrap());
        }
        assert!(!FarAsker(shared.clone()).ended(10).await, "{how}");
        assert_eq!(
            line.bench.log().matches("file transfer ended: upload").count(),
            1,
            "{how}: the transfer ended"
        );
        let told = line.bench.remote.files().status(&request, &line.maker, line.bench.remote.now());
        if how == "the link is forgotten" {
            assert!(told.is_none(), "{how}");
        } else {
            assert_eq!(told.unwrap().state, "failed", "{how}");
        }
    }
}

#[tokio::test(start_paused = true)]
async fn the_asker_says_no_to_a_transfer_that_something_else_ended_first() {
    let line = line("far-up-asker-ended-before").await;
    let (ticket, _) = line.made_upload().await;
    let (pressing, shared) = claimed_for_asking(&line, &ticket, || true).await;
    shared.ended_whole(10);
    // The clock, the watch or the request that went away got there first.
    pressing.transfer().end(false);
    assert!(!FarAsker(shared.clone()).ended(10).await);
    assert_eq!(line.state(&ticket), Some(State::Failed));
}

#[tokio::test(start_paused = true)]
async fn the_end_that_was_taken_for_a_yes_is_not_held_by_the_future_of_the_asker() {
    let line = line("far-up-asker-cut").await;
    let (ticket, _) = line.made_upload().await;
    let (_pressing, shared) = claimed_for_asking(&line, &ticket, || true).await;
    shared.ended_whole(10);
    // The hub drops the future at the time of a short question: here it is dropped without a look.
    let asker = FarAsker(shared.clone());
    let asking = asker.ended(10);
    drop(asking);
    shared.conclude(Some(saved_of("20260301-100000-a.txt", 10)));
    assert_eq!(line.state(&ticket), Some(State::Done), "whoever concludes holds the end");
}

#[tokio::test(start_paused = true)]
async fn an_end_that_was_taken_and_is_never_concluded_leaves_the_link_failed_and_not_claimed() {
    let line = line("far-up-asker-dropped").await;
    let (ticket, _) = line.made_upload().await;
    let (pressing, shared) = claimed_for_asking(&line, &ticket, || true).await;
    shared.ended_whole(10);
    assert!(FarAsker(shared.clone()).ended(10).await);
    drop(pressing);
    assert_eq!(line.state(&ticket), Some(State::Claimed), "the end is held: a dropped request ends nothing");
    drop(shared);
    assert_eq!(
        line.state(&ticket),
        Some(State::Failed),
        "the one that holds the end is gone: no path leaves it claimed"
    );
}

// ---- the answer of the take order is the authority (G25) ----

#[tokio::test(start_paused = true)]
async fn a_lost_answer_of_the_take_order_makes_the_link_failed_and_not_receiving_for_ever() {
    let line = line("far-up-g25").await;
    let (ticket, _) = line.made_upload().await;
    line.wire.lose_answers.store(true, Ordering::SeqCst);
    let sending = line.puts(&ticket, Some("a.txt"), whole(b"hello"));
    // The file is put there and the answer is lost: the transfer's own time passes, and the link is still
    // `receiving` (the end is taken: the clock finds it ended and does nothing).
    tokio::time::sleep(TRANSFER_TIME + Duration::from_secs(5)).await;
    assert_eq!(line.state(&ticket), Some(State::Claimed), "waiting for the answer of the order");
    assert!(!sending.is_finished());
    // The order is answered at the end of the time it has: the time the transfer had left and a short question.
    let served = finished(sending).await;
    assert_eq!(plainly(served), (503, NOT_SAVED));
    assert_eq!(line.state(&ticket), Some(State::Failed), "not `receiving` for ever");
    assert_eq!(line.hub.open_transfers(), 0);
    assert_eq!(
        line.bench.log().matches("file transfer ended: upload, 5 bytes").count(),
        1,
        "{}",
        line.bench.log()
    );
    // The file IS there: `failed` says that the main computer was not told that it is.
    assert_eq!(names_of(&line.received()).len(), 1, "{:?}", names_of(&line.received()));
}

#[tokio::test(start_paused = true)]
async fn what_the_computer_answers_to_the_take_order_decides_whether_a_file_is_received() {
    // A yes was said and the order is refused after it (the computer gave the end up meanwhile): failed.
    let raw = raw("far-up-g25-refused-after-yes").await;
    let (pressed, sender, order) = upload_by_hand(&raw, Some(5)).await;
    sender.send(Ok(Bytes::from_static(b"01234"))).unwrap();
    drop(sender);
    let (_, put_it) = reads_and_says_the_end(&raw, &order, None).await;
    assert!(put_it);
    let refusal = ToolError::new(ErrorCode::Timeout, "The transfer did not end within its time.");
    raw.answers(order["id"].as_u64().unwrap(), json!({"error": refusal.to_json()})).await;
    assert_eq!(plainly(finished(pressed).await), (503, NOT_SAVED));
    assert_eq!(raw.state(), Some(State::Failed));
    let told = raw.bench.remote.files().status(REQUEST, &raw.maker, raw.bench.remote.now()).unwrap();
    assert_eq!((told.state, told.received), ("failed", None));
}

// ---- a transfer under way: what ends it, and what is let go of (G32) ----

/// A far upload under way: the link is claimed, 100 000 bytes have been written into a piece there, and the
/// sender has more to say: `(line, ticket, request, the sender, the answer of the button)`.
async fn upload_under_way_far(name: &str) -> (Line, String, String, Sender, tokio::task::JoinHandle<Served>) {
    let line = line(name).await;
    let (ticket, request) = line.made_upload().await;
    let (sender, body) = fed(None);
    let sending = line.puts(&ticket, Some("under-way.bin"), body);
    sender.send(Ok(Bytes::from(pattern(100_000)))).unwrap();
    let folder = line.received();
    until("a piece of 100000 bytes there", || {
        names_of(&folder).into_iter().any(|name| {
            name.starts_with(".part-")
                && std::fs::metadata(folder.join(&name)).is_ok_and(|m| m.len() == 100_000)
        })
    })
    .await;
    assert_eq!(line.state(&ticket), Some(State::Claimed), "under way");
    assert_eq!(line.hub.open_transfers(), 1, "the hub holds the transfer while it is under way");
    assert_eq!(line.status(&request).await.unwrap(), json!({"state": "receiving"}));
    (line, ticket, request, sender, sending)
}

/// Whether no piece is left in the folder there (a piece that is not put in place is removed in the blocking
/// pool, a moment after the run that had it).
async fn no_piece_is_left(line: &Line) {
    let folder = line.received();
    until("the piece there is gone", || !names_of(&folder).iter().any(|name| name.starts_with(".part-")))
        .await;
}

#[tokio::test(start_paused = true)]
async fn a_far_upload_is_cut_within_the_watch_interval_when_its_link_is_forgotten_with_its_connection() {
    let (line, ticket, _, _sender, sending) = upload_under_way_far("far-up-g32-forgotten").await;
    // As long as nothing changed, it goes on.
    tokio::time::advance(WATCH_EVERY * 3).await;
    settle().await;
    assert_eq!((line.state(&ticket), line.hub.open_transfers()), (Some(State::Claimed), 1));
    line.bench.remote.connection_gone(&line.maker);
    tokio::time::advance(WATCH_EVERY + Duration::from_secs(1)).await;
    settle().await;
    assert!(line.state(&ticket).is_none(), "the link went with its connection");
    assert_eq!(line.hub.open_transfers(), 0, "let go of at the moment the transfer ended");
    assert_eq!(plainly(answered(sending).await), (503, NOT_SAVED));
    no_piece_is_left(&line).await;
    assert_eq!(line.bench.log().matches("file transfer ended").count(), 1, "{}", line.bench.log());
}

#[tokio::test(start_paused = true)]
async fn a_far_upload_is_cut_within_the_watch_interval_when_its_maker_is_revoked() {
    let (line, ticket, _, _sender, sending) = upload_under_way_far("far-up-g32-revoked").await;
    tokio::time::advance(WATCH_EVERY * 3).await;
    settle().await;
    assert_eq!(
        (line.state(&ticket), line.hub.open_transfers()),
        (Some(State::Claimed), 1),
        "admitted: it goes on"
    );
    assert!(line.bench.remote.store().revoke_connection(&line.maker).unwrap());
    assert!(line.bench.remote.files().holds(&secret::form_of(&ticket)), "the memory still keeps the link");
    tokio::time::advance(WATCH_EVERY + Duration::from_secs(1)).await;
    settle().await;
    assert_eq!(line.state(&ticket), Some(State::Failed));
    assert_eq!(line.hub.open_transfers(), 0, "let go of at the moment the transfer ended");
    assert_eq!(plainly(answered(sending).await), (503, NOT_SAVED));
    no_piece_is_left(&line).await;
}

#[tokio::test(start_paused = true)]
async fn a_far_upload_is_cut_within_the_watch_interval_when_its_session_is_hidden_on_its_computer() {
    let (line, ticket, request, _sender, sending) = upload_under_way_far("far-up-g32-hidden").await;
    line.machine.hide();
    // The joined computer's own run sees it at its next look (every two seconds) and answers the take order.
    tokio::time::advance(WATCH_EVERY + Duration::from_secs(1)).await;
    until("the transfer to end", || line.state(&ticket) == Some(State::Failed)).await;
    settle().await;
    assert_eq!((line.state(&ticket), line.hub.open_transfers()), (Some(State::Failed), 0));
    // The computer said that the session is not in sight: the address opens nothing, counted as one that does not.
    assert_eq!(page_of(&answered(sending).await), gone_page(&line.bench));
    no_piece_is_left(&line).await;
    assert_eq!(
        line.bench.remote.files().status(&request, &line.maker, line.bench.remote.now()).unwrap().state,
        "failed"
    );
}

#[tokio::test(start_paused = true)]
async fn a_far_upload_whose_body_never_ends_is_cut_at_the_time_of_the_transfer_and_the_hub_lets_go() {
    let (line, ticket, request, _sender, sending) = upload_under_way_far("far-up-g32-time").await;
    // (The watch asks as often as it does; the clock is the transfer's own.)
    tokio::time::advance(TRANSFER_TIME + Duration::from_secs(1)).await;
    settle().await;
    assert_eq!((line.state(&ticket), line.hub.open_transfers()), (Some(State::Failed), 0));
    assert_eq!(plainly(answered(sending).await), (503, NOT_SAVED));
    no_piece_is_left(&line).await;
    assert_eq!(line.status(&request).await.unwrap()["state"], "failed");
}

#[tokio::test(start_paused = true)]
async fn a_request_that_goes_away_before_its_file_has_ended_ends_the_transfer_and_the_hub_lets_go() {
    let (line, ticket, request, _sender, sending) = upload_under_way_far("far-up-dropped").await;
    sending.abort();
    let _ = sending.await;
    settle().await;
    assert_eq!((line.state(&ticket), line.hub.open_transfers()), (Some(State::Failed), 0));
    no_piece_is_left(&line).await;
    assert_eq!(line.status(&request).await.unwrap()["state"], "failed");
    assert!((0..MAX_TRANSFERS).map(|_| line.bench.remote.files().slot()).all(|place| place.is_some()));
}

#[tokio::test(start_paused = true)]
async fn what_a_far_upload_came_to_is_concluded_when_the_request_that_waited_for_it_has_gone() {
    let raw = raw("far-up-outlives").await;
    let (pressed, sender, order) = upload_by_hand(&raw, Some(5)).await;
    sender.send(Ok(Bytes::from_static(b"01234"))).unwrap();
    drop(sender);
    // The body is whole and the end is taken (a yes was said); then the browser's request goes away.
    let (_, put_it) = reads_and_says_the_end(&raw, &order, None).await;
    assert!(put_it);
    pressed.abort();
    let _ = pressed.await;
    settle().await;
    assert_eq!(
        raw.state(),
        Some(State::Claimed),
        "a request that is dropped after the end was taken ends nothing"
    );
    assert!(!raw.places_are_free(), "the place is held until the answer of the order");
    let saved =
        json!({"name": "20260301-100007-a.txt", "path": "/somewhere/20260301-100007-a.txt", "bytes": 5});
    raw.answers(order["id"].as_u64().unwrap(), json!({"ok": saved})).await;
    settle().await;
    assert_eq!(raw.state(), Some(State::Done), "concluded by what is not the request");
    let told = raw.bench.remote.files().status(REQUEST, &raw.maker, raw.bench.remote.now()).unwrap();
    assert_eq!(told.received.map(|received| received.bytes), Some(5));
    assert!(raw.places_are_free());
    assert_eq!(raw.hub.open_transfers(), 0);
}

// ---- the state of an upload, as a near one's is (G23) ----

#[tokio::test(start_paused = true)]
async fn the_result_of_a_far_upload_is_kept_for_a_while_and_counts_for_nothing_as_a_near_one_is() {
    let line = line("far-up-g23").await;
    let (ticket, request) = line.made_upload().await;
    // The file comes five minutes after the link was made: the result is kept from the end of the
    // transfer, not from the end of the link's time.
    for _ in 0..10 {
        line.passes(30).await;
    }
    assert_eq!(plainly(line.put_whole(&ticket, "a.txt", b"hello").await), (201, RECEIVED));
    settle().await;
    let told = line.status(&request).await.unwrap();
    assert_eq!(told["state"], "received");
    // Over: it no longer counts toward the sixteen links alive, and is kept only for its result.
    assert_eq!(line.bench.remote.files().alive(line.bench.remote.now()), 0);
    for _ in 0..19 {
        line.passes(30).await;
    }
    line.bench.remote.files().sweep(line.bench.remote.now());
    assert_eq!(
        line.status(&request).await.unwrap(),
        told,
        "kept 570 s after its end, past the ten minutes of the link"
    );
    // Kept RESULT_KEPT_S (600) seconds after its end, and not longer.
    for _ in 0..2 {
        line.passes(30).await;
    }
    line.bench.remote.files().sweep(line.bench.remote.now());
    assert_eq!(line.bench.remote.files().kept(), 0);
    let refused = line.status(&request).await.unwrap_err();
    assert_eq!(refused.code, ErrorCode::NotFound);
}

#[test]
fn the_results_of_far_uploads_are_kept_as_those_of_near_ones_are_and_no_more_than_sixty_four() {
    let links = FileLinks::new();
    let landed = Landed { folder: "/work/tenawa-received".to_string(), mark: json!({}) };
    for number in 0..(MAX_RESULTS + 2) {
        let far = FarLanding::new("mb", "c-member", landed.clone());
        let form = format!("f{number}");
        links.make_far_upload(form.clone(), format!("r{number}"), "c1", "t1", far, at(0)).unwrap();
        assert!(links.claim(&form, at(1), Direction::Upload).is_some());
        links.finish(&form, End::Failed, at(2 + i64::try_from(number).unwrap()));
    }
    // Records kept only for their result: the oldest are forgotten first, and none counts as alive.
    assert_eq!(links.kept(), MAX_RESULTS);
    assert_eq!(links.alive(at(100)), 0);
    assert!(links.status("r0", "c1", at(100)).is_none() && links.status("r1", "c1", at(100)).is_none());
    assert!(links.status("r2", "c1", at(100)).is_some());
}

#[tokio::test(start_paused = true)]
async fn an_upload_nobody_used_is_told_as_expired_and_a_failed_one_as_failed() {
    let line = line("far-up-states").await;
    let (_, unused) = line.made_upload().await;
    let (ticket, failed) = line.made_upload().await;
    // A body that is dropped: the transfer failed.
    let (sender, body) = fed(None);
    let sending = line.puts(&ticket, Some("a.txt"), body);
    sender.send(Ok(Bytes::from_static(b"some"))).unwrap();
    sender.send(Err(std::io::Error::other("the browser went away"))).unwrap();
    assert_eq!(plainly(answered(sending).await).0, 400);
    settle().await;
    assert_eq!(line.status(&failed).await.unwrap(), json!({"state": "failed"}));
    assert_eq!(line.status(&unused).await.unwrap(), json!({"state": "waiting"}));
    line.passes(u64::try_from(life()).unwrap() + 1).await;
    assert_eq!(line.status(&unused).await.unwrap(), json!({"state": "expired"}));
    // A link that is over for its time answers `GET` and `PUT` as an address that opens nothing.
    assert_eq!(page_of(&line.get(&ticket).await), gone_page(&line.bench));
}

// ---- nothing of a ticket goes to the joined computer (G26), now for an upload ----

#[tokio::test(start_paused = true)]
async fn nothing_of_a_ticket_goes_to_the_joined_computer_for_an_upload_in_an_order_a_stream_or_an_end() {
    let line = line("far-up-g26").await;
    let (ticket, request) = line.made_upload().await;
    let form = secret::form_of(&ticket);
    assert!(matches!(line.get(&ticket).await, Served::UploadPage(_)));
    assert_eq!(plainly(line.put_whole(&ticket, "a.txt", &pattern(200_000)).await), (201, RECEIVED));
    settle().await;
    let all = line.wire.everything();
    // What the test looks through is whole: the landing order, the take order, the stream, the end, the answers.
    for known in ["file_landing", "file_take", &line.machine.session, "down ", "ended", "a.txt"] {
        assert!(all.contains(known), "{known} did not cross: {all}");
    }
    assert!(all.len() > 1000);
    assert!(!all.contains(&ticket), "the ticket crossed the line");
    assert!(!all.contains(&form), "the SHA-256 of the ticket crossed the line");
    // The request is not the ticket, and it is not an address: it did not cross either.
    assert!(!all.contains(&request), "the request crossed the line");
    // Nor is it in what either computer wrote down, or in the files of either.
    assert!(!line.bench.log().contains(&ticket) && !line.bench.log().contains(&form));
    for root in [&line.machine.root, &line.bench.root] {
        for file in files_below(root) {
            let content = std::fs::read(&file).unwrap_or_default();
            let text = String::from_utf8_lossy(&content);
            assert!(!text.contains(&ticket) && !text.contains(&form), "{} holds it", file.display());
        }
    }
}
