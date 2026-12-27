//! Tests of a file on its way out: the query and the header, the making of a link, the page
//! and the button, the transfer and its ends, hidden sessions, and connections that are gone.

use super::*;

// ---- what is looked up in a query ----

#[test]
fn the_ticket_is_the_first_value_named_ticket_in_a_query() {
    assert_eq!(ticket_of("ticket=ab12").as_deref(), Some("ab12"));
    assert_eq!(ticket_of("a=1&ticket=ab%2012&b=2").as_deref(), Some("ab 12"));
    assert_eq!(ticket_of("a=1&ticket=x&ticket=y").as_deref(), Some("x"));
    assert_eq!(ticket_of("tickets=ab12&Ticket=cd"), None);
    assert_eq!(ticket_of(""), None);
}

// ---- the header of a download ----

#[test]
fn a_name_is_written_into_the_header_so_that_nothing_in_it_can_end_the_header() {
    let header = |name: &str| content_disposition(name);
    assert_eq!(header("chart.png"), "attachment; filename*=UTF-8''chart.png");
    // Hangul: three bytes of UTF-8 for each syllable.
    assert_eq!(header("파일.txt"), "attachment; filename*=UTF-8''%ED%8C%8C%EC%9D%BC.txt");
    // A quote, a space, a line break, the characters of the encoding itself.
    assert_eq!(header("a \"b\".txt"), "attachment; filename*=UTF-8''a%20%22b%22.txt");
    assert_eq!(header("x\r\ny%z'(1)*"), "attachment; filename*=UTF-8''x%0D%0Ay%25z%27%281%29%2A");
    // What may stand as it is.
    assert_eq!(header("A-z_0.9~!#$&+^`|"), "attachment; filename*=UTF-8''A-z_0.9~!#$&+^`|");
}

#[test]
fn the_separators_of_a_header_are_written_with_a_percent_too() {
    // (The case of the digits is another guard's: compared in lower case.)
    assert_eq!(
        content_disposition("a;b,c=d.txt").to_ascii_lowercase(),
        "attachment; filename*=utf-8''a%3bb%2cc%3dd.txt"
    );
}

// ---- the tool ----

#[tokio::test]
async fn a_link_is_made_for_a_file_of_the_start_folder_and_answers_with_its_address() {
    let scene = scene("made");
    let (ticket, result) = made(&scene).await;
    assert_eq!(
        result["url"].as_str().unwrap(),
        format!("https://tenawa.test/file?ticket={ticket}"),
        "{result}"
    );
    assert_eq!(result["name"], "chart.png");
    assert_eq!(result["bytes"], 120 * 1024);
    assert_eq!(result["expires_at"], rfc3339(scene.bench.remote.now() + TimeDelta::seconds(life())));
    assert_eq!(result.as_object().unwrap().len(), 4, "{result}");
    assert_eq!(scene.bench.remote.files().state_of(&ticket), Some(State::Waiting));
    // The same file by its full path is the same file.
    let full = scene.work.join("out").join("chart.png");
    let again = ask(&scene.bench, &scene.session, Some(full.to_str().unwrap())).await.unwrap();
    assert_eq!(again["bytes"], 120 * 1024);
}

#[tokio::test]
async fn where_no_address_can_be_given_no_link_is_made() {
    // The entrance does not listen (what the entrance knows, not what the settings say).
    let scene = scene("not-listening");
    scene.bench.remote.set_bound(None);
    let refused = ask(&scene.bench, &scene.session, Some("out/chart.png")).await.unwrap_err();
    assert_eq!(refused.code, ErrorCode::Unsupported, "{refused:?}");

    // The settings close the entrance: a computer joined to a main one,
    // or the entrance switched off, whatever still listens.
    for closed in ["role = \"member\"\n", "[remote]\nenabled = false\n"] {
        let scene = scene_with("closed", &format!("{closed}{OUTSIDE}"));
        let refused = ask(&scene.bench, &scene.session, Some("out/chart.png")).await.unwrap_err();
        assert_eq!(refused.code, ErrorCode::Unsupported, "{closed}: {refused:?}");
    }

    // No outside address: nothing that opens from outside.
    let scene = scene_with("no-address", "");
    let refused = ask(&scene.bench, &scene.session, Some("out/chart.png")).await.unwrap_err();
    assert_eq!(refused.code, ErrorCode::Unsupported, "{refused:?}");
    assert_eq!(scene.bench.remote.files().kept(), 0);
}

#[tokio::test]
async fn what_the_caller_or_the_engine_leaves_out_is_refused() {
    let scene = scene("left-out");
    let no_path = ask(&scene.bench, &scene.session, None).await.unwrap_err();
    assert_eq!(no_path.code, ErrorCode::InvalidInput, "{no_path:?}");
    assert!(no_path.message.contains("`path` is required"), "{no_path:?}");
    // An input of another action is not this one's, and the inputs are bounded.
    let dispatcher = scene.bench.remote.dispatcher();
    let caller = app();
    let call = |input: Value| dispatcher.call(&caller, "file_link", input);
    let upload =
        call(json!({"action": "upload", "id": scene.session, "path": "out/chart.png"})).await.unwrap_err();
    assert_eq!(upload.code, ErrorCode::InvalidInput, "{upload:?}");
    let long_path = call(json!({"action": "download", "id": scene.session, "path": "p".repeat(4097)}));
    let long_path = long_path.await.unwrap_err();
    assert!(long_path.message.contains("1 to 4096 characters"), "{long_path:?}");
    let long_id = call(json!({"action": "download", "id": "i".repeat(201), "path": "x"})).await.unwrap_err();
    assert!(long_id.message.contains("1 to 200 characters"), "{long_id:?}");

    // An engine that does not say where the session was started.
    let bench = bench("no-folder", OUTSIDE);
    let session = bench.fake.add_terminal(json!({"name": "agent", "cwd": ""}));
    let refused = ask(&bench, &session, Some("out/chart.png")).await.unwrap_err();
    assert_eq!(refused.code, ErrorCode::EngineError, "{refused:?}");
    assert_eq!(bench.remote.files().kept() + scene.bench.remote.files().kept(), 0);
}

