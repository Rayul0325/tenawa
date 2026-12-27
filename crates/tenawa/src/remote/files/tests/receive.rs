//! Tests of a file on its way in: what is written and where, the ends of an upload, the
//! file work that is done in the blocking pool, and the name a file is saved under.

use super::*;

/// The names in a folder once no piece is left in it: a piece that is not put in
/// place is removed in the blocking pool, a moment after the request that had it.
async fn names_after(folder: &Path) -> Vec<String> {
    for _ in 0..5000 {
        if !names_in(folder).iter().any(|name| is_a_piece(name)) {
            break;
        }
        tokio::task::yield_now().await;
        std::thread::sleep(Duration::from_millis(1));
    }
    names_in(folder)
}

/// The names in a folder, sorted.
fn names_in(folder: &Path) -> Vec<String> {
    let mut names: Vec<String> = std::fs::read_dir(folder)
        .map(|entries| {
            entries.map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned()).collect()
        })
        .unwrap_or_default();
    names.sort();
    names
}

/// Whether a name in the folder is a piece and not a saved file: a saved
/// file begins with the digits of a time. (Not by the piece's own prefix:
/// what a piece is called is the business of one test.)
fn is_a_piece(name: &str) -> bool {
    !name.starts_with(|character: char| character.is_ascii_digit())
}

/// The piece of an upload under way, if one is in the folder.
fn piece_in(folder: &Path) -> Option<String> {
    names_in(folder).into_iter().find(|name| is_a_piece(name))
}

/// An upload under way: its link is claimed, one piece of 1000 bytes was
/// written, and the sender has more to say (the sender is returned).
async fn upload_under_way(name: &str) -> (Scene, String, String, Sender, tokio::task::JoinHandle<Served>) {
    let scene = scene(name);
    let (ticket, request, _) = upload_link(&scene).await;
    let (sender, body) = fed(None);
    let task = put(&scene, &ticket, Some("under-way.bin"), body);
    sender.send(Ok(bytes_of(1000))).unwrap();
    let folder = received_of(&scene);
    until("a piece of 1000 bytes", || {
        piece_in(&folder)
            .is_some_and(|name| std::fs::metadata(folder.join(name)).is_ok_and(|m| m.len() == 1000))
    })
    .await;
    assert_eq!(scene.bench.remote.files().state_of(&ticket), Some(State::Claimed), "under way");
    (scene, ticket, request, sender, task)
}

// ---- receiving ----

#[tokio::test]
async fn a_whole_upload_is_received_into_the_folder_with_every_byte_and_one_line_is_written() {
    let scene = scene("up-whole");
    let (ticket, request, _) = upload_link(&scene).await;
    let (sender, body) = fed(None);
    let task = put(&scene, &ticket, Some("a.txt"), body);
    let mut sent = Vec::new();
    for part in 0..3 {
        sent.extend_from_slice(&bytes_of(1000 + part));
        sender.send(Ok(bytes_of(1000 + part))).unwrap();
    }
    drop(sender);
    ended(task).await;
    assert_eq!(status_of(&scene, &request).await.unwrap()["state"], "received");
    // The file is in the folder, with every byte, and nothing else is there.
    let folder = received_of(&scene);
    let names = names_after(&folder).await;
    assert_eq!(names.len(), 1, "{names:?}");
    assert_eq!(std::fs::read(folder.join(&names[0])).unwrap(), sent);
    assert_eq!(scene.bench.remote.files().state_of(&ticket), Some(State::Done));
    // One line, with the direction and the bytes, and nothing of the link, the file or the folder.
    let log = scene.bench.log();
    assert_eq!(log.matches("file transfer ended").count(), 1, "{log}");
    assert!(log.contains("file transfer ended: upload, 3003 bytes"), "{log}");
    for secret in [ticket.as_str(), request.as_str(), "a.txt", "tenawa-received", "tenawa.test"] {
        assert!(!log.contains(secret), "{log}");
    }
    // Used: the same address now opens nothing.
    let (_keep, body) = fed(Some(10));
    let again = receive(&scene.bench.remote, &scene.bench.settings(), Some(&ticket), None, body).await;
    assert_eq!(page_of(&again).0, 404);
}

#[tokio::test]
async fn a_received_file_is_0600_and_a_folder_made_for_it_0700_and_a_folder_that_was_there_keeps_its_mode() {
    use std::os::unix::fs::PermissionsExt;
    let mode = |path: &Path| std::fs::metadata(path).unwrap().permissions().mode() & 0o7777;
    let scene = scene("up-modes");
    let (ticket, _, _) = upload_link(&scene).await;
    clear_received(&scene);
    let (sender, body) = fed(None);
    let task = put(&scene, &ticket, Some("a.txt"), body);
    sender.send(Ok(bytes_of(10))).unwrap();
    let folder = received_of(&scene);
    // While it comes: a piece that nobody may run, in a folder that is the owner's.
    until("a piece", || piece_in(&folder).is_some()).await;
    let piece = piece_in(&folder).unwrap();
    assert_eq!(mode(&folder.join(&piece)), 0o600);
    assert_eq!(mode(&folder), 0o700);
    drop(sender);
    ended(task).await;
    let saved = names_in(&folder).pop().unwrap();
    assert_eq!(mode(&folder.join(&saved)), 0o600, "no execute bit, nobody else may read");

    // A folder that is there already is left as it is.
    let other = scene_with("up-modes-there", OUTSIDE);
    std::fs::create_dir(received_of(&other)).unwrap();
    std::fs::set_permissions(received_of(&other), std::fs::Permissions::from_mode(0o750)).unwrap();
    let (ticket, _, _) = upload_link(&other).await;
    let (sender, body) = fed(None);
    let task = put(&other, &ticket, Some("a.txt"), body);
    sender.send(Ok(bytes_of(10))).unwrap();
    drop(sender);
    ended(task).await;
    assert_eq!(mode(&received_of(&other)), 0o750);
}

