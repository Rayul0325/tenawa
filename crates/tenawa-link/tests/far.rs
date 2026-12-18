#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
//! A file on the line: what a joined computer says it can do, the four orders
//! about files, the stream of one transfer in either direction, and what the
//! main computer's table of transfers holds. The joined computer's disk is a
//! fake hand, the line is no network, and time is the test's.

mod common;

use common::{FakeAsker, FakeHand, MAIN, MEMBER, World, app, breathe, pattern};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::Duration;
use tenawa_core::ErrorCode;
use tenawa_link::wire::{Looked, WireCaller};
use tenawa_link::{Entrance, FileCarry, MAX_PACKET_BYTES, MAX_STREAM_BYTES, Seat};
use tenawa_tools::Caller;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

const MIB: usize = 1024 * 1024;
const TRANSFER: Duration = Duration::from_secs(300);

fn caller() -> WireCaller {
    WireCaller::leaving(MAIN, &app())
}

/// A world with one joined computer that has a hand with `files` attached and
/// has said so.
async fn world_with(files: &[(&str, Vec<u8>)]) -> (World, Arc<FakeHand>) {
    let mut world = World::new();
    world.join(MEMBER);
    let hand = FakeHand::new();
    for (path, bytes) in files {
        hand.with_file(path, bytes.clone());
    }
    // Before its first question: it says the word with that one.
    world.member(MEMBER).attach(&hand);
    breathe().await;
    assert_eq!(world.hub.can_carry_files(MEMBER), FileCarry::Yes, "it said the word");
    (world, hand)
}

/// A download of `path` ordered and opened: the transfer and what was looked at.
async fn download_of(world: &World, path: &str) -> (tenawa_link::Download, Looked) {
    let looked = world.hub.file_look(MEMBER, caller(), "t1", path).await.unwrap();
    let download = world.hub.open_download(MEMBER, looked.size, TRANSFER).unwrap();
    (download, looked)
}

fn joined_key(world: &World) -> tenawa_store::Secret {
    world.member(MEMBER).key.clone()
}

// ---- acceptance ------------------------------------------------------------------

#[tokio::test(start_paused = true)]
async fn five_mebibytes_go_from_a_joined_computer_to_the_main_one_with_equal_bytes() {
    let bytes = pattern(5 * MIB + 123);
    assert!(bytes.len() > MAX_PACKET_BYTES, "more than a message of the line holds");
    let (world, _hand) = world_with(&[("out/big.bin", bytes.clone())]).await;

    let (download, looked) = download_of(&world, "out/big.bin").await;
    assert_eq!((looked.name.as_str(), looked.size), ("big.bin", bytes.len() as u64));
    download.send("t1", &looked, 4).await.unwrap();
    let mut reader = download.reader(Duration::from_secs(10)).await.unwrap();
    let mut got = Vec::new();
    reader.read_to_end(&mut got).await.unwrap();
    assert!(got == bytes, "the bytes are equal ({} of {})", got.len(), bytes.len());

    // One stream, dialled by the joined computer, and nothing else crossed as a file.
    let streams = world.member(MEMBER).line.streams.lock().unwrap().clone();
    assert_eq!(streams.len(), 1, "{streams:?}");
    assert_eq!(streams[0]["direction"], "up");
    assert_eq!(streams[0]["transfer"], download.number());
}

#[tokio::test(start_paused = true)]
async fn five_mebibytes_go_from_the_main_computer_to_a_joined_one_with_equal_bytes() {
    let bytes = pattern(5 * MIB + 7);
    let (world, hand) = world_with(&[]).await;

    let landed = world.hub.file_landing(MEMBER, caller(), "t1").await.unwrap();
    assert_eq!(landed.folder, "/work/tenawa-received");
    let asker = FakeAsker::saying(true);
    let upload = world.hub.open_upload(MEMBER, TRANSFER, asker.clone()).unwrap();
    let (saved, ()) =
        tokio::join!(upload.take("t1", &landed, "photo 1.jpg", Some(bytes.len() as u64), 0), async {
            let mut sink = upload.writer(Duration::from_secs(10)).await.unwrap();
            sink.write_all(&bytes).await.unwrap();
            sink.finish();
        });
    let saved = saved.unwrap();
    assert_eq!((saved.name.as_str(), saved.bytes), ("photo 1.jpg", bytes.len() as u64));
    let (name, written) = hand.disk.saved.lock().unwrap().clone().unwrap();
    assert_eq!(name, "photo 1.jpg");
    assert!(written == bytes, "the bytes are equal");
    assert_eq!(*asker.asked.lock().unwrap(), [bytes.len() as u64], "asked once, with what the body held");
    let streams = world.member(MEMBER).line.streams.lock().unwrap().clone();
    assert_eq!(streams.len(), 1);
    assert_eq!(streams[0]["direction"], "down");
}

#[tokio::test(start_paused = true)]
async fn the_two_short_orders_carry_who_asks_to_the_hand() {
    let (world, hand) = world_with(&[("out/a.png", vec![1, 2, 3])]).await;
    let looked = world.hub.file_look(MEMBER, caller(), "t1", "out/a.png").await.unwrap();
    assert_eq!(looked, Looked { name: "a.png".into(), size: 3, mark: json!({"path": "out/a.png"}) });
    world.hub.file_landing(MEMBER, caller(), "t9").await.unwrap();
    assert_eq!(hand.disk.called(), ["look:app:t1:out/a.png", "landing:app:t9"]);
    // A refusal of the hand is the answer.
    let missing = world.hub.file_look(MEMBER, caller(), "t1", "out/none.png").await.unwrap_err();
    assert_eq!(missing.code, ErrorCode::NotFound);
}

// ---- the word (G1 to G4) -----------------------------------------------------------

#[tokio::test(start_paused = true)]
async fn a_computer_that_does_not_say_the_word_is_never_handed_a_file_order() {
    let (world, hand) = world_with(&[("out/a.png", vec![1, 2, 3])]).await;
    let member = world.member(MEMBER);
    // Its question leaves the word out, whatever it has attached: an earlier version's.
    member.line.no_word.store(true, Ordering::SeqCst);
    world.pass(8).await;
    assert_eq!(world.hub.can_carry_files(MEMBER), FileCarry::NoWord);

    let started = tokio::time::Instant::now();
    let error = world.hub.file_look(MEMBER, caller(), "t1", "out/a.png").await.unwrap_err();
    assert_eq!(error.code, ErrorCode::Unsupported, "{error:?}");
    assert_eq!(world.hub.open_download(MEMBER, 3, TRANSFER).unwrap_err().code, ErrorCode::Unsupported);
    assert_eq!(
        world.hub.open_upload(MEMBER, TRANSFER, FakeAsker::saying(true)).unwrap_err().code,
        ErrorCode::Unsupported
    );
    assert_eq!(started.elapsed(), Duration::ZERO, "at once");
    world.pass(20).await;
    assert_eq!(member.line.file_orders_handed(), Vec::<String>::new(), "no file order was carried to it");
    assert_eq!(hand.disk.called(), Vec::<String>::new(), "and its hand was asked nothing");
    // The orders every version knows still reach it.
    assert_eq!(world.hub.mark_on(MEMBER, "t1", false).await.unwrap_err().code, ErrorCode::NotFound);
}