#[tokio::test]
async fn a_session_that_had_finished_before_the_call_gets_no_link() {
    let scene = scene("finished-before");
    scene.bench.fake.finish(&scene.session, 0);
    let refused = ask(&scene.bench, &scene.session, Some("out/chart.png")).await.unwrap_err();
    assert_eq!(refused.code, ErrorCode::NotFound, "{refused:?}");
    assert_eq!(scene.bench.remote.files().kept(), 0);
}

#[tokio::test]
async fn a_session_that_is_hidden_or_finished_while_the_engine_is_asked_gets_no_link() {
    for (what, hides) in [("hidden", true), ("finished", false)] {
        let meanwhile: Meanwhile = Arc::default();
        let wrapped = meanwhile.clone();
        let bench = bench_over(&format!("meanwhile-{what}"), OUTSIDE, |fake| {
            Arc::new(HappensWhileAsked { fake, meanwhile: wrapped })
        });
        let (session, _) = put_session(&bench);
        let (store, fake, address) = (bench.remote.store().clone(), bench.fake.clone(), session.clone());
        *meanwhile.lock().unwrap() = Some(Box::new(move || {
            if hides {
                store.set_mark(Mark::Hidden, &address).unwrap();
            } else {
                fake.finish(&address, 0);
            }
        }));
        let refused = ask(&bench, &session, Some("out/chart.png")).await.unwrap_err();
        assert_eq!(refused.code, ErrorCode::NotFound, "{what}: {refused:?}");
        assert!(meanwhile.lock().unwrap().is_none(), "{what}: the engine was asked while the hook was set");
        assert_eq!(bench.remote.files().kept(), 0, "{what}");
    }
}

#[test]
fn a_session_hidden_while_the_engine_is_asked_is_told_nothing_before_any_file_work_is_asked_of_the_pool() {
    runtime_with_the_pool_held().block_on(async {
        let meanwhile: Meanwhile = Arc::default();
        let wrapped = meanwhile.clone();
        let bench = bench_over("meanwhile-pool-held", OUTSIDE, |fake| {
            Arc::new(HappensWhileAsked { fake, meanwhile: wrapped })
        });
        let (session, _) = put_session(&bench);
        let (store, address) = (bench.remote.store().clone(), session.clone());
        *meanwhile.lock().unwrap() = Some(Box::new(move || {
            store.set_mark(Mark::Hidden, &address).unwrap();
        }));
        // The pool is held: a call that asked it for anything would wait.
        let _release = hold_the_pool().await;
        let told = tokio::time::timeout(Duration::from_secs(5), ask(&bench, &session, Some("out/chart.png")))
            .await
            .expect("the call was answered without the pool");
        assert_eq!(told.unwrap_err().code, ErrorCode::NotFound);
    });
}

#[tokio::test]
async fn a_session_of_another_computer_gets_no_link() {
    let scene = scene("another-computer");
    let this = scene.bench.remote.dispatcher().context().this_computer().clone();
    let others = Arc::new(WithAnotherComputer { this: tenawa_tools::ThisComputerOnly(this) });
    let context = scene.bench.remote.dispatcher().context().clone().with_computers(others);
    let links = scene.bench.remote.files().clone();
    let dispatcher =
        tenawa_tools::Dispatcher::new(context, tenawa_tools::builtin_tools(tools(links.clone())).unwrap());
    let refused = dispatcher
        .call(&app(), "file_link", json!({"action": "download", "id": "mb/t1", "path": "out/chart.png"}))
        .await
        .unwrap_err();
    assert_eq!(refused.code, ErrorCode::Unsupported, "{refused:?}");
    assert_eq!(links.kept(), 0);
    // This computer's own session through the same stand-in is served.
    let own = dispatcher
        .call(
            &app(),
            "file_link",
            json!({"action": "download", "id": scene.session, "path": "out/chart.png"}),
        )
        .await;
    assert!(own.is_ok(), "{own:?}");
}

#[tokio::test]
async fn the_seventeenth_link_is_refused_with_the_time_until_the_first_runs_out() {
    let scene = scene("seventeen");
    let first = scene.bench.remote.now();
    for _ in 0..MAX_FILE_LINKS {
        ask(&scene.bench, &scene.session, Some("out/chart.png")).await.unwrap();
        scene.bench.pass(10);
    }
    // The first was made 160 s ago.
    let refused = ask(&scene.bench, &scene.session, Some("out/chart.png")).await.unwrap_err();
    assert_eq!(refused.code, ErrorCode::SlowDown, "{refused:?}");
    assert_eq!(refused.to_json()["retry_after_s"], life() - 10 * i64::try_from(MAX_FILE_LINKS).unwrap());
    assert_eq!(scene.bench.remote.files().kept(), MAX_FILE_LINKS);
    // With less than a second left on the first, the answer is still to
    // try in a second.
    let almost = first + TimeDelta::seconds(life()) - TimeDelta::milliseconds(500);
    let refused = scene.bench.remote.files().make("x".to_string(), "c1", "t1", download(1), almost);
    assert_eq!(refused.unwrap_err().retry_after_s, 1);
}