#[tokio::test]
async fn a_file_is_named_by_the_time_of_its_end_not_of_its_beginning() {
    let scene = scene("up-time-name");
    let (ticket, _, _) = upload_link(&scene).await;
    let (sender, body) = fed(None);
    let task = put(&scene, &ticket, Some("x.txt"), body);
    sender.send(Ok(bytes_of(10))).unwrap();
    until("the upload to be under way", || {
        scene.bench.remote.files().state_of(&ticket) == Some(State::Claimed)
    })
    .await;
    scene.bench.pass(125);
    drop(sender);
    ended(task).await;
    // It began at 10:00:00 and ended 125 s later.
    let names = names_after(&received_of(&scene)).await;
    assert_eq!(names.len(), 1, "{names:?}");
    assert!(names[0].starts_with("20260301-100205-"), "{names:?}");
}

#[test]
fn the_same_name_gets_a_number_and_nothing_is_replaced_up_to_twenty() {
    let root = std::env::temp_dir().join(format!("tenawa-same-name-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let folder = root.join("tenawa-received");
    std::fs::create_dir_all(&root).unwrap();
    let time = at(0).format("%Y%m%d-%H%M%S").to_string();
    let mut saved = Vec::new();
    for number in 0..MAX_SAME_NAME {
        let (mut piece, mut file) = Piece::start_as(&folder, &format!("p{number}")).unwrap();
        std::io::Write::write_all(&mut file, format!("body {number}").as_bytes()).unwrap();
        let name = piece.put(at(0), "a.txt").unwrap();
        assert!(!saved.contains(&name), "{name} was taken already");
        saved.push(name);
    }
    // The first name has no number, the next ones have theirs.
    assert_eq!(saved[0], format!("{time}-a.txt"));
    assert_eq!(saved[1], format!("{time}-2-a.txt"));
    assert_eq!(saved[MAX_SAME_NAME - 1], format!("{time}-{MAX_SAME_NAME}-a.txt"));
    // The twenty names of this second are taken: the next one cannot be had.
    let (mut piece, _file) = Piece::start_as(&folder, "last").unwrap();
    assert!(piece.put(at(0), "a.txt").is_none());
    drop(piece);
    // Never replaced, and nothing else is left: no piece, no reserved empty file.
    for (number, name) in saved.iter().enumerate() {
        assert_eq!(std::fs::read(folder.join(name)).unwrap(), format!("body {number}").as_bytes());
    }
    assert_eq!(names_in(&folder).len(), MAX_SAME_NAME);
    let _ = std::fs::remove_dir_all(&root);
}

#[tokio::test]
async fn a_piece_that_is_gone_when_the_file_is_put_in_place_fails_the_upload_and_leaves_no_reserved_name() {
    let (scene, ticket, request, sender, task) = upload_under_way("up-piece-gone").await;
    let folder = received_of(&scene);
    std::fs::remove_file(folder.join(piece_in(&folder).unwrap())).unwrap();
    drop(sender);
    assert_eq!(plainly(answered(task).await).0, 503);
    assert_eq!(status_of(&scene, &request).await.unwrap()["state"], "failed");
    assert_eq!(scene.bench.remote.files().state_of(&ticket), Some(State::Failed));
    assert!(
        names_in(&folder).is_empty(),
        "the name that was reserved is not left behind: {:?}",
        names_in(&folder)
    );
}

// ---- the ends of an upload ----

#[tokio::test]
async fn an_upload_whose_body_ends_with_nothing_has_failed_and_gets_the_answer_for_nothing() {
    let scene = scene("up-nothing");
    let (ticket, request, _) = upload_link(&scene).await;
    let (sender, body) = fed(None);
    let task = put(&scene, &ticket, Some("a.txt"), body);
    drop(sender);
    assert_eq!(plainly(answered(task).await), (400, NOTHING_TO_SAVE));
    assert_eq!(status_of(&scene, &request).await.unwrap()["state"], "failed");
}

#[tokio::test]
async fn a_body_that_cannot_be_read_has_failed_and_is_answered_400() {
    let scene = scene("up-broken");
    let (ticket, request, _) = upload_link(&scene).await;
    let (sender, body) = fed(None);
    let task = put(&scene, &ticket, Some("a.txt"), body);
    sender.send(Err(std::io::Error::other("the sender went away"))).unwrap();
    assert_eq!(plainly(answered(task).await).0, 400);
    assert_eq!(status_of(&scene, &request).await.unwrap()["state"], "failed");
}

#[tokio::test]
async fn a_body_that_passes_the_bound_while_it_comes_is_a_413_and_has_failed() {
    // The one test that writes 64 MiB to a disk: a body of 1 MiB pieces that is one piece too long.
    let scene = scene("up-too-big");
    let (ticket, request, _) = upload_link(&scene).await;
    let (sender, body) = fed(None);
    let task = put(&scene, &ticket, Some("big.bin"), body);
    let piece = Bytes::from(vec![5u8; 1024 * 1024]);
    let pieces = usize::try_from(MAX_FILE_BYTES / (1024 * 1024)).unwrap() + 1;
    for _ in 0..pieces {
        if sender.send(Ok(piece.clone())).is_err() {
            break;
        }
        tokio::task::yield_now().await;
    }
    assert_eq!(plainly(answered(task).await), (413, TOO_BIG));
    assert_eq!(status_of(&scene, &request).await.unwrap()["state"], "failed");
}

#[tokio::test]
async fn a_request_that_is_dropped_under_way_fails_its_link_and_removes_its_piece() {
    let (scene, ticket, request, _sender, task) = upload_under_way("up-dropped").await;
    task.abort();
    let _ = task.await;
    assert_eq!(scene.bench.remote.files().state_of(&ticket), Some(State::Failed));
    assert_eq!(status_of(&scene, &request).await.unwrap()["state"], "failed");
    assert!(names_after(&received_of(&scene)).await.is_empty(), "no piece is left");
}

#[tokio::test]
async fn a_sender_that_says_nothing_has_failed_at_the_transfers_time() {
    use crate::remote::limits::TRANSFER_TIME;
    tokio::time::pause();
    let (scene, ticket, request, _sender, task) = upload_under_way("up-silent").await;
    let bench = &scene.bench;
    // Not before its time (the watch asks and finds it well), and then at it.
    tokio::time::advance(TRANSFER_TIME - Duration::from_secs(2)).await;
    settle().await;
    assert_eq!(bench.remote.files().state_of(&ticket), Some(State::Claimed), "not cut early");
    assert!(!task.is_finished());
    tokio::time::advance(Duration::from_secs(3)).await;
    settle().await;
    assert_eq!(
        bench.remote.files().state_of(&ticket),
        Some(State::Failed),
        "failed at its time, though the sender never ended"
    );
    assert_eq!(status_of(&scene, &request).await.unwrap()["state"], "failed");
    task.abort();
    let _ = task.await;
}

#[tokio::test]
async fn an_upload_under_way_is_cut_within_the_check_interval_after_its_session_is_hidden() {
    tokio::time::pause();
    let (scene, ticket, _request, _sender, task) = upload_under_way("up-cut-by-hiding").await;
    tokio::time::advance(WATCH_EVERY * 3).await;
    settle().await;
    assert_eq!(scene.bench.remote.files().state_of(&ticket), Some(State::Claimed));
    scene.bench.remote.store().set_mark(Mark::Hidden, &scene.session).unwrap();
    tokio::time::advance(WATCH_EVERY + Duration::from_secs(1)).await;
    settle().await;
    assert_eq!(scene.bench.remote.files().state_of(&ticket), Some(State::Failed));
    assert_eq!(plainly(answered(task).await), (503, NOT_SAVED), "the request is answered");
    assert!(names_after(&received_of(&scene)).await.is_empty(), "the piece it was writing is gone");
}

#[tokio::test]
async fn a_file_is_not_put_in_place_once_the_transfer_has_ended() {
    let scene = scene("up-take-late");
    let bench = &scene.bench;
    let (ticket, request, _) = upload_link(&scene).await;
    let form = secret::form_of(&ticket);
    assert!(bench.remote.files().claim(&form, bench.remote.now(), Direction::Upload).is_some());
    let slot = bench.remote.files().slot().unwrap();
    let ending = Ending::of(&bench.remote, form, Direction::Upload);
    let transfer = Transfer::begin(slot, ending, || true).body();
    transfer.end(false);
    assert!(transfer.take_end().is_none(), "something ended it: nothing is left to take");
    assert_eq!(status_of(&scene, &request).await.unwrap()["state"], "failed");
    assert_eq!(bench.log().matches("file transfer ended").count(), 1, "it ended once");
}

// ---- what is written, and where ----

#[tokio::test]
async fn a_folder_that_became_a_link_before_the_file_came_is_not_followed() {
    let scene = scene("up-link-before");
    let (ticket, request, _) = upload_link(&scene).await;
    let elsewhere = scene.bench.root.join("elsewhere-folder");
    std::fs::create_dir_all(&elsewhere).unwrap();
    clear_received(&scene);
    std::os::unix::fs::symlink(&elsewhere, received_of(&scene)).unwrap();
    let (sender, body) = fed(None);
    let task = put(&scene, &ticket, Some("a.txt"), body);
    sender.send(Ok(bytes_of(10))).unwrap();
    drop(sender);
    ended(task).await;
    assert_eq!(status_of(&scene, &request).await.unwrap()["state"], "failed");
    assert!(names_in(&elsewhere).is_empty(), "nothing went through the link");
}

#[tokio::test]
async fn a_folder_that_became_a_file_before_the_file_came_fails_the_upload() {
    let scene = scene("up-file-before");
    let (ticket, request, _) = upload_link(&scene).await;
    clear_received(&scene);
    std::fs::write(received_of(&scene), b"not a folder").unwrap();
    let (sender, body) = fed(None);
    let task = put(&scene, &ticket, Some("a.txt"), body);
    sender.send(Ok(bytes_of(10))).unwrap();
    drop(sender);
    assert_eq!(plainly(answered(task).await), (503, NOT_SAVED));
    assert_eq!(status_of(&scene, &request).await.unwrap()["state"], "failed");
    assert_eq!(std::fs::read(received_of(&scene)).unwrap(), b"not a folder");
}

#[tokio::test]
async fn a_folder_swapped_for_a_link_under_way_changes_nothing() {
    let (scene, ticket, request, sender, task) = upload_under_way("up-swapped").await;
    let folder = received_of(&scene);
    let elsewhere = scene.bench.root.join("elsewhere-folder");
    std::fs::create_dir_all(&elsewhere).unwrap();
    let moved = scene.work.join("moved-away");
    std::fs::rename(&folder, &moved).unwrap();
    std::os::unix::fs::symlink(&elsewhere, &folder).unwrap();
    sender.send(Ok(bytes_of(500))).unwrap();
    drop(sender);
    ended(task).await;
    assert_eq!(status_of(&scene, &request).await.unwrap()["state"], "received");
    assert_eq!(scene.bench.remote.files().state_of(&ticket), Some(State::Done));
    // Everything happened in the folder that was opened, and nothing went through the link.
    let saved = names_in(&moved);
    assert_eq!(saved.len(), 1, "{saved:?}");
    assert_eq!(std::fs::metadata(moved.join(&saved[0])).unwrap().len(), 1500);
    assert!(names_in(&elsewhere).is_empty(), "{:?}", names_in(&elsewhere));
}

#[test]
fn a_piece_is_made_exclusively_and_a_link_of_its_name_is_not_followed() {
    let root = std::env::temp_dir().join(format!("tenawa-piece-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let folder = root.join("tenawa-received");
    std::fs::create_dir_all(&root).unwrap();
    let (first, _file) = Piece::start_as(&folder, "same").unwrap();
    assert!(folder.join(".part-same").is_file(), "a piece is a file called `.part-` and its random part");
    assert!(Piece::start_as(&folder, "same").is_none(), "a name that is there is not taken again");
    drop(first);
    // A link of the name of a piece: nothing is made, and what it leads to is not touched.
    let victim = root.join("victim.txt");
    std::fs::write(&victim, b"mine").unwrap();
    std::os::unix::fs::symlink(&victim, folder.join(".part-linked")).unwrap();
    assert!(Piece::start_as(&folder, "linked").is_none());
    assert_eq!(std::fs::read(&victim).unwrap(), b"mine");
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn a_piece_put_in_place_is_not_removed_when_it_is_dropped_whatever_is_later_called_by_its_name() {
    let root = std::env::temp_dir().join(format!("tenawa-piece-kept-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let folder = root.join("tenawa-received");
    std::fs::create_dir_all(&root).unwrap();
    let (mut piece, _file) = Piece::start_as(&folder, "mine").unwrap();
    let saved = piece.put(at(0), "a.txt").unwrap();
    // Something else is made under the piece's old name; dropping the piece leaves it alone.
    std::fs::write(folder.join(".part-mine"), b"not the piece").unwrap();
    drop(piece);
    assert_eq!(std::fs::read(folder.join(".part-mine")).unwrap(), b"not the piece");
    assert!(folder.join(saved).is_file());
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn a_pipe_called_tenawa_received_is_not_opened_and_nothing_waits_for_it() {
    let root = std::env::temp_dir().join(format!("tenawa-piece-fifo-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).unwrap();
    let folder = root.join("tenawa-received");
    assert!(std::process::Command::new("mkfifo").arg(&folder).status().unwrap().success());
    let (sender, receiver) = std::sync::mpsc::channel();
    let looked = folder.clone();
    std::thread::spawn(move || {
        let _ = sender.send(Piece::start_as(&looked, "any").is_none());
    });
    assert_eq!(
        receiver.recv_timeout(Duration::from_secs(5)),
        Ok(true),
        "opening a pipe would wait for ever for a writer: it is refused as what it is not, a folder"
    );
    let _ = std::fs::remove_file(&folder);
    let _ = std::fs::remove_dir_all(&root);
}

/// A writer that cannot be written to.
struct NoSpace;

impl AsyncWrite for NoSpace {
    fn poll_write(self: Pin<&mut Self>, _: &mut Context<'_>, _: &[u8]) -> Poll<std::io::Result<usize>> {
        Poll::Ready(Err(std::io::Error::other("no space left")))
    }

    fn poll_flush(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<std::io::Result<()>> {
        Poll::Ready(Ok(()))
    }

    fn poll_shutdown(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<std::io::Result<()>> {
        Poll::Ready(Ok(()))
    }
}

/// A writer that takes what it is given and cannot be flushed.
struct Unflushed;

impl AsyncWrite for Unflushed {
    fn poll_write(self: Pin<&mut Self>, _: &mut Context<'_>, bytes: &[u8]) -> Poll<std::io::Result<usize>> {
        Poll::Ready(Ok(bytes.len()))
    }

    fn poll_flush(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<std::io::Result<()>> {
        Poll::Ready(Err(std::io::Error::other("cannot be flushed")))
    }

    fn poll_shutdown(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<std::io::Result<()>> {
        Poll::Ready(Ok(()))
    }
}

/// A body that gives its frames one after the other and ends.
struct Scripted(std::collections::VecDeque<Frame<Bytes>>);

impl Body for Scripted {
    type Data = Bytes;
    type Error = std::io::Error;

    fn poll_frame(
        mut self: Pin<&mut Self>,
        _: &mut Context<'_>,
    ) -> Poll<Option<Result<Frame<Bytes>, std::io::Error>>> {
        Poll::Ready(self.0.pop_front().map(Ok))
    }
}

/// A writer that takes what it is given and keeps nothing.
struct Discarding;

impl AsyncWrite for Discarding {
    fn poll_write(self: Pin<&mut Self>, _: &mut Context<'_>, bytes: &[u8]) -> Poll<std::io::Result<usize>> {
        Poll::Ready(Ok(bytes.len()))
    }

    fn poll_flush(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<std::io::Result<()>> {
        Poll::Ready(Ok(()))
    }

    fn poll_shutdown(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<std::io::Result<()>> {
        Poll::Ready(Ok(()))
    }
}

/// The reading of `frames`, then the end of the body, into `writer`, for a transfer that is under way.
async fn pumped_frames<W: AsyncWrite + Unpin>(
    scene: &Scene,
    frames: Vec<Frame<Bytes>>,
    writer: &mut W,
) -> Result<u64, Refused> {
    let bench = &scene.bench;
    let (_, request, _) = upload_link(scene).await;
    let form = {
        let links = bench.remote.files().links();
        links.iter().find(|link| link.request.as_deref() == Some(request.as_str())).unwrap().form.clone()
    };
    assert!(bench.remote.files().claim(&form, bench.remote.now(), Direction::Upload).is_some());
    let ending = Ending::of(&bench.remote, form, Direction::Upload);
    let pressing = Transfer::begin(bench.remote.files().slot().unwrap(), ending, || true);
    let mut body = Scripted(frames.into());
    tokio::time::timeout(Duration::from_secs(20), pump(&mut body, writer, pressing.transfer()))
        .await
        .expect("the body ended, so the reading ends")
}

/// The reading of a body of 100 bytes that then ends, into `writer`, for a transfer that is under way.
async fn pumped_into<W: AsyncWrite + Unpin>(scene: &Scene, writer: &mut W) -> Result<u64, Refused> {
    pumped_frames(scene, vec![Frame::data(bytes_of(100))], writer).await
}

#[tokio::test]
async fn a_body_of_exactly_the_bound_is_read_and_one_byte_more_is_refused() {
    // Into a writer that keeps nothing: no byte of it goes to a disk.
    let scene = scene("up-bound-exact");
    let piece = Bytes::from(vec![5u8; 1024 * 1024]);
    let pieces = usize::try_from(MAX_FILE_BYTES / (1024 * 1024)).unwrap();
    let frames = || (0..pieces).map(|_| Frame::data(piece.clone())).collect::<Vec<_>>();
    let whole = pumped_frames(&scene, frames(), &mut Discarding).await;
    assert!(matches!(whole, Ok(total) if total == MAX_FILE_BYTES));
    let mut more = frames();
    more.push(Frame::data(Bytes::from_static(b"!")));
    assert!(matches!(pumped_frames(&scene, more, &mut Discarding).await, Err(Refused::TooBig)));
}

#[tokio::test]
async fn a_frame_that_is_no_data_is_passed_over_and_what_comes_after_it_is_read() {
    let scene = scene("up-trailers");
    let frames =
        vec![Frame::data(bytes_of(10)), Frame::trailers(hyper::HeaderMap::new()), Frame::data(bytes_of(20))];
    let read = pumped_frames(&scene, frames, &mut Discarding).await;
    assert!(matches!(read, Ok(30)));
}

#[test]
fn a_piece_dropped_on_a_runtime_thread_is_removed_in_the_blocking_pool() {
    runtime_with_the_pool_held().block_on(async {
        let root = std::env::temp_dir().join(format!("tenawa-piece-pool-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let folder = root.join("tenawa-received");
        std::fs::create_dir_all(&root).unwrap();
        let (piece, _file) = Piece::start_as(&folder, "pool").unwrap();
        let release = hold_the_pool().await;
        drop(piece);
        assert!(piece_in(&folder).is_some(), "while the pool is held nothing is removed on this thread");
        release.send(()).unwrap();
        until("the piece to be removed", || piece_in(&folder).is_none()).await;
        let _ = std::fs::remove_dir_all(&root);
    });
}

#[tokio::test]
async fn a_piece_is_gone_before_a_transfer_whose_file_could_not_be_put_is_told_to_have_failed() {
    // The twenty names of this second are taken by files that were there.
    let scene = scene("up-gone-before-failed");
    let (ticket, _request, _) = upload_link(&scene).await;
    let folder = received_of(&scene);
    std::fs::create_dir_all(&folder).unwrap();
    let time = scene.bench.remote.now().format("%Y%m%d-%H%M%S").to_string();
    for taken in 0..MAX_SAME_NAME {
        let number = taken + 1;
        let name = if number == 1 { format!("{time}-a.txt") } else { format!("{time}-{number}-a.txt") };
        std::fs::write(folder.join(name), b"there").unwrap();
    }
    // What the disk looks like at the moment the registry is told that the transfer failed.
    let seen = Arc::new(Mutex::new(None));
    let (looking, at_the_end) = (folder.clone(), seen.clone());
    AT_THE_END_OF.lock().unwrap().insert(
        secret::form_of(&ticket),
        Box::new(move || *at_the_end.lock().unwrap() = Some(piece_in(&looking))),
    );
    let (sender, body) = fed(None);
    let task = put(&scene, &ticket, Some("a.txt"), body);
    sender.send(Ok(bytes_of(10))).unwrap();
    drop(sender);
    ended(task).await;
    assert_eq!(*seen.lock().unwrap(), Some(None), "no piece was left when the failure was told");
}

#[tokio::test]
async fn the_record_of_an_upload_is_kept_from_the_moment_its_transfer_ended() {
    let scene = scene("up-record-from-end");
    let (ticket, request, _) = upload_link(&scene).await;
    let (sender, body) = fed(None);
    let task = put(&scene, &ticket, Some("a.txt"), body);
    sender.send(Ok(bytes_of(10))).unwrap();
    drop(sender);
    ended(task).await;
    // Still there just before ten minutes after the end.
    scene.bench.pass(u64::try_from(RESULT_KEPT_S).unwrap() - 1);
    scene.bench.remote.files().sweep(scene.bench.remote.now());
    assert_eq!(state_of_request(&scene, &request).await, "received");
}

#[tokio::test]
async fn a_piece_that_cannot_be_written_is_a_refusal_for_the_disk() {
    let scene = scene("up-disk-full");
    let refused = pumped_into(&scene, &mut NoSpace).await.unwrap_err();
    assert!(matches!(refused, Refused::Disk));
    assert_eq!(plainly(told_for(refused)), (503, NOT_SAVED));
}

#[tokio::test]
async fn a_piece_that_cannot_be_flushed_is_a_refusal_for_the_disk_too() {
    let scene = scene("up-disk-unflushed");
    assert!(matches!(pumped_into(&scene, &mut Unflushed).await, Err(Refused::Disk)));
}

// ---- the file work of an upload is not done on a runtime thread ----

/// A task that counts, to show that the runtime's thread is free.
fn probe() -> (Arc<std::sync::atomic::AtomicUsize>, tokio::task::JoinHandle<()>) {
    let count = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let counting = count.clone();
    let task = tokio::spawn(async move {
        for _ in 0..5 {
            counting.fetch_add(1, Ordering::SeqCst);
            tokio::task::yield_now().await;
        }
    });
    (count, task)
}

#[test]
fn the_folder_and_the_piece_are_made_in_the_blocking_pool_and_not_on_the_runtime_thread() {
    runtime_with_the_pool_held().block_on(async {
        let scene = scene("up-start-off-thread");
        let (ticket, _, _) = upload_link(&scene).await;
        clear_received(&scene);
        let release = hold_the_pool().await;
        let (sender, body) = fed(None);
        let task = put(&scene, &ticket, Some("a.txt"), body);
        sender.send(Ok(bytes_of(10))).unwrap();
        let (count, ran) = probe();
        ran.await.unwrap();
        assert_eq!(count.load(Ordering::SeqCst), 5, "the runtime's thread is free");
        assert_eq!(
            scene.bench.remote.files().state_of(&ticket),
            Some(State::Claimed),
            "the upload is under way"
        );
        assert!(!received_of(&scene).exists(), "while the pool is held the folder is not made");
        release.send(()).unwrap();
        until("the folder to be made", || received_of(&scene).is_dir()).await;
        drop(sender);
        ended(task).await;
    });
}

#[test]
fn a_piece_is_written_in_the_blocking_pool_and_not_on_the_runtime_thread() {
    runtime_with_the_pool_held().block_on(async {
        let scene = scene("up-write-off-thread");
        let (ticket, _, _) = upload_link(&scene).await;
        let (sender, body) = fed(None);
        let task = put(&scene, &ticket, Some("a.txt"), body);
        let folder = received_of(&scene);
        until("a piece", || piece_in(&folder).is_some()).await;
        let release = hold_the_pool().await;
        sender.send(Ok(bytes_of(1000))).unwrap();
        let (count, ran) = probe();
        ran.await.unwrap();
        assert_eq!(count.load(Ordering::SeqCst), 5, "the runtime's thread is free");
        let piece = folder.join(piece_in(&folder).unwrap());
        assert_eq!(std::fs::metadata(&piece).unwrap().len(), 0, "while the pool is held nothing is written");
        release.send(()).unwrap();
        until("the bytes to be written", || std::fs::metadata(&piece).is_ok_and(|meta| meta.len() == 1000))
            .await;
        drop(sender);
        ended(task).await;
    });
}

#[test]
fn the_file_is_put_under_its_name_in_the_blocking_pool_and_not_on_the_runtime_thread() {
    runtime_with_the_pool_held().block_on(async {
        let scene = scene("up-put-off-thread");
        let (ticket, request, _) = upload_link(&scene).await;
        let (sender, body) = fed(None);
        let task = put(&scene, &ticket, Some("a.txt"), body);
        sender.send(Ok(bytes_of(1000))).unwrap();
        let folder = received_of(&scene);
        let piece = || piece_in(&folder);
        until("the bytes to be written", || {
            piece()
                .is_some_and(|name| std::fs::metadata(folder.join(name)).is_ok_and(|meta| meta.len() == 1000))
        })
        .await;
        let release = hold_the_pool().await;
        drop(sender);
        let (count, ran) = probe();
        ran.await.unwrap();
        assert_eq!(count.load(Ordering::SeqCst), 5, "the runtime's thread is free");
        // The last step waits for the pool: the piece is still the piece, the link is still taken.
        assert!(piece().is_some(), "{:?}", names_in(&folder));
        assert_eq!(status_of(&scene, &request).await.unwrap()["state"], "receiving");
        release.send(()).unwrap();
        ended(task).await;
        assert_eq!(status_of(&scene, &request).await.unwrap()["state"], "received");
    });
}

#[test]
fn a_request_dropped_while_the_last_step_waits_in_the_pool_still_ends_as_received() {
    runtime_with_the_pool_held().block_on(async {
        let scene = scene("up-dropped-in-the-last-step");
        let (ticket, request, _) = upload_link(&scene).await;
        let (sender, body) = fed(None);
        let task = put(&scene, &ticket, Some("a.txt"), body);
        sender.send(Ok(bytes_of(1000))).unwrap();
        let folder = received_of(&scene);
        until("the bytes to be written", || {
            piece_in(&folder)
                .is_some_and(|name| std::fs::metadata(folder.join(name)).is_ok_and(|meta| meta.len() == 1000))
        })
        .await;
        let release = hold_the_pool().await;
        drop(sender);
        // The request has reached its last step (it waits for the pool) when it is dropped.
        settle().await;
        task.abort();
        let _ = task.await;
        release.send(()).unwrap();
        until("the file to be put under its name", || {
            scene.bench.remote.files().state_of(&ticket) == Some(State::Done)
        })
        .await;
        assert_eq!(status_of(&scene, &request).await.unwrap()["state"], "received");
        assert_eq!(names_in(&folder).len(), 1, "the file, and no piece: {:?}", names_in(&folder));
    });
}

/// An upload whose bytes are all written and whose last step waits for the
/// pool, which `runtime_with_the_pool_held` holds: `(scene, ticket, the
/// request of the link, the request's task, the release of the pool)`.
async fn upload_at_its_last_step(
    name: &str,
) -> (Scene, String, String, tokio::task::JoinHandle<Served>, std::sync::mpsc::Sender<()>) {
    let scene = scene(name);
    let (ticket, request, _) = upload_link(&scene).await;
    let (sender, body) = fed(None);
    let task = put(&scene, &ticket, Some("a.txt"), body);
    sender.send(Ok(bytes_of(1000))).unwrap();
    let folder = received_of(&scene);
    until("the bytes to be written", || {
        piece_in(&folder)
            .is_some_and(|name| std::fs::metadata(folder.join(name)).is_ok_and(|meta| meta.len() == 1000))
    })
    .await;
    let release = hold_the_pool().await;
    drop(sender);
    settle().await;
    (scene, ticket, request, task, release)
}

#[test]
fn a_session_hidden_while_the_last_step_waits_in_the_pool_gets_no_file_under_its_name() {
    runtime_with_the_pool_held().block_on(async {
        let (scene, _ticket, request, task, release) = upload_at_its_last_step("up-hidden-last-step").await;
        let store = scene.bench.remote.store().clone();
        store.set_mark(Mark::Hidden, &scene.session).unwrap();
        release.send(()).unwrap();
        ended(task).await;
        store.clear_mark(Mark::Hidden, &scene.session).unwrap();
        assert_eq!(state_of_request(&scene, &request).await, "failed");
        assert!(names_after(&received_of(&scene)).await.is_empty(), "no file, and no piece");
    });
}

#[test]
fn a_link_forgotten_while_the_last_step_waits_in_the_pool_gets_no_file_under_its_name() {
    runtime_with_the_pool_held().block_on(async {
        let (scene, _ticket, _request, task, release) = upload_at_its_last_step("up-kept-last-step").await;
        // Its connection is gone from the memory (and still stands in the store).
        scene.bench.remote.files().connection_gone(&scene.maker);
        release.send(()).unwrap();
        ended(task).await;
        assert!(names_after(&received_of(&scene)).await.is_empty(), "no file, and no piece");
    });
}

#[tokio::test]
async fn an_end_that_was_taken_and_is_dropped_without_an_ending_ends_the_transfer_as_failed() {
    let scene = scene("up-taken-dropped");
    let bench = &scene.bench;
    let (ticket, request, _) = upload_link(&scene).await;
    let form = secret::form_of(&ticket);
    assert!(bench.remote.files().claim(&form, bench.remote.now(), Direction::Upload).is_some());
    let slot = bench.remote.files().slot().unwrap();
    let ending = Ending::of(&bench.remote, form, Direction::Upload);
    let transfer = Transfer::begin(slot, ending, || true).body();
    assert_eq!(state_of_request(&scene, &request).await, "receiving");
    drop(transfer.take_end().expect("nothing ended it"));
    assert_eq!(state_of_request(&scene, &request).await, "failed");
}

#[test]
fn the_transfers_time_passing_while_the_last_step_waits_in_the_pool_does_not_fail_it() {
    use crate::remote::limits::TRANSFER_TIME;
    runtime_with_the_pool_held().block_on(async {
        tokio::time::pause();
        let scene = scene("up-time-in-the-last-step");
        let (ticket, request, _) = upload_link(&scene).await;
        let (sender, body) = fed(None);
        let task = put(&scene, &ticket, Some("a.txt"), body);
        sender.send(Ok(bytes_of(1000))).unwrap();
        let folder = received_of(&scene);
        until("the bytes to be written", || {
            piece_in(&folder)
                .is_some_and(|name| std::fs::metadata(folder.join(name)).is_ok_and(|meta| meta.len() == 1000))
        })
        .await;
        let release = hold_the_pool().await;
        drop(sender);
        settle().await;
        // Its time and the check interval pass while the last step waits.
        tokio::time::advance(TRANSFER_TIME + WATCH_EVERY * 2).await;
        settle().await;
        release.send(()).unwrap();
        ended(task).await;
        assert_eq!(status_of(&scene, &request).await.unwrap()["state"], "received");
        assert_eq!(names_in(&folder).len(), 1);
    });
}

// ---- the name an upload is saved under ----

#[test]
fn a_name_is_percent_decoded_as_utf_8_and_a_plus_is_a_plus() {
    assert_eq!(saved_name(Some("%EC%82%AC%EC%A7%84%201.jpg")), "사진 1.jpg");
    assert_eq!(saved_name(Some("a+b%2Bc.txt")), "a+b+c.txt");
    assert_eq!(saved_name(Some("plain.txt")), "plain.txt");
}

#[test]
fn a_name_that_is_missing_or_cannot_be_decoded_is_upload() {
    assert_eq!(saved_name(None), NAMELESS_UPLOAD);
    for broken in ["%", "%4", "%zz", "a%2", "%FF%FE", "%C3"] {
        assert_eq!(saved_name(Some(broken)), NAMELESS_UPLOAD, "{broken}");
    }
}

#[test]
fn a_name_has_no_slash_and_no_backslash_and_cannot_leave_the_folder() {
    // (Literal characters: what the header was decoded to is the business of the decoding's own test.)
    assert_eq!(saved_name(Some("../../CLAUDE.md")), "....CLAUDE.md");
    assert_eq!(saved_name(Some("a\\b\\..\\c.txt")), "ab..c.txt");
}

#[test]
fn a_name_has_no_control_character_and_none_of_the_marks_the_page_leaves_out() {
    assert_eq!(saved_name(Some("a\u{0}b\u{a}c\td\u{1b}e.txt")), "abcde.txt");
    // A direction mark and a zero-width mark (the page's own list).
    assert_eq!(saved_name(Some("a\u{202e}b\u{200b}c.txt")), "abc.txt");
    for mark in ['\u{202e}', '\u{200b}', '\u{feff}', '\u{2066}', '\u{07}'] {
        assert!(!page::is_shown(mark), "{mark:?}");
    }
}

#[test]
fn a_name_of_blanks_is_upload_and_blanks_at_its_ends_are_dropped() {
    assert_eq!(saved_name(Some("   ")), NAMELESS_UPLOAD);
    assert_eq!(saved_name(Some("  a b  ")), "a b");
}

#[test]
fn a_name_is_at_most_a_hundred_and_twenty_characters() {
    let long = "x".repeat(500);
    assert_eq!(saved_name(Some(&long)), "x".repeat(MAX_UPLOAD_NAME_CHARS));
    assert_eq!(saved_name(Some(&"x".repeat(MAX_UPLOAD_NAME_CHARS))).chars().count(), MAX_UPLOAD_NAME_CHARS);
    assert_eq!(
        saved_name(Some(&"x".repeat(MAX_UPLOAD_NAME_CHARS - 1))).chars().count(),
        MAX_UPLOAD_NAME_CHARS - 1
    );
}

#[test]
fn a_name_is_at_most_two_hundred_bytes_and_is_cut_between_characters() {
    // Three bytes each: as many as fit under the bound, and no half of one.
    let hangul = "가".repeat(100);
    let fit = MAX_UPLOAD_NAME_BYTES / 3;
    let saved = saved_name(Some(&hangul));
    assert_eq!(saved, "가".repeat(fit));
    assert!(saved.len() <= MAX_UPLOAD_NAME_BYTES);
    // Two bytes each: a hundred of them are within both bounds.
    let two = "é".repeat(100);
    let saved = saved_name(Some(&two));
    assert_eq!(saved.chars().count(), 100, "100 characters of two bytes fit");
    assert!(saved.len() <= MAX_UPLOAD_NAME_BYTES);
}