#[tokio::test(start_paused = true)]
async fn a_computer_says_the_word_only_while_a_hand_is_attached() {
    let mut world = World::new();
    world.join(MEMBER);
    breathe().await;
    let said = |world: &World| -> Vec<Vec<String>> {
        let carried = world.member(MEMBER).line.carried.lock().unwrap();
        carried
            .iter()
            .filter(|body| body["kind"] == "wait")
            .map(|body| {
                body.get("can").map(|can| serde_json::from_value(can.clone()).unwrap()).unwrap_or_default()
            })
            .collect()
    };
    // No hand: the question says nothing of the kind.
    world.pass(12).await;
    let before = said(&world);
    assert!(before.len() >= 2 && before.iter().all(Vec::is_empty), "{before:?}");
    assert_eq!(world.hub.can_carry_files(MEMBER), FileCarry::NoWord);

    // A hand is attached: the next question says the word.
    let hand = FakeHand::new();
    world.member(MEMBER).attach(&hand);
    world.pass(12).await;
    let after = said(&world);
    assert_eq!(after.last().unwrap(), &["files1".to_string()], "{after:?}");
    assert_eq!(world.hub.can_carry_files(MEMBER), FileCarry::Yes);

    // The hand is taken away again: it stops.
    world.member(MEMBER).link.set_hand(None);
    world.pass(12).await;
    let last = said(&world);
    assert!(last.last().unwrap().is_empty(), "{last:?}");
    assert_eq!(world.hub.can_carry_files(MEMBER), FileCarry::NoWord);
}

#[tokio::test(start_paused = true)]
async fn a_computer_that_lost_its_hand_after_it_said_the_word_answers_unsupported() {
    let (world, hand) = world_with(&[("out/a.png", vec![1])]).await;
    // Its question that is held now said the word; the hand goes before an order comes.
    world.member(MEMBER).link.set_hand(None);
    let error = world.hub.file_look(MEMBER, caller(), "t1", "out/a.png").await.unwrap_err();
    assert_eq!(error.code, ErrorCode::Unsupported, "{error:?}");
    assert_eq!(hand.disk.called(), Vec::<String>::new());
}

#[tokio::test(start_paused = true)]
async fn the_public_question_has_four_answers() {
    let mut world = World::new();
    assert_eq!(world.hub.can_carry_files(MEMBER), FileCarry::OutOfReach, "not joined");
    world.join(MEMBER);
    let hand = FakeHand::new();
    world.member(MEMBER).attach(&hand);
    breathe().await;
    assert_eq!(world.hub.can_carry_files(MEMBER), FileCarry::Yes);
    world.member(MEMBER).line.no_word.store(true, Ordering::SeqCst);
    world.pass(8).await;
    assert_eq!(world.hub.can_carry_files(MEMBER), FileCarry::NoWord);
    world.member(MEMBER).line.cut(true);
    world.pass(12).await;
    assert_eq!(world.hub.can_carry_files(MEMBER), FileCarry::OutOfReach, "not there");
    // Nothing is opened for a computer that is not there (it is known) or not known at all.
    let not_there = world.hub.open_download(MEMBER, 3, TRANSFER).unwrap_err();
    assert_eq!(not_there.code, ErrorCode::HostUnavailable, "{not_there:?}");
    let unknown = world.hub.open_download("nobody", 3, TRANSFER).unwrap_err();
    assert_eq!(unknown.code, ErrorCode::HostUnknown, "{unknown:?}");
}

// ---- who may open a stream, and which (G5 to G9) -----------------------------------

#[tokio::test(start_paused = true)]
async fn a_key_that_is_no_joined_computers_gets_no_stream_from_the_hub() {
    let (world, _hand) = world_with(&[("out/a.png", vec![1, 2, 3])]).await;
    let (download, _) = download_of(&world, "out/a.png").await;
    let a_connection = {
        let new =
            tenawa_store::NewConnection::Key { name: "bot".to_string(), level: tenawa_core::Level::Full };
        world.main.store.create_connection(new, world.main.context.now()).unwrap().1
    };
    for key in [None, Some(tenawa_store::Secret::new("tnw_0000")), Some(a_connection)] {
        let refusal = world.hub.open_stream(key, download.number()).await.unwrap_err();
        assert_eq!(refusal.code, ErrorCode::Unauthorized);
    }
    // A joined computer that was removed has no key any more, owed answer or not.
    let removed = {
        let mut world = World::new();
        world.join("air");
        breathe().await;
        let key = world.member("air").key.clone();
        let id = world.member("air").connection.clone();
        world.main.store.revoke_connection(&id).unwrap();
        world.hub.removed("air");
        (world, key)
    };
    let refusal = removed.0.hub.open_stream(Some(removed.1), download.number()).await.unwrap_err();
    assert_eq!(refusal.code, ErrorCode::Unauthorized);
    // Nothing was taken from the transfer by any of them: the right key still gets it.
    assert!(world.hub.open_stream(Some(joined_key(&world)), download.number()).await.is_ok());
}

#[tokio::test(start_paused = true)]
async fn a_stream_is_taken_only_from_the_computer_the_transfer_was_ordered_on() {
    let (mut world, _hand) = world_with(&[("out/a.png", vec![1, 2, 3])]).await;
    world.join("air");
    let hand = FakeHand::new();
    world.member("air").attach(&hand);
    breathe().await;
    let (download, _) = download_of(&world, "out/a.png").await;
    let other = world.member("air").key.clone();
    let refusal = world.hub.open_stream(Some(other), download.number()).await.unwrap_err();
    assert_eq!(refusal.code, ErrorCode::NotFound, "another joined computer's key: {refusal:?}");
    // It is still there for the computer it was ordered on.
    assert!(world.hub.open_stream(Some(joined_key(&world)), download.number()).await.is_ok());
}

#[tokio::test(start_paused = true)]
async fn a_transfer_takes_one_stream() {
    let (world, _hand) = world_with(&[("out/a.png", vec![1, 2, 3])]).await;
    let (download, _) = download_of(&world, "out/a.png").await;
    let first = world.hub.open_stream(Some(joined_key(&world)), download.number()).await;
    assert!(matches!(first, Ok(Seat::Receive { .. })), "{first:?}");
    let second = world.hub.open_stream(Some(joined_key(&world)), download.number()).await.unwrap_err();
    assert_eq!(second.code, ErrorCode::NotFound, "{second:?}");
}