// ---- the entrance asks the memory ----

#[tokio::test]
async fn a_page_shows_the_file_only_while_the_link_waits() {
    let scene = scene("page");
    let bench = &scene.bench;
    let (ticket, _) = made(&scene).await;
    let (settings, addresses) = (bench.settings(), addresses(bench));
    let look = |ticket: &str| page_of(&look(&bench.remote, &settings, &addresses, Some(ticket)));

    let (status, html) = look(&ticket);
    assert_eq!(status, 200);
    assert!(html.contains("chart.png") && html.contains("120.0 KiB"), "{html}");
    assert!(html.contains(&format!("action=\"https://tenawa.test/file?ticket={ticket}\"")), "{html}");

    // Unknown and being used: one and the same page.
    let unknown = look("0123456789abcdef0123456789abcdef");
    assert_eq!(unknown.0, 404);
    let (used, _) = made(&scene).await;
    assert!(
        bench
            .remote
            .files()
            .claim(&secret::form_of(&used), bench.remote.now(), Direction::Download)
            .is_some()
    );
    assert_eq!(look(&used), unknown, "being used");
}

#[tokio::test]
async fn a_request_without_a_ticket_opens_nothing_either() {
    let scene = scene("no-ticket");
    let bench = &scene.bench;
    let (settings, addresses) = (bench.settings(), addresses(bench));
    let page = crate::remote::page::link_gone(Lang::of(&settings));
    assert_eq!(page_of(&look(&bench.remote, &settings, &addresses, None)), (404, page.clone()));
    assert_eq!(page_of(&take(&bench.remote, &settings, None).await), (404, page));
    // They count as requests with an address that opens nothing: the
    // bound is reached by them, the ones above included.
    for _ in 2..WRONG_TICKETS_PER_MINUTE {
        assert_eq!(page_of(&look(&bench.remote, &settings, &addresses, None)).0, 404);
    }
    assert!(matches!(take(&bench.remote, &settings, None).await, Served::Wait { .. }));
}

#[tokio::test]
async fn a_file_that_is_not_the_one_of_the_link_is_not_opened() {
    let scene = scene("same-file");
    let dir = scene.bench.root.join("identity");
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("a.bin");
    let modified = SystemTime::UNIX_EPOCH + Duration::new(1_000_000_000, 500);
    let write = |path: &Path, bytes: &[u8]| {
        std::fs::write(path, bytes).unwrap();
        File::options().write(true).open(path).unwrap().set_modified(modified).unwrap();
    };
    let fresh = |bytes: &[u8]| {
        write(&path, bytes);
        Source::of(path.clone(), &std::fs::metadata(&path).unwrap())
    };

    assert!(fresh(b"0123456789").open_same().is_some(), "the file itself");

    // Another file in its place with the size and the time of the first.
    let was = fresh(b"0123456789");
    write(&dir.join("b.bin"), b"abcdefghij");
    std::fs::rename(dir.join("b.bin"), &path).unwrap();
    assert!(was.open_same().is_none(), "another inode");

    // The same file, longer, with the time put back.
    let was = fresh(b"0123456789");
    let mut file = File::options().append(true).open(&path).unwrap();
    std::io::Write::write_all(&mut file, b"!").unwrap();
    file.set_modified(modified).unwrap();
    assert!(was.open_same().is_none(), "another size");

    // The same size, changed a few seconds later, and a few nanoseconds later.
    for later in [Duration::new(1_000_000_005, 500), Duration::new(1_000_000_000, 700)] {
        let was = fresh(b"0123456789");
        File::options()
            .write(true)
            .open(&path)
            .unwrap()
            .set_modified(SystemTime::UNIX_EPOCH + later)
            .unwrap();
        assert!(was.open_same().is_none(), "changed at {later:?}");
    }

    // A symbolic link in its place that leads to the very same file.
    let was = fresh(b"0123456789");
    std::fs::rename(&path, dir.join("real.bin")).unwrap();
    std::os::unix::fs::symlink(dir.join("real.bin"), &path).unwrap();
    assert!(was.open_same().is_none(), "a symbolic link");
    std::fs::remove_file(&path).unwrap();

    // A named pipe in its place: opening it would wait for ever for a
    // writer, so it is not opened at all.
    let was = fresh(b"0123456789");
    std::fs::remove_file(&path).unwrap();
    assert!(std::process::Command::new("mkfifo").arg(&path).status().unwrap().success());
    let (sender, receiver) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let _ = sender.send(was.open_same().is_none());
    });
    assert_eq!(
        receiver.recv_timeout(Duration::from_secs(5)),
        Ok(true),
        "a pipe is not opened, and nothing waits"
    );
    std::fs::remove_file(&path).unwrap();

    // A folder in its place, and nothing in its place.
    let was = fresh(b"0123456789");
    std::fs::remove_file(&path).unwrap();
    std::fs::create_dir(&path).unwrap();
    assert!(was.open_same().is_none(), "a folder");
    std::fs::remove_dir(&path).unwrap();
    assert!(was.open_same().is_none(), "nothing");
}

