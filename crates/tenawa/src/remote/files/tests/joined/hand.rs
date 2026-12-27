//! Tests of the hand of a joined computer: what it looks at, what it opens for sending, and where a file
//! may land and how one is taken.

use super::*;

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