#[tokio::test(start_paused = true)]
async fn a_stream_for_a_transfer_that_is_unknown_or_ended_is_refused() {
    let (world, _hand) = world_with(&[("out/a.png", vec![1, 2, 3])]).await;
    let key = || Some(joined_key(&world));
    let unknown = world.hub.open_stream(key(), "00000000000000000000000000000000").await.unwrap_err();
    assert_eq!(unknown.code, ErrorCode::NotFound);
    // Ended by its handle: the entry is gone with it.
    let (download, _) = download_of(&world, "out/a.png").await;
    let number = download.number().to_string();
    drop(download);
    assert_eq!(world.hub.open_stream(key(), &number).await.unwrap_err().code, ErrorCode::NotFound);
    // Ended by its time.
    let download = world.hub.open_download(MEMBER, 3, Duration::from_secs(30)).unwrap();
    tokio::time::sleep(Duration::from_secs(31)).await;
    let late = world.hub.open_stream(key(), download.number()).await.unwrap_err();
    assert_eq!(late.code, ErrorCode::NotFound, "{late:?}");
}

#[tokio::test(start_paused = true)]
async fn removing_a_computer_cuts_its_transfers() {
    let (mut world, _hand) = world_with(&[("out/a.png", pattern(3 * MIB))]).await;
    world.join("air");
    let air = FakeHand::new();
    world.member("air").attach(&air);
    breathe().await;
    // Three transfers. The first of `mb` has its stream taken and is in the middle of it, the
    // second of `mb` waits for its stream, and the one of `air` waits for its stream.
    let (download, _) = download_of(&world, "out/a.png").await;
    let Ok(Seat::Receive { mut sink, .. }) =
        world.hub.open_stream(Some(joined_key(&world)), download.number()).await
    else {
        panic!("the stream was not taken")
    };
    sink.send(bytes::Bytes::from_static(b"abc")).await.unwrap();
    let mut reader = download.reader(Duration::from_secs(1)).await.unwrap();
    let waiting_mb = world.hub.open_download(MEMBER, 3, TRANSFER).unwrap();
    let waiting_air = world.hub.open_download("air", 3, TRANSFER).unwrap();
    let told = tokio::spawn(async move { waiting_mb.reader(Duration::from_secs(200)).await.map(|_| ()) });
    tokio::time::sleep(Duration::from_secs(1)).await;
    assert_eq!(world.hub.open_transfers(), 3);

    let started = tokio::time::Instant::now();
    let connection = world.member(MEMBER).connection.clone();
    world.main.store.revoke_connection(&connection).unwrap();
    world.hub.removed(MEMBER);
    assert_eq!(world.hub.open_transfers(), 1, "only the other computer's transfer is left");
    // The stream that was under way is cut: nothing more goes in, and the reader is told.
    let put = sink.send(bytes::Bytes::from_static(b"def")).await;
    assert_eq!(put, Err(tenawa_link::SendError::Cut));
    let mut first = [0u8; 3];
    let read = reader.read_exact(&mut first).await;
    assert!(read.is_err(), "what was put in before is not handed out after the cut: {read:?}");
    // Whoever waits for a stream is told at once, not when its time ran out.
    let error = told.await.unwrap().unwrap_err();
    assert_eq!(error.code, ErrorCode::Timeout, "{error:?}");
    assert!(started.elapsed() < Duration::from_secs(1), "at once");
    // The other computer's transfer is not touched.
    assert!(world.hub.open_stream(Some(world.member("air").key.clone()), waiting_air.number()).await.is_ok());
}

#[tokio::test(start_paused = true)]
async fn a_transfer_lives_as_long_as_the_handle_its_opener_holds() {
    let (world, _hand) = world_with(&[("out/a.png", vec![1, 2, 3])]).await;
    assert_eq!(world.hub.open_transfers(), 0);
    let (download, _) = download_of(&world, "out/a.png").await;
    let upload = world.hub.open_upload(MEMBER, TRANSFER, FakeAsker::saying(true)).unwrap();
    assert_eq!(world.hub.open_transfers(), 2);
    let number = download.number().to_string();
    drop(download);
    assert_eq!(world.hub.open_transfers(), 1, "the entry went with its handle");
    assert_eq!(
        world.hub.open_stream(Some(joined_key(&world)), &number).await.unwrap_err().code,
        ErrorCode::NotFound
    );
    drop(upload);
    assert_eq!(world.hub.open_transfers(), 0);
}

// ---- bounds of a stream (G10, G11) --------------------------------------------------

#[tokio::test(start_paused = true)]
async fn a_stream_into_the_main_computer_holds_no_more_bytes_than_were_declared() {
    let (world, _hand) = world_with(&[]).await;
    let download = world.hub.open_download(MEMBER, 10, TRANSFER).unwrap();
    let Ok(Seat::Receive { mut sink, .. }) =
        world.hub.open_stream(Some(joined_key(&world)), download.number()).await
    else {
        panic!("the stream was not taken")
    };
    sink.send(bytes::Bytes::from_static(b"01234")).await.unwrap();
    sink.send(bytes::Bytes::from_static(b"56789")).await.unwrap();
    assert_eq!(sink.sent(), 10);
    // One byte more than was declared: refused, and not a byte of it goes on.
    let over = sink.send(bytes::Bytes::from_static(b"!")).await;
    assert_eq!(over, Err(tenawa_link::SendError::TooMuch));
    assert_eq!(sink.sent(), 10);
    let mut reader = download.reader(Duration::from_secs(1)).await.unwrap();
    sink.finish();
    let mut got = Vec::new();
    reader.read_to_end(&mut got).await.unwrap();
    assert_eq!(got, b"0123456789");
}

#[tokio::test(start_paused = true)]
async fn a_stream_to_a_joined_computer_holds_no_more_than_the_largest_file() {
    let (world, _hand) = world_with(&[]).await;
    let upload = world.hub.open_upload(MEMBER, TRANSFER, FakeAsker::saying(true)).unwrap();
    let Ok(Seat::Give { mut pieces, .. }) =
        world.hub.open_stream(Some(joined_key(&world)), upload.number()).await
    else {
        panic!("the stream was not taken")
    };
    let mut sink = upload.writer(Duration::from_secs(1)).await.unwrap();
    let draining = tokio::spawn(async move {
        let mut total = 0u64;
        while let Some(piece) = pieces.next().await {
            total += piece.unwrap().len() as u64;
        }
        total
    });
    let piece = bytes::Bytes::from(vec![7u8; MIB]);
    let mut sent = 0u64;
    while sent < MAX_STREAM_BYTES {
        sink.send(piece.clone()).await.unwrap();
        sent += MIB as u64;
    }
    assert_eq!(sink.sent(), MAX_STREAM_BYTES);
    assert_eq!(sink.send(bytes::Bytes::from_static(b"!")).await, Err(tenawa_link::SendError::TooMuch));
    drop(sink);
    assert_eq!(draining.await.unwrap(), MAX_STREAM_BYTES);
}