#[tokio::test]
async fn a_link_whose_file_is_gone_fails_and_gets_the_page_of_an_address_that_opens_nothing() {
    let scene = scene("file-gone");
    let bench = &scene.bench;
    let (ticket, _) = made(&scene).await;
    std::fs::remove_file(scene.work.join("out/chart.png")).unwrap();
    let settings = bench.settings();
    let taken = take(&bench.remote, &settings, Some(&ticket)).await;
    let (status, html) = page_of(&taken);
    assert_eq!(status, 404);
    assert_eq!(html, crate::remote::page::link_gone(Lang::of(&settings)));
    assert_eq!(bench.remote.files().state_of(&ticket), Some(State::Failed));
}

#[tokio::test]
async fn a_file_is_sent_whole_and_the_link_is_done_and_one_line_is_written() {
    let scene = scene("sent");
    let bench = &scene.bench;
    let (ticket, _) = made(&scene).await;
    let settings = bench.settings();
    let download = file_of(take(&bench.remote, &settings, Some(&ticket)).await);
    assert_eq!((download.name.as_str(), download.size), ("chart.png", 120 * 1024));
    assert_eq!(bench.remote.files().state_of(&ticket), Some(State::Claimed));
    let bytes = download.body.collect().await.unwrap().to_bytes();
    assert_eq!(bytes.len(), 120 * 1024);
    assert!(bytes.iter().all(|byte| *byte == 7));
    assert_eq!(bench.remote.files().state_of(&ticket), Some(State::Done));
    let log = bench.log();
    assert_eq!(log.matches("file transfer ended").count(), 1, "{log}");
    assert!(log.contains("file transfer ended: download, 122880 bytes"), "{log}");
    assert!(!log.contains(&ticket) && !log.contains("chart") && !log.contains("tenawa.test"), "{log}");
}

#[tokio::test]
async fn a_transfer_that_is_dropped_before_its_end_has_failed() {
    let scene = scene("dropped");
    let bench = &scene.bench;
    let settings = bench.settings();
    // Dropped before a byte, and after a piece.
    let (untouched, _) = made(&scene).await;
    drop(file_of(take(&bench.remote, &settings, Some(&untouched)).await));
    assert_eq!(bench.remote.files().state_of(&untouched), Some(State::Failed));

    let (cut, _) = made(&scene).await;
    let mut download = file_of(take(&bench.remote, &settings, Some(&cut)).await);
    let frame = download.body.frame().await.unwrap().unwrap().into_data().unwrap();
    assert!(frame.len() <= CHUNK, "{}", frame.len());
    let first = frame.len();
    drop(download);
    assert_eq!(bench.remote.files().state_of(&cut), Some(State::Failed));
    let log = bench.log();
    assert_eq!(log.matches("file transfer ended").count(), 2, "{log}");
    assert!(log.contains(" 0 bytes"), "{log}");
    assert!(log.contains(&format!(" {first} bytes")), "{log}");
}

#[tokio::test]
async fn an_empty_file_is_sent_and_the_link_is_done() {
    let scene = scene("empty");
    let bench = &scene.bench;
    std::fs::write(scene.work.join("out/empty.txt"), b"").unwrap();
    let result = ask(bench, &scene.session, Some("out/empty.txt")).await.unwrap();
    let ticket = result["url"].as_str().unwrap().rsplit('=').next().unwrap().to_string();
    let settings = bench.settings();
    let download = file_of(take(&bench.remote, &settings, Some(&ticket)).await);
    assert_eq!(download.size, 0);
    assert!(download.body.collect().await.unwrap().to_bytes().is_empty());
    assert_eq!(bench.remote.files().state_of(&ticket), Some(State::Done));
}

#[tokio::test]
async fn a_transfer_whose_last_piece_was_taken_is_done_without_being_asked_for_more() {
    // The connection may let go of a body once the size it promised is
    // written, without asking it whether there is more.
    let scene = scene("last-piece");
    let bench = &scene.bench;
    let (ticket, _) = made(&scene).await;
    let settings = bench.settings();
    let mut download = file_of(take(&bench.remote, &settings, Some(&ticket)).await);
    let mut taken = 0;
    while taken < download.size {
        let frame = download.body.frame().await.unwrap().unwrap();
        taken += u64::try_from(frame.into_data().unwrap().len()).unwrap();
    }
    drop(download);
    assert_eq!(bench.remote.files().state_of(&ticket), Some(State::Done));
    assert!(bench.log().contains(" 122880 bytes"), "{}", bench.log());
}

#[tokio::test]
async fn a_link_of_a_session_that_is_hidden_when_the_button_is_pressed_fails() {
    let scene = scene("hidden-at-the-button");
    let bench = &scene.bench;
    let (ticket, _) = made(&scene).await;
    bench.remote.store().set_mark(Mark::Hidden, &scene.session).unwrap();
    let settings = bench.settings();
    let taken = take(&bench.remote, &settings, Some(&ticket)).await;
    assert_eq!(page_of(&taken).0, 404);
    assert_eq!(bench.remote.files().state_of(&ticket), Some(State::Failed));
}

#[tokio::test]
async fn a_body_ends_its_answer_short_at_its_next_look_once_its_transfer_has_ended() {
    let scene = scene("body-looks");
    let bench = &scene.bench;
    let (ticket, _) = made(&scene).await;
    let settings = bench.settings();
    let mut download = file_of(take(&bench.remote, &settings, Some(&ticket)).await);
    assert!(download.body.frame().await.unwrap().is_ok(), "a piece while it is under way");
    // However it ended (here: by hand, as the clock and the watch do).
    download.body.transfer.end(false);
    assert!(download.body.frame().await.is_none(), "what is read next is the end");
    assert_eq!(bench.log().matches("file transfer ended").count(), 1, "{}", bench.log());
}

#[test]
fn a_press_that_is_dropped_before_its_body_exists_leaves_its_link_failed() {
    // One thread for blocking work, held by the test: the press waits for
    // the file to be opened behind it, for as long as the test says, and
    // so it is certainly waiting when it is dropped.
    let runtime =
        tokio::runtime::Builder::new_current_thread().enable_all().max_blocking_threads(1).build().unwrap();
    runtime.block_on(async {
        let scene = scene("press-dropped");
        let bench = &scene.bench;
        let (ticket, _) = made(&scene).await;
        let settings = bench.settings();
        let (release, held) = std::sync::mpsc::channel::<()>();
        let holding = tokio::task::spawn_blocking(move || held.recv());
        let first_ready = {
            let mut pressing = Box::pin(take(&bench.remote, &settings, Some(&ticket)));
            std::future::poll_fn(|cx| {
                Poll::Ready(std::future::Future::poll(pressing.as_mut(), cx).is_ready())
            })
            .await
        }; // dropped, as hyper drops the request of a client that went away
        assert!(!first_ready, "the press was waiting for the file to be opened when it was dropped");
        assert_eq!(bench.remote.files().state_of(&ticket), Some(State::Failed));
        release.send(()).unwrap();
        holding.await.unwrap().unwrap();
    });
}

#[tokio::test]
async fn a_transfer_under_way_is_cut_within_the_check_interval_after_its_session_is_hidden() {
    tokio::time::pause();
    let (scene, ticket, _body) = under_way("cut-by-hiding").await;
    let bench = &scene.bench;
    // As long as nothing changed, the checks let it go on.
    tokio::time::advance(WATCH_EVERY * 3).await;
    settle().await;
    assert_eq!(bench.remote.files().state_of(&ticket), Some(State::Claimed));
    bench.remote.store().set_mark(Mark::Hidden, &scene.session).unwrap();
    tokio::time::advance(WATCH_EVERY + Duration::from_secs(1)).await;
    settle().await;
    assert_eq!(bench.remote.files().state_of(&ticket), Some(State::Failed));
}

#[tokio::test]
async fn a_transfer_under_way_is_cut_within_the_check_interval_after_its_connection_is_revoked() {
    // Nothing reads the body: the watch is what cuts it.
    tokio::time::pause();
    let (scene, ticket, _body) = under_way("cut-by-revoking").await;
    let bench = &scene.bench;
    bench.remote.connection_gone(&scene.maker);
    tokio::time::advance(WATCH_EVERY + Duration::from_secs(1)).await;
    settle().await;
    assert!(bench.remote.files().state_of(&ticket).is_none(), "its link is gone with its connection");
    assert_eq!(bench.log().matches("file transfer ended").count(), 1, "the transfer ended: {}", bench.log());
}

#[tokio::test]
async fn a_transfer_under_way_is_cut_within_the_check_interval_after_the_store_forgets_its_connection() {
    // What a revoke after a new assembly looks like: the connection is
    // taken out of the store's list, and the memory still keeps the link.
    tokio::time::pause();
    let (scene, ticket, _body) = under_way("cut-by-the-store").await;
    let bench = &scene.bench;
    tokio::time::advance(WATCH_EVERY * 3).await;
    settle().await;
    assert_eq!(bench.remote.files().state_of(&ticket), Some(State::Claimed), "admitted: it goes on");
    assert!(bench.remote.store().revoke_connection(&scene.maker).unwrap());
    assert!(bench.remote.files().holds(&secret::form_of(&ticket)), "the memory still keeps the link");
    tokio::time::advance(WATCH_EVERY + Duration::from_secs(1)).await;
    settle().await;
    assert_eq!(bench.remote.files().state_of(&ticket), Some(State::Failed));
}

#[tokio::test]
async fn a_transfer_under_way_is_cut_within_the_check_interval_after_the_entrance_is_switched_off() {
    tokio::time::pause();
    let (scene, ticket, _body) = under_way("cut-by-switching-off").await;
    let bench = &scene.bench;
    tokio::time::advance(WATCH_EVERY * 3).await;
    settle().await;
    assert_eq!(bench.remote.files().state_of(&ticket), Some(State::Claimed), "admitted: it goes on");
    let settings = bench.remote.store().config_dir().join(tenawa_store::SETTINGS_FILE);
    std::fs::write(settings, format!("[remote]\nenabled = false\n{OUTSIDE}")).unwrap();
    tokio::time::advance(WATCH_EVERY + Duration::from_secs(1)).await;
    settle().await;
    assert_eq!(bench.remote.files().state_of(&ticket), Some(State::Failed));
}