#[tokio::test(start_paused = true)]
async fn no_stream_within_its_time_after_the_order_was_answered_is_a_failure() {
    let (world, _hand) = world_with(&[("out/a.png", vec![1, 2, 3])]).await;
    // The order is answered (opened); the computer then never gets its stream through.
    world.member(MEMBER).line.no_streams.store(true, Ordering::SeqCst);
    let (download, looked) = download_of(&world, "out/a.png").await;
    download.send("t1", &looked, 0).await.unwrap();
    let begun = tokio::time::Instant::now();
    let error = download.reader(Duration::from_secs(7)).await.unwrap_err();
    assert_eq!(error.code, ErrorCode::Timeout, "{error:?}");
    assert_eq!(begun.elapsed(), Duration::from_secs(7), "after the time it was given, and not before");
}

// ---- the end of an upload (G30) ------------------------------------------------------

fn ended_of(transfer: &str, bytes: u64) -> Value {
    json!({"kind": "ended", "transfer": transfer, "bytes": bytes})
}

fn say(key: &tenawa_store::Secret, body: Value) -> tenawa_link::Packet {
    tenawa_link::Packet { key: Some(key.clone()), body }
}

/// An upload whose stream was taken (as the joined computer takes it) and not written to.
async fn upload_with_stream_taken(
    world: &World,
    asker: Arc<FakeAsker>,
    time: Duration,
) -> (tenawa_link::Upload, Seat) {
    let upload = world.hub.open_upload(MEMBER, time, asker).unwrap();
    let seat = world.hub.open_stream(Some(joined_key(world)), upload.number()).await.unwrap();
    (upload, seat)
}

#[tokio::test(start_paused = true)]
async fn the_hub_answers_the_end_of_an_upload_as_whoever_opened_the_transfer_says() {
    let (world, _hand) = world_with(&[]).await;
    for says in [true, false] {
        let asker = FakeAsker::saying(says);
        let (upload, _seat) = upload_with_stream_taken(&world, asker.clone(), TRANSFER).await;
        let answer = world.hub.receive(say(&joined_key(&world), ended_of(upload.number(), 42))).await;
        assert_eq!(answer["reply"], json!({"kind": "verdict", "put": says}), "{answer}");
        assert_eq!(*asker.asked.lock().unwrap(), [42], "asked with what the body held");
    }
}

#[tokio::test(start_paused = true)]
async fn an_end_nobody_is_there_to_answer_is_dropped() {
    let (mut world, _hand) = world_with(&[("out/a.png", vec![1])]).await;
    let asker = FakeAsker::saying(true);
    let (_upload, _seat) = upload_with_stream_taken(&world, asker.clone(), TRANSFER).await;
    let up = ended_of(_upload.number(), 3);
    // Another joined computer's end of this transfer is not an end of it.
    world.join("air");
    breathe().await;
    let other = world.member("air").key.clone();
    let from_other = world.hub.receive(say(&other, up)).await;
    assert_eq!(from_other["reply"], json!({"kind": "verdict", "put": false}), "{from_other}");
    assert!(asker.asked.lock().unwrap().is_empty(), "nobody was asked for it");
    // The end of a download is no end of an upload.
    let (download, _) = download_of(&world, "out/a.png").await;
    let of_download = world.hub.receive(say(&joined_key(&world), ended_of(download.number(), 1))).await;
    assert_eq!(of_download["reply"]["put"], false, "{of_download}");
    // A transfer nobody has (it is over for good, or never was).
    let none =
        world.hub.receive(say(&joined_key(&world), ended_of("00000000000000000000000000000000", 1))).await;
    assert_eq!(none["reply"]["put"], false, "{none}");
    assert!(asker.asked.lock().unwrap().is_empty());
}

#[tokio::test(start_paused = true)]
async fn an_end_is_answered_once() {
    let (world, _hand) = world_with(&[]).await;
    let asker = FakeAsker::saying(true);
    let (upload, _seat) = upload_with_stream_taken(&world, asker.clone(), TRANSFER).await;
    let up = ended_of(upload.number(), 3);
    world.hub.receive(say(&joined_key(&world), up.clone())).await;
    world.hub.receive(say(&joined_key(&world), up)).await;
    assert_eq!(asker.asked.lock().unwrap().len(), 1, "asked once, and not again");
}

#[tokio::test(start_paused = true)]
async fn an_end_of_a_transfer_whose_stream_was_never_taken_is_dropped_without_asking() {
    let (world, _hand) = world_with(&[]).await;
    let asker = FakeAsker::saying(true);
    let upload = world.hub.open_upload(MEMBER, TRANSFER, asker.clone()).unwrap();
    let answer = world.hub.receive(say(&joined_key(&world), ended_of(upload.number(), 3))).await;
    assert_eq!(answer["reply"]["put"], false, "{answer}");
    assert!(asker.asked.lock().unwrap().is_empty(), "nobody was asked");
}

#[tokio::test(start_paused = true)]
async fn an_end_after_the_time_of_the_transfer_is_dropped_without_asking() {
    let (world, _hand) = world_with(&[]).await;
    let asker = FakeAsker::saying(true);
    let (upload, _seat) = upload_with_stream_taken(&world, asker.clone(), Duration::from_secs(30)).await;
    tokio::time::sleep(Duration::from_secs(31)).await;
    let answer = world.hub.receive(say(&joined_key(&world), ended_of(upload.number(), 3))).await;
    assert_eq!(answer["reply"]["put"], false, "{answer}");
    assert!(asker.asked.lock().unwrap().is_empty(), "nobody was asked");
}

#[tokio::test(start_paused = true)]
async fn an_asker_that_gives_no_answer_is_a_no_at_the_time_of_a_short_question() {
    let (world, _hand) = world_with(&[]).await;
    // The hub: no answer within `ask` is "drop it", and the request is let go.
    let asker = FakeAsker::saying(true);
    asker.held.store(true, Ordering::SeqCst);
    let (upload, _seat) = upload_with_stream_taken(&world, asker.clone(), TRANSFER).await;
    let at = tokio::time::Instant::now();
    let answered = tokio::time::timeout(
        Duration::from_secs(60),
        world.hub.receive(say(&joined_key(&world), ended_of(upload.number(), 3))),
    )
    .await
    .expect("the hub waited for an asker that gives no answer");
    assert_eq!(answered["reply"]["put"], false, "{answered}");
    assert_eq!(at.elapsed(), Duration::from_secs(10));
}