#[tokio::test]
async fn the_task_of_a_transfer_ends_with_the_transfer() {
    let scene = scene("task-ends");
    let bench = &scene.bench;
    let (ticket, _) = made(&scene).await;
    let settings = bench.settings();
    let before = Arc::strong_count(&bench.remote);
    let download = file_of(take(&bench.remote, &settings, Some(&ticket)).await);
    assert!(Arc::strong_count(&bench.remote) > before, "the task of the transfer holds the entrance's state");
    let bytes = download.body.collect().await.unwrap().to_bytes().len();
    assert_eq!(bytes, 120 * 1024);
    settle().await;
    assert_eq!(Arc::strong_count(&bench.remote), before, "the task ended with the transfer");
}

#[tokio::test]
async fn a_transfer_under_way_hands_over_nothing_more_once_its_connection_is_revoked() {
    // No time passes: the body looks at its link before every piece.
    let (scene, ticket, mut body) = under_way("stops-by-revoking").await;
    scene.bench.remote.connection_gone(&scene.maker);
    assert!(body.frame().await.is_none(), "no piece after the revoke");
    assert!(scene.bench.remote.files().state_of(&ticket).is_none());
}

/// The name a link of `path` saves its file under.
async fn saved_as(scene: &Scene, path: &str) -> String {
    let result = ask(&scene.bench, &scene.session, Some(path)).await.unwrap();
    let ticket = result["url"].as_str().unwrap().rsplit('=').next().unwrap().to_string();
    let settings = scene.bench.settings();
    file_of(take(&scene.bench.remote, &settings, Some(&ticket)).await).name
}

#[tokio::test]
async fn a_file_is_saved_under_its_name_without_the_marks_that_turn_a_name_around() {
    let scene = scene("sent-name");
    // A mark that turns the name around and one that cannot be seen, in the middle.
    std::fs::write(scene.work.join("out/a\u{202e}b\u{200b}c.txt"), b"x").unwrap();
    assert_eq!(saved_as(&scene, "out/a\u{202e}b\u{200b}c.txt").await, "abc.txt");
    // A name of nothing but such marks is saved under a plain name.
    std::fs::write(scene.work.join("out/\u{202e}\u{200b}"), b"x").unwrap();
    assert_eq!(saved_as(&scene, "out/\u{202e}\u{200b}").await, NAMELESS_DOWNLOAD);
    // So is a name of nothing but blanks.
    std::fs::write(scene.work.join("out/   "), b"x").unwrap();
    assert_eq!(saved_as(&scene, "out/   ").await, NAMELESS_DOWNLOAD);
}

/// A reader that never has anything.
struct Nothing;

impl AsyncRead for Nothing {
    fn poll_read(
        self: Pin<&mut Self>,
        _: &mut Context<'_>,
        _: &mut ReadBuf<'_>,
    ) -> Poll<std::io::Result<()>> {
        Poll::Pending
    }
}

/// A waker that counts how often it is woken.
#[derive(Default)]
struct Counting(std::sync::atomic::AtomicUsize);

impl std::task::Wake for Counting {
    fn wake(self: Arc<Self>) {
        self.0.fetch_add(1, Ordering::SeqCst);
    }
}

#[tokio::test]
async fn the_end_of_a_transfer_wakes_whoever_waits_for_its_body() {
    let scene = scene("wakes");
    let bench = &scene.bench;
    let (ticket, _) = made(&scene).await;
    let form = secret::form_of(&ticket);
    assert!(bench.remote.files().claim(&form, bench.remote.now(), Direction::Download).is_some());
    let slot = bench.remote.files().slot().unwrap();
    let ending = Ending::of(&bench.remote, form, Direction::Download);
    let transfer = Transfer::begin(slot, ending, || true).body();
    let mut body = FileBody::over(Nothing, 10, transfer.clone());
    let woken = Arc::new(Counting::default());
    let waker = Waker::from(woken.clone());
    let mut cx = Context::from_waker(&waker);
    assert!(Pin::new(&mut body).poll_frame(&mut cx).is_pending());
    assert_eq!(woken.0.load(Ordering::SeqCst), 0);
    transfer.end(false);
    assert_eq!(woken.0.load(Ordering::SeqCst), 1, "the reader is told that there is nothing more");
}

#[tokio::test]
async fn a_transfer_whose_file_gave_out_is_cut_short() {
    let scene = scene("gave-out");
    let bench = &scene.bench;
    let (ticket, _) = made(&scene).await;
    let settings = bench.settings();
    let download = file_of(take(&bench.remote, &settings, Some(&ticket)).await);
    File::options().write(true).open(scene.work.join("out/chart.png")).unwrap().set_len(1000).unwrap();
    let mut sent = 0;
    let mut body = download.body;
    for _ in 0..10 {
        match body.frame().await {
            Some(Ok(frame)) => sent += frame.into_data().map_or(0, |data| data.len()),
            _ => break,
        }
    }
    assert_eq!(sent, 1000, "what was left of it");
    assert_eq!(bench.remote.files().state_of(&ticket), Some(State::Failed));
}

/// A reader that cannot read.
struct Unreadable;

impl AsyncRead for Unreadable {
    fn poll_read(
        self: Pin<&mut Self>,
        _: &mut Context<'_>,
        _: &mut ReadBuf<'_>,
    ) -> Poll<std::io::Result<()>> {
        Poll::Ready(Err(std::io::Error::other("cannot be read")))
    }
}

#[tokio::test]
async fn a_transfer_whose_file_cannot_be_read_is_cut_and_has_failed() {
    let scene = scene("no-read");
    let bench = &scene.bench;
    let (ticket, _) = made(&scene).await;
    let form = secret::form_of(&ticket);
    assert!(bench.remote.files().claim(&form, bench.remote.now(), Direction::Download).is_some());
    let slot = bench.remote.files().slot().unwrap();
    let ending = Ending::of(&bench.remote, form, Direction::Download);
    let mut body = FileBody::over(Unreadable, 1000, Transfer::begin(slot, ending, || true).body());
    assert!(body.frame().await.is_none(), "nothing could be sent, and the body is at its end");
    assert_eq!(bench.remote.files().state_of(&ticket), Some(State::Failed));
    assert!(bench.log().contains(" 0 bytes"), "{}", bench.log());
}

#[tokio::test]
async fn a_fifth_transfer_waits_for_a_place_and_leaves_its_link_waiting() {
    let scene = scene("places");
    let bench = &scene.bench;
    let settings = bench.settings();
    let mut held = Vec::new();
    for _ in 0..MAX_TRANSFERS {
        let (ticket, _) = made(&scene).await;
        held.push(file_of(take(&bench.remote, &settings, Some(&ticket)).await));
    }
    let (fifth, _) = made(&scene).await;
    assert!(matches!(take(&bench.remote, &settings, Some(&fifth)).await, Served::Busy));
    assert_eq!(
        bench.remote.files().state_of(&fifth),
        Some(State::Waiting),
        "not used up by being turned away"
    );
    // (That a place is free again when a transfer ends is looked at with the
    // clock, in the test of a transfer nobody reads.)
    assert_eq!(held.len(), MAX_TRANSFERS);
}

// ---- hidden sessions ----

#[tokio::test]
async fn a_session_that_ended_hidden_or_whose_marks_cannot_be_read_is_out_of_sight() {
    let scene = scene("out-of-sight");
    let bench = &scene.bench;
    let session = scene.session.as_str();
    let before = bench.remote.now();
    assert!(!out_of_sight(&bench.remote, session, before), "a session nobody hid");

    // Hidden, and then ended: the mark is forgotten and an entry stays.
    bench.pass(60);
    let store = bench.remote.store();
    store.set_mark(Mark::Hidden, session).unwrap();
    assert!(store.forget_ended_mark(Mark::Hidden, session, bench.remote.now()).unwrap());
    assert!(store.marked(Mark::Hidden).unwrap().is_empty(), "no mark is left");
    assert!(out_of_sight(&bench.remote, session, before), "a link made before it ended");

    // The marks cannot be read: nothing is known, nothing is shown.
    let other = scene_with("unreadable", OUTSIDE);
    std::fs::write(other.bench.root.join("data/marks.json"), "not json").unwrap();
    assert!(out_of_sight(&other.bench.remote, &other.session, other.bench.remote.now()));
}

#[tokio::test]
async fn the_page_of_a_hidden_sessions_link_is_the_page_of_an_unknown_address_and_is_counted_like_it() {
    let scene = scene("hidden-page");
    let bench = &scene.bench;
    let (ticket, _) = made(&scene).await;
    bench.remote.store().set_mark(Mark::Hidden, &scene.session).unwrap();
    let (settings, addresses) = (bench.settings(), addresses(bench));
    let lang = Lang::of(&settings);
    let look = || look(&bench.remote, &settings, &addresses, Some(&ticket));
    // Before the bound: the page of an address that opens nothing, and
    // it is the last that is answered...
    fill_the_count(bench, WRONG_TICKETS_PER_MINUTE - 1);
    assert_eq!(page_of(&look()), (404, page::link_gone(lang)));
    // ... after the bound it is the same answer as for an unknown address.
    assert!(matches!(look(), Served::Wait { .. }), "the first was counted");
    assert!(matches!(wrong(&bench.remote, lang, bench.remote.now()), Served::Wait { .. }));
}

#[tokio::test]
async fn the_button_of_a_hidden_sessions_link_is_the_page_of_an_unknown_address_and_is_counted_like_it() {
    let scene = scene("hidden-button");
    let bench = &scene.bench;
    let (ticket, _) = made(&scene).await;
    bench.remote.store().set_mark(Mark::Hidden, &scene.session).unwrap();
    let settings = bench.settings();
    let lang = Lang::of(&settings);
    fill_the_count(bench, WRONG_TICKETS_PER_MINUTE - 1);
    // The press is the last that is answered, and it is counted. (The
    // link has failed, so that the next press is a wrong address by
    // itself: what is looked at is that this one was counted.)
    assert_eq!(page_of(&take(&bench.remote, &settings, Some(&ticket)).await), (404, page::link_gone(lang)));
    assert!(matches!(wrong(&bench.remote, lang, bench.remote.now()), Served::Wait { .. }));
}

// ---- the folder a file must lie in ----