// ---- the runner of the joined computer (G17 to G19, G34) ------------------------------

#[tokio::test(start_paused = true)]
async fn a_run_stops_within_the_watch_interval_once_its_session_is_out_of_sight() {
    let (world, hand) = world_with(&[("out/big.bin", pattern(3 * MIB))]).await;
    hand.disk.hold_source.store(true, Ordering::SeqCst);
    let (download, looked) = download_of(&world, "out/big.bin").await;
    download.send("t1", &looked, 0).await.unwrap();
    let _reader = download.reader(Duration::from_secs(10)).await.unwrap();
    // In sight for a long while: it goes on.
    tokio::time::sleep(Duration::from_secs(30)).await;
    assert!(!hand.disk.closed.load(Ordering::SeqCst), "nothing stopped it while the session was in sight");
    // Out of sight now: half a second after the hand was last asked, so that it is not told at the
    // moment one of the asking comes.
    let asked = hand.disk.sights.lock().unwrap().len();
    assert!(asked >= 5, "the hand was asked all along: {asked}");
    while hand.disk.sights.lock().unwrap().len() == asked {
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    tokio::time::sleep(Duration::from_millis(500)).await;
    hand.disk.sight.store(false, Ordering::SeqCst);
    let at = tokio::time::Instant::now();
    while !hand.disk.closed.load(Ordering::SeqCst) {
        tokio::time::sleep(Duration::from_millis(50)).await;
        // (Two seconds, said here and not by the constant: the constant is what is looked at.)
        assert!(at.elapsed() <= Duration::from_millis(2100), "it did not stop within the interval");
    }
}

#[tokio::test(start_paused = true)]
async fn the_watch_of_a_run_tells_the_hand_how_old_the_address_is_at_each_look() {
    let (world, hand) = world_with(&[("out/big.bin", pattern(3 * MIB))]).await;
    hand.disk.hold_source.store(true, Ordering::SeqCst);
    let (download, looked) = download_of(&world, "out/big.bin").await;
    // The address was made forty seconds before the order.
    download.send("t1", &looked, 40).await.unwrap();
    let _reader = download.reader(Duration::from_secs(10)).await.unwrap();
    tokio::time::sleep(Duration::from_millis(6500)).await;
    let ages = hand.disk.sight_ages.lock().unwrap().clone();
    assert_eq!(ages, [43, 45, 47], "the age at the order and the time the run has run, rounded up");
}

#[tokio::test(start_paused = true)]
async fn the_watch_of_a_take_tells_the_hand_how_old_the_address_is_at_each_look_too() {
    let (world, hand) = world_with(&[]).await;
    let landed = world.hub.file_landing(MEMBER, caller(), "t1").await.unwrap();
    let upload = Arc::new(world.hub.open_upload(MEMBER, TRANSFER, FakeAsker::saying(true)).unwrap());
    // The address was made forty seconds before the order.
    let _taking = {
        let upload = upload.clone();
        tokio::spawn(async move { upload.take("t1", &landed, "a.bin", None, 40).await })
    };
    let _sink = upload.writer(Duration::from_secs(10)).await.unwrap();
    tokio::time::sleep(Duration::from_millis(6500)).await;
    let ages = hand.disk.sight_ages.lock().unwrap().clone();
    assert_eq!(ages, [43, 45, 47], "the age at the order and the time the run has run, rounded up");
}

#[tokio::test(start_paused = true)]
async fn a_run_ends_at_the_time_the_main_computer_gave_it() {
    let (world, hand) = world_with(&[("out/big.bin", pattern(3 * MIB))]).await;
    hand.disk.hold_source.store(true, Ordering::SeqCst);
    // The line itself puts no limit on the stream: the run's own deadline is what ends it.
    world.member(MEMBER).line.unlimited.store(true, Ordering::SeqCst);
    let looked = world.hub.file_look(MEMBER, caller(), "t1", "out/big.bin").await.unwrap();
    let download = world.hub.open_download(MEMBER, looked.size, Duration::from_secs(9)).unwrap();
    let began = tokio::time::Instant::now();
    download.send("t1", &looked, 0).await.unwrap();
    let _reader = download.reader(Duration::from_secs(3)).await.unwrap();
    tokio::time::sleep(Duration::from_millis(8500).saturating_sub(began.elapsed())).await;
    assert!(!hand.disk.closed.load(Ordering::SeqCst), "not before its time");
    tokio::time::sleep(Duration::from_secs(1)).await;
    assert!(hand.disk.closed.load(Ordering::SeqCst), "at its time");
}

/// An upload under way whose stream the test holds: ten bytes are in the piece.
struct Under {
    world: World,
    hand: Arc<FakeHand>,
    upload: Arc<tenawa_link::Upload>,
    sink: tenawa_link::PieceSink,
    taking: tokio::task::JoinHandle<tenawa_core::ToolResult<tenawa_link::wire::Saved>>,
}

async fn upload_under_way(
    time: Duration,
    declared: Option<u64>,
    asker: Arc<FakeAsker>,
    breaking_line: bool,
    unlimited: bool,
) -> Under {
    let (world, hand) = world_with(&[]).await;
    world.member(MEMBER).line.break_line.store(breaking_line, Ordering::SeqCst);
    world.member(MEMBER).line.unlimited.store(unlimited, Ordering::SeqCst);
    let landed = world.hub.file_landing(MEMBER, caller(), "t1").await.unwrap();
    let upload = Arc::new(world.hub.open_upload(MEMBER, time, asker).unwrap());
    // The order is a task of its own: its answer is the end of the transfer.
    let taking = {
        let upload = upload.clone();
        tokio::spawn(async move { upload.take("t1", &landed, "a.bin", declared, 0).await })
    };
    let mut sink = upload.writer(Duration::from_secs(10)).await.unwrap();
    sink.send(bytes::Bytes::from_static(b"0123456789")).await.unwrap();
    Under { world, hand, upload, sink, taking }
}

impl Under {
    /// Let the clock run until the order is answered, at most `most`.
    async fn answered(self, most: Duration) -> tenawa_core::ToolResult<tenawa_link::wire::Saved> {
        let Under { taking, sink, upload, world, hand: _ } = self;
        let _keep = (sink, upload, world);
        tokio::time::timeout(most, taking).await.expect("the order was not answered in time").unwrap()
    }
}

#[tokio::test(start_paused = true)]
async fn the_piece_is_removed_on_every_path_that_does_not_end_in_a_file() {
    let more = Duration::from_secs(60);
    // The session goes out of sight while the piece is being written.
    let under = upload_under_way(TRANSFER, None, FakeAsker::saying(true), false, false).await;
    under.hand.disk.sight.store(false, Ordering::SeqCst);
    let hand = under.hand.clone();
    assert!(under.answered(more).await.is_err());
    assert!(hand.disk.removed.load(Ordering::SeqCst), "out of sight");

    // The time of the transfer is over. (Nothing else puts a time on the stream: the run's own
    // deadline is what ends it, and everything is kept alive while it does.)
    let under = upload_under_way(Duration::from_secs(20), None, FakeAsker::saying(true), false, true).await;
    let Under { world, hand, upload, sink, taking } = under;
    tokio::time::sleep(Duration::from_secs(25)).await;
    assert!(hand.disk.removed.load(Ordering::SeqCst), "time");
    drop((world, upload, sink));
    let _ = taking.await;

    // The stream breaks on the main computer's side: the joined computer sees a clean end (as the
    // real route ends the answer), says the end, and the opener, whose writer did not end whole,
    // says no.
    let under = upload_under_way(TRANSFER, None, FakeAsker::saying(false), false, false).await;
    let hand = under.hand.clone();
    let Under { world, upload, sink, taking, hand: _ } = under;
    sink.fail(std::io::Error::other("broke"));
    assert!(taking.await.unwrap().is_err());
    assert!(hand.disk.removed.load(Ordering::SeqCst), "broke above");
    drop((world, upload));

    // The line breaks below the runner: it sees the error piece itself.
    let under = upload_under_way(TRANSFER, None, FakeAsker::saying(true), true, false).await;
    let hand = under.hand.clone();
    let Under { world, upload, sink, taking, hand: _ } = under;
    sink.fail(std::io::Error::other("broke"));
    assert!(taking.await.unwrap().is_err());
    assert!(hand.disk.removed.load(Ordering::SeqCst), "broke below");
    assert!(
        hand.disk.called().iter().all(|call| call != "close_take"),
        "it never got to the end: {:?}",
        hand.disk.called()
    );
    drop((world, upload));

    // More bytes come than were declared.
    let under = upload_under_way(TRANSFER, Some(5), FakeAsker::saying(true), false, false).await;
    let hand = under.hand.clone();
    assert!(under.answered(more).await.is_err());
    assert!(hand.disk.removed.load(Ordering::SeqCst), "too much");

    // The main computer says "drop it".
    let under = upload_under_way(TRANSFER, Some(10), FakeAsker::saying(false), false, false).await;
    let hand = under.hand.clone();
    let Under { world, upload, sink, taking, hand: _ } = under;
    sink.finish();
    assert!(taking.await.unwrap().is_err());
    assert!(hand.disk.removed.load(Ordering::SeqCst), "dropped");
    drop((world, upload));

    // The stream cannot be had.
    let (world, hand) = world_with(&[]).await;
    world.member(MEMBER).line.no_streams.store(true, Ordering::SeqCst);
    let landed = world.hub.file_landing(MEMBER, caller(), "t1").await.unwrap();
    let upload = world.hub.open_upload(MEMBER, TRANSFER, FakeAsker::saying(true)).unwrap();
    assert!(upload.take("t1", &landed, "a.bin", None, 0).await.is_err());
    assert!(hand.disk.removed.load(Ordering::SeqCst), "no stream");

    // The end cannot be said: its message is lost on the way.
    let (world, hand) = world_with(&[]).await;
    *world.member(MEMBER).line.lose_next.lock().unwrap() = Some("ended".to_string());
    let landed = world.hub.file_landing(MEMBER, caller(), "t1").await.unwrap();
    let upload = world.hub.open_upload(MEMBER, TRANSFER, FakeAsker::saying(true)).unwrap();
    let (taken, ()) = tokio::join!(upload.take("t1", &landed, "a.bin", None, 0), async {
        let mut sink = upload.writer(Duration::from_secs(10)).await.unwrap();
        sink.write_all(b"0123").await.unwrap();
    });
    assert!(taken.is_err());
    assert!(hand.disk.removed.load(Ordering::SeqCst), "lost end");
}

#[tokio::test(start_paused = true)]
async fn a_file_is_asked_to_be_put_under_its_name_only_after_the_main_computer_said_so() {
    let asker = FakeAsker::saying(true);
    asker.held.store(true, Ordering::SeqCst);
    let under = upload_under_way(TRANSFER, Some(10), asker.clone(), false, false).await;
    let Under { world, hand, upload, sink, taking } = under;
    sink.finish();
    // The end has been said and the question is with whoever opened the transfer.
    tokio::time::sleep(Duration::from_secs(5)).await;
    assert_eq!(asker.asked.lock().unwrap().len(), 1, "the end was said");
    assert!(hand.disk.called().contains(&"close_take".to_string()));
    assert!(
        hand.disk.called().iter().all(|call| !call.starts_with("put:")),
        "the name was not asked for before the answer: {:?}",
        hand.disk.called()
    );
    assert!(!taking.is_finished());
    asker.held.store(false, Ordering::SeqCst);
    let saved = taking.await.unwrap().unwrap();
    assert_eq!(saved.name, "a.bin");
    let calls = hand.disk.called();
    let put = calls.iter().position(|call| call.starts_with("put:")).expect("put");
    let close = calls.iter().position(|call| call == "close_take").expect("close");
    assert!(close < put, "{calls:?}");
    drop((world, upload));

    // And when the answer is no, the name is never asked for.
    let under = upload_under_way(TRANSFER, Some(10), FakeAsker::saying(false), false, false).await;
    let Under { world, hand, upload, sink, taking } = under;
    sink.finish();
    assert!(taking.await.unwrap().is_err());
    assert!(hand.disk.called().iter().all(|call| !call.starts_with("put:")), "{:?}", hand.disk.called());
    drop((world, upload));
}

// ---- no ticket on the line (G26) ----------------------------------------------------------

#[tokio::test(start_paused = true)]
async fn no_ticket_and_nothing_made_from_one_crosses_the_line_in_either_direction() {
    // What the file module of the main computer knows and the line does not: the ticket of an
    // address, and its hash. Neither can be given to anything of this crate.
    let ticket = "5d41402abc4b2a76b9719d911017c592";
    let hashed: String = Sha256::digest(ticket.as_bytes()).iter().map(|byte| format!("{byte:02x}")).collect();
    let (world, _hand) = world_with(&[("out/a.png", pattern(3 * MIB))]).await;

    let (download, looked) = download_of(&world, "out/a.png").await;
    download.send("t1", &looked, 4).await.unwrap();
    let mut reader = download.reader(Duration::from_secs(10)).await.unwrap();
    let mut got = Vec::new();
    reader.read_to_end(&mut got).await.unwrap();
    let landed = world.hub.file_landing(MEMBER, caller(), "t1").await.unwrap();
    let upload = world.hub.open_upload(MEMBER, TRANSFER, FakeAsker::saying(true)).unwrap();
    let (saved, ()) = tokio::join!(upload.take("t1", &landed, "a.bin", Some(5), 0), async {
        let mut sink = upload.writer(Duration::from_secs(10)).await.unwrap();
        sink.write_all(b"01234").await.unwrap();
    });
    saved.unwrap();

    let crossed = world.member(MEMBER).line.everything_that_crossed();
    for what in
        ["file_send", "file_take", "ended", "verdict", "/link/file", download.number(), upload.number()]
    {
        assert!(crossed.contains(what), "the control is there: {what} in {} bytes", crossed.len());
    }
    assert!(!crossed.contains(ticket), "the ticket crossed the line");
    assert!(!crossed.contains(&hashed), "the hash of the ticket crossed the line");
    // The numbers of the transfers are 128 random bits as hexadecimal, and are of nothing else.
    for number in [download.number(), upload.number()] {
        assert_eq!(number.len(), 32);
        assert!(number.bytes().all(|byte| byte.is_ascii_hexdigit()), "{number}");
        assert_ne!(number, ticket);
        assert_ne!(number, hashed);
    }
    assert_ne!(download.number(), upload.number());
    let _: Option<Caller> = None;
}

// ---- a file that cannot be read, and orders that do not come back in time ---------------

#[tokio::test(start_paused = true)]
async fn a_file_that_cannot_be_read_to_its_end_ends_the_run_and_breaks_the_stream() {
    let (world, hand) = world_with(&[("out/big.bin", pattern(3 * MIB))]).await;
    hand.disk.fail_reading.store(true, Ordering::SeqCst);
    let (download, looked) = download_of(&world, "out/big.bin").await;
    download.send("t1", &looked, 0).await.unwrap();
    let mut reader = download.reader(Duration::from_secs(10)).await.unwrap();
    let mut got = Vec::new();
    // Told at once, not when the time of the transfer runs out.
    let read = tokio::time::timeout(Duration::from_secs(5), reader.read_to_end(&mut got)).await;
    let read = read.expect("the reader was not told that the stream broke");
    assert!(read.is_err(), "the stream broke: {read:?} after {} bytes", got.len());
    assert!(got.len() <= MIB, "nothing but what was read before it gave out");
    breathe().await;
    assert!(hand.disk.closed.load(Ordering::SeqCst), "the file was let go of");
}

#[tokio::test(start_paused = true)]
async fn a_file_order_that_was_handed_over_and_not_answered_is_a_timeout_and_a_look_or_a_landing_is_host_unavailable()
 {
    let (world, hand) = world_with(&[("out/a.png", vec![1, 2, 3])]).await;
    let (download, looked) = download_of(&world, "out/a.png").await;
    let landed = world.hub.file_landing(MEMBER, caller(), "t1").await.unwrap();
    let upload = world.hub.open_upload(MEMBER, Duration::from_secs(100), FakeAsker::saying(true)).unwrap();

    // The hand answers nothing: what was handed over may have been done.
    hand.disk.hold_answers.store(true, Ordering::SeqCst);
    let at = tokio::time::Instant::now();
    let look = world.hub.file_look(MEMBER, caller(), "t1", "out/a.png").await.unwrap_err();
    assert_eq!((look.code, at.elapsed()), (ErrorCode::HostUnavailable, Duration::from_secs(10)), "{look:?}");
    let at = tokio::time::Instant::now();
    let place = world.hub.file_landing(MEMBER, caller(), "t1").await.unwrap_err();
    assert_eq!(
        (place.code, at.elapsed()),
        (ErrorCode::HostUnavailable, Duration::from_secs(10)),
        "{place:?}"
    );
    let at = tokio::time::Instant::now();
    let send = download.send("t1", &looked, 0).await.unwrap_err();
    assert_eq!((send.code, at.elapsed()), (ErrorCode::Timeout, Duration::from_secs(10)), "{send:?}");
    let left = upload.take("t1", &landed, "a.bin", None, 0).await.unwrap_err();
    assert_eq!(left.code, ErrorCode::Timeout, "{left:?}");
}

// ---- an end that is not answered with "put it" is not put (G34) --------------------------

/// An upload of ten bytes whose `Up::Ended` is answered as `instead` says (or refused for once when it
/// is `None`): the order's answer, and the hand.
async fn upload_whose_end_is_answered_by(
    instead: Option<Value>,
) -> (tenawa_core::ToolResult<tenawa_link::wire::Saved>, Arc<FakeHand>) {
    let (world, hand) = world_with(&[]).await;
    let line = world.member(MEMBER).line.clone();
    match instead {
        Some(reply) => *line.reply_instead.lock().unwrap() = Some(("ended".to_string(), reply)),
        None => *line.fail_next.lock().unwrap() = Some("ended".to_string()),
    }
    let landed = world.hub.file_landing(MEMBER, caller(), "t1").await.unwrap();
    let upload = world.hub.open_upload(MEMBER, TRANSFER, FakeAsker::saying(true)).unwrap();
    let (saved, ()) = tokio::join!(upload.take("t1", &landed, "a.bin", Some(10), 0), async {
        let mut sink = upload.writer(Duration::from_secs(10)).await.unwrap();
        sink.write_all(b"0123456789").await.unwrap();
    });
    (saved, hand)
}

#[tokio::test(start_paused = true)]
async fn an_answer_to_the_end_that_is_no_verdict_is_not_put_it() {
    let (saved, hand) = upload_whose_end_is_answered_by(Some(json!({"kind": "done"}))).await;
    assert!(saved.is_err());
    assert!(hand.disk.called().iter().all(|call| !call.starts_with("put:")), "{:?}", hand.disk.called());
}

#[tokio::test(start_paused = true)]
async fn a_refused_end_is_not_put_it() {
    // (The main computer answers with an error: the computer was removed meanwhile, or it is an earlier
    // version that does not know the message.)
    let (saved, hand) = upload_whose_end_is_answered_by(None).await;
    assert!(saved.is_err());
    assert!(hand.disk.called().iter().all(|call| !call.starts_with("put:")), "{:?}", hand.disk.called());
}

#[tokio::test(start_paused = true)]
async fn a_file_take_is_answered_up_to_the_transfers_time_plus_a_short_question_and_not_after() {
    let (world, hand) = world_with(&[]).await;
    let landed = world.hub.file_landing(MEMBER, caller(), "t1").await.unwrap();
    // The transfer has twenty seconds. The body ends at nineteen and a half and the main computer says
    // "put it"; putting the file under its name takes three seconds: the answer comes at twenty-two and a
    // half, after the time of the transfer and within the time of a short question after it.
    hand.disk.put_takes_ms.store(3000, Ordering::SeqCst);
    let upload = world.hub.open_upload(MEMBER, Duration::from_secs(20), FakeAsker::saying(true)).unwrap();
    let (saved, ()) = tokio::join!(upload.take("t1", &landed, "a.bin", Some(4), 0), async {
        let mut sink = upload.writer(Duration::from_secs(10)).await.unwrap();
        sink.write_all(b"0123").await.unwrap();
        tokio::time::sleep(Duration::from_millis(19_500)).await;
        sink.finish();
    });
    let saved = saved.expect("an answer within left + ask is the answer");
    assert_eq!((saved.name.as_str(), saved.bytes), ("a.bin", 4));

    // No answer at all: the order ends at the time left and a short question, to the instant, as `timeout`.
    hand.disk.hold_answers.store(true, Ordering::SeqCst);
    let upload = world.hub.open_upload(MEMBER, Duration::from_secs(100), FakeAsker::saying(true)).unwrap();
    let at = tokio::time::Instant::now();
    let error = upload.take("t1", &landed, "a.bin", None, 0).await.unwrap_err();
    assert_eq!(error.code, ErrorCode::Timeout, "{error:?}");
    assert_eq!(at.elapsed(), Duration::from_secs(110), "left + ask, to the instant");
}

// ---- the codes of a take's answer (the runner's own errors) -----------------------------

#[tokio::test(start_paused = true)]
async fn a_take_is_answered_with_the_code_of_the_path_that_failed_it() {
    let more = Duration::from_secs(60);
    // Out of sight: `not_found`.
    let under = upload_under_way(TRANSFER, None, FakeAsker::saying(true), false, false).await;
    under.hand.disk.sight.store(false, Ordering::SeqCst);
    let error = under.answered(more).await.unwrap_err();
    assert_eq!(error.code, ErrorCode::NotFound, "out of sight: {error:?}");

    // The run's own deadline: `timeout`, answered at that deadline (nothing else puts a time on it).
    let began = tokio::time::Instant::now();
    let under = upload_under_way(Duration::from_secs(20), None, FakeAsker::saying(true), false, true).await;
    let Under { world, upload, sink, taking, hand: _ } = under;
    let error = taking.await.unwrap().unwrap_err();
    assert_eq!(error.code, ErrorCode::Timeout, "deadline: {error:?}");
    let answered_at = began.elapsed();
    assert!(
        answered_at >= Duration::from_secs(20) && answered_at <= Duration::from_millis(20_200),
        "answered at the deadline: {answered_at:?}"
    );
    drop((world, upload, sink));

    // More bytes than were declared.
    let under = upload_under_way(TRANSFER, Some(5), FakeAsker::saying(true), false, false).await;
    let error = under.answered(more).await.unwrap_err();
    assert_eq!(error.code, ErrorCode::Internal, "too much: {error:?}");

    // The stream broke below the run.
    let under = upload_under_way(TRANSFER, None, FakeAsker::saying(true), true, false).await;
    let Under { world, upload, sink, taking, hand: _ } = under;
    sink.fail(std::io::Error::other("broke"));
    let error = taking.await.unwrap().unwrap_err();
    assert_eq!(error.code, ErrorCode::Internal, "broke below: {error:?}");
    drop((world, upload));

    // "Drop it".
    let under = upload_under_way(TRANSFER, Some(10), FakeAsker::saying(false), false, false).await;
    let Under { world, upload, sink, taking, hand: _ } = under;
    sink.finish();
    let error = taking.await.unwrap().unwrap_err();
    assert_eq!(error.code, ErrorCode::Internal, "dropped: {error:?}");
    drop((world, upload));

    // The end is not answered with a verdict, or is refused.
    let (saved, _) = upload_whose_end_is_answered_by(Some(json!({"kind": "done"}))).await;
    assert_eq!(saved.unwrap_err().code, ErrorCode::Internal, "no verdict");
    let (saved, _) = upload_whose_end_is_answered_by(None).await;
    assert_eq!(saved.unwrap_err().code, ErrorCode::Internal, "refused");

    // The end is lost on its way.
    let (world, _hand) = world_with(&[]).await;
    *world.member(MEMBER).line.lose_next.lock().unwrap() = Some("ended".to_string());
    let landed = world.hub.file_landing(MEMBER, caller(), "t1").await.unwrap();
    let upload = world.hub.open_upload(MEMBER, TRANSFER, FakeAsker::saying(true)).unwrap();
    let (taken, ()) = tokio::join!(upload.take("t1", &landed, "a.bin", None, 0), async {
        let mut sink = upload.writer(Duration::from_secs(10)).await.unwrap();
        sink.write_all(b"0123").await.unwrap();
    });
    assert_eq!(taken.unwrap_err().code, ErrorCode::Internal, "lost end");

    // The piece cannot be written.
    let (world, hand) = world_with(&[]).await;
    hand.disk.fail_writing.store(true, Ordering::SeqCst);
    let landed = world.hub.file_landing(MEMBER, caller(), "t1").await.unwrap();
    let upload = world.hub.open_upload(MEMBER, TRANSFER, FakeAsker::saying(true)).unwrap();
    let (taken, ()) = tokio::join!(upload.take("t1", &landed, "a.bin", None, 0), async {
        let mut sink = upload.writer(Duration::from_secs(10)).await.unwrap();
        sink.write_all(b"0123").await.unwrap();
    });
    assert_eq!(taken.unwrap_err().code, ErrorCode::Internal, "disk");
}

// ---- a stream that nobody waits for, and a bound that is not the declared one ---------------

#[tokio::test(start_paused = true)]
async fn a_stream_dialled_after_the_opener_stopped_waiting_is_refused() {
    let (world, _hand) = world_with(&[("out/a.png", vec![1, 2, 3])]).await;
    let (download, _) = download_of(&world, "out/a.png").await;
    // The opener waits for the stream and gives up (its time); it still holds the transfer.
    assert!(download.reader(Duration::from_secs(1)).await.is_err());
    let late = world.hub.open_stream(Some(joined_key(&world)), download.number()).await;
    assert_eq!(late.unwrap_err().code, ErrorCode::NotFound);
}

#[tokio::test(start_paused = true)]
async fn a_download_declared_above_the_largest_file_is_bound_at_the_largest_file() {
    let (world, _hand) = world_with(&[]).await;
    let download = world.hub.open_download(MEMBER, 2 * MAX_STREAM_BYTES, TRANSFER).unwrap();
    let Ok(Seat::Receive { mut sink, .. }) =
        world.hub.open_stream(Some(joined_key(&world)), download.number()).await
    else {
        panic!("the stream was not taken")
    };
    let over = sink.send(bytes::Bytes::from(vec![0u8; MAX_STREAM_BYTES as usize + 1])).await;
    assert_eq!(over, Err(tenawa_link::SendError::TooMuch));
}