#[tokio::test]
async fn a_file_of_a_folder_whose_name_begins_like_the_start_folder_is_outside_it() {
    let scene = scene("sibling");
    let root = scene.bench.root.join("sibling-case");
    let (repo, evil) = (root.join("repo"), root.join("repo-evil"));
    std::fs::create_dir_all(&repo).unwrap();
    std::fs::create_dir_all(&evil).unwrap();
    std::fs::write(repo.join("mine.txt"), b"mine").unwrap();
    std::fs::write(evil.join("theirs.txt"), b"theirs").unwrap();
    assert!(resolve(&repo, "mine.txt").is_ok());
    let by_dots = resolve(&repo, "../repo-evil/theirs.txt").unwrap_err();
    assert_eq!(by_dots.code, ErrorCode::InvalidInput, "{by_dots:?}");
    assert!(by_dots.message.contains("outside the folder"), "{by_dots:?}");
    let full = evil.join("theirs.txt").display().to_string();
    let by_full_path = resolve(&repo, &full).unwrap_err();
    assert!(by_full_path.message.contains("outside the folder"), "{by_full_path:?}");
}

#[tokio::test]
async fn a_start_folder_that_is_itself_a_symbolic_link_holds_the_files_it_leads_to() {
    let scene = scene("linked-start");
    let root = scene.bench.root.join("linked-start-case");
    let real = root.join("real");
    std::fs::create_dir_all(&real).unwrap();
    std::fs::write(real.join("a.txt"), b"a").unwrap();
    let start = root.join("start");
    std::os::unix::fs::symlink(&real, &start).unwrap();
    // The file is looked at by its real path; the folder it must lie in
    // is the real one too, whatever way the session was started in it.
    let source = resolve(&start, "a.txt").unwrap();
    assert_eq!(source.name(), "a.txt");
    assert!(resolve(&start, &real.join("a.txt").display().to_string()).is_ok());
}

// ---- connections that are gone ----

#[tokio::test]
async fn a_connection_that_is_removed_takes_its_links_with_it() {
    // A login that is dropped by the entrance (its approval never collected).
    let bench = bench("removed", "");
    make_one(bench.remote.files(), "mine", "c9", bench.remote.now()).unwrap();
    make_one(bench.remote.files(), "theirs", "c8", bench.remote.now()).unwrap();
    bench.remote.revoke_quietly("c9");
    assert!(bench.remote.files().peek("mine", bench.remote.now()).is_none());
    assert!(bench.remote.files().peek("theirs", bench.remote.now()).is_some());
}

#[tokio::test]
async fn a_login_that_can_no_longer_be_renewed_takes_its_links_with_it() {
    let bench = bench("lapsed-links", "[login]\naccess_ttl_s = 60\nrefresh_ttl_s = 600\n");
    let _ = bench.logged_in();
    let id = bench.connections()[0].id.clone();
    // Made after half of the login's time: it has not run out by itself
    // when the login goes.
    bench.pass(300);
    make_one(bench.remote.files(), "mine", &id, bench.remote.now()).unwrap();
    bench.pass(300);
    make_one(bench.remote.files(), "theirs", "c8", bench.remote.now()).unwrap();
    bench.remote.sweep();
    assert!(bench.connections().is_empty(), "the login was removed");
    assert!(bench.remote.files().state_of_form("mine").is_none());
    assert!(bench.remote.files().state_of_form("theirs").is_some());
}

#[tokio::test]
async fn the_sweep_forgets_what_ran_out_and_leaves_what_is_in_use() {
    let bench = bench("swept", "");
    let links = bench.remote.files();
    let now = bench.remote.now();
    for form in ["waits", "used", "done", "failed", "late"] {
        make_one(links, form, "c1", now).unwrap();
    }
    for form in ["used", "done", "failed"] {
        assert!(links.claim(form, now, Direction::Download).is_some());
    }
    links.finish("done", End::Whole, now);
    links.finish("failed", End::Failed, now);
    bench.pass(u64::try_from(life()).unwrap() - 1);
    let later = bench.remote.now();
    make_one(links, "newer", "c1", later).unwrap();
    bench.remote.sweep();
    assert_eq!(links.kept(), 6, "nothing has run out yet: `done` and `failed` stay until their time");
    bench.pass(1);
    bench.remote.sweep();
    let mut left: Vec<&str> = ["waits", "used", "done", "failed", "late", "newer"]
        .into_iter()
        .filter(|form| links.state_of_form(form).is_some())
        .collect();
    left.sort_unstable();
    assert_eq!(left, ["newer", "used"], "a link in use stays; the newer one has not run out");
}

#[test]
fn a_session_hidden_or_finished_while_the_file_of_a_download_is_looked_at_is_told_nothing_of_it() {
    for (what, ends) in [("hidden", false), ("finished", true)] {
        runtime_with_the_pool_held().block_on(async {
            let scene = scene(&format!("down-{what}-in-the-pool"));
            let file = json!({"action": "download", "id": scene.session, "path": "out/chart.png"});
            let refused = asked_while_the_pool_waits(&scene, file, ends).await;
            assert_eq!(refused.code, ErrorCode::NotFound, "{what}: {refused:?}");
            assert_eq!(scene.bench.remote.files().kept(), 0, "{what}: no link was made");
        });
    }
    // Not even what is wrong with the file.
    runtime_with_the_pool_held().block_on(async {
        let scene = scene("down-hidden-nothing-in-the-pool");
        let nothing = json!({"action": "download", "id": scene.session, "path": "out/nothing.png"});
        let refused = asked_while_the_pool_waits(&scene, nothing, false).await;
        assert_eq!(refused.code, ErrorCode::NotFound, "{refused:?}");
    });
}
