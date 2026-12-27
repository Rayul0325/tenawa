//! Tests of an upload link: the making, `status`, and the page and the door of the entrance.

use super::*;

// ---- making an upload link ----

#[tokio::test]
async fn an_upload_link_answers_with_its_address_a_request_its_folder_and_its_time() {
    let scene = scene("up-made");
    let (ticket, request, answer) = upload_link(&scene).await;
    let mut keys: Vec<&str> = answer.as_object().unwrap().keys().map(String::as_str).collect();
    keys.sort_unstable();
    assert_eq!(keys, ["expires_at", "folder", "request", "url"], "{answer}");
    for key in keys {
        assert!(!tenawa_tools::redact::names_a_secret(key), "{key} reads as the name of a secret");
    }
    assert_eq!(answer["url"].as_str().unwrap(), format!("https://tenawa.test/file?ticket={ticket}"));
    assert_ne!(request, ticket, "the request is not the ticket");
    assert_eq!(answer["expires_at"], rfc3339(scene.bench.remote.now() + TimeDelta::seconds(life())));
    // The folder is not made by making a link.
    assert!(!received_of(&scene).exists(), "a link nobody uses leaves nothing behind");
    assert_eq!(scene.bench.remote.files().state_of(&ticket), Some(State::Waiting));
}

#[tokio::test]
async fn the_folder_of_a_start_folder_that_is_a_link_is_the_one_it_leads_to() {
    let scene = scene("up-linked-start");
    let linked = scene.bench.root.join("linked-start");
    std::os::unix::fs::symlink(&scene.work, &linked).unwrap();
    let session =
        scene.bench.fake.add_terminal(json!({"name": "linked", "cwd": linked.display().to_string()}));
    let input = json!({"action": "upload", "id": session});
    let answer =
        scene.bench.remote.dispatcher().call(&maker_caller(&scene), "file_link", input).await.unwrap();
    let start = std::fs::canonicalize(&scene.work).unwrap();
    assert_eq!(answer["folder"].as_str().unwrap(), start.join("tenawa-received").to_str().unwrap());
}

#[tokio::test]
async fn a_session_whose_start_folder_is_gone_gets_no_upload_link() {
    let scene = scene("up-no-start");
    std::fs::remove_dir_all(&scene.work).unwrap();
    let input = json!({"action": "upload", "id": scene.session});
    let refused = scene.bench.remote.dispatcher().call(&maker_caller(&scene), "file_link", input).await;
    assert_eq!(refused.unwrap_err().code, ErrorCode::InvalidInput);
}

/// `upload` of `id` as `caller`, through the dispatcher of the scene.
async fn upload_by(scene: &Scene, caller: &Caller, id: &str) -> ToolResult {
    let input = json!({"action": "upload", "id": id});
    scene.bench.remote.dispatcher().call(caller, "file_link", input).await
}

#[tokio::test]
async fn an_upload_link_is_refused_where_a_download_link_is_and_in_the_same_order() {
    let scene = scene("up-refusals");
    let view = Caller::connection("reader", Level::View).with_connection_id(scene.maker.as_str());
    let refused = upload_by(&scene, &view, &scene.session).await.unwrap_err();
    assert_eq!(refused.code, ErrorCode::ForbiddenLevel);
    // Where a link can be made at all comes before the session is looked at.
    scene.bench.remote.set_bound(None);
    let refused = upload_by(&scene, &maker_caller(&scene), "no-such-session").await.unwrap_err();
    assert_eq!(refused.code, ErrorCode::Unsupported, "the entrance does not listen: {refused:?}");
    scene.bench.remote.set_bound(Some(loopback(4100)));
    for settings in [
        format!("role = \"member\"\n{OUTSIDE}"),
        format!("[remote]\nenabled = false\n{OUTSIDE}"),
        String::new(),
    ] {
        let other = scene_with("up-closed", &settings);
        let refused = upload_by(&other, &maker_caller(&other), "no-such-session").await.unwrap_err();
        assert_eq!(refused.code, ErrorCode::Unsupported, "{settings:?}: {refused:?}");
    }
    // The session: one that is not there, a hidden one and a finished one.
    let refused = upload_by(&scene, &maker_caller(&scene), "no-such-session").await.unwrap_err();
    assert_eq!(refused.code, ErrorCode::NotFound);
    scene.bench.remote.store().set_mark(Mark::Hidden, &scene.session).unwrap();
    let refused = upload_by(&scene, &maker_caller(&scene), &scene.session).await.unwrap_err();
    assert_eq!(refused.code, ErrorCode::NotFound, "hidden");
    scene.bench.remote.store().clear_mark(Mark::Hidden, &scene.session).unwrap();
    scene.bench.fake.finish(&scene.session, 0);
    let refused = upload_by(&scene, &maker_caller(&scene), &scene.session).await.unwrap_err();
    assert_eq!(refused.code, ErrorCode::NotFound, "finished");
    assert_eq!(scene.bench.remote.files().kept(), 0);

    // A session of another computer.
    let scene = scene_with("up-another", OUTSIDE);
    let this = scene.bench.remote.dispatcher().context().this_computer().clone();
    let others = Arc::new(WithAnotherComputer { this: tenawa_tools::ThisComputerOnly(this) });
    let context = scene.bench.remote.dispatcher().context().clone().with_computers(others);
    let links = scene.bench.remote.files().clone();
    let dispatcher =
        tenawa_tools::Dispatcher::new(context, tenawa_tools::builtin_tools(tools(links.clone())).unwrap());
    let input = json!({"action": "upload", "id": "mb/t1"});
    let refused = dispatcher.call(&maker_caller(&scene), "file_link", input).await.unwrap_err();
    assert_eq!(refused.code, ErrorCode::Unsupported, "{refused:?}");
    assert_eq!(links.kept(), 0);

    // An engine that does not say where the session was started.
    let bench = bench("up-no-folder", OUTSIDE);
    let session = bench.fake.add_terminal(json!({"name": "agent", "cwd": ""}));
    let scene = Scene { bench, session, work: PathBuf::new(), maker: "c1".to_string() };
    let refused = upload_by(&scene, &app(), &scene.session).await.unwrap_err();
    assert_eq!(refused.code, ErrorCode::EngineError, "{refused:?}");

    // A session that is hidden, or finished, while the engine is asked.
    for (what, hides) in [("hidden", true), ("finished", false)] {
        let meanwhile: Meanwhile = Arc::default();
        let wrapped = meanwhile.clone();
        let bench = bench_over(&format!("up-meanwhile-{what}"), OUTSIDE, |fake| {
            Arc::new(HappensWhileAsked { fake, meanwhile: wrapped })
        });
        let (session, work) = put_session(&bench);
        let (store, fake, address) = (bench.remote.store().clone(), bench.fake.clone(), session.clone());
        *meanwhile.lock().unwrap() = Some(Box::new(move || {
            if hides {
                store.set_mark(Mark::Hidden, &address).unwrap();
            } else {
                fake.finish(&address, 0);
            }
        }));
        let scene = Scene { bench, session, work, maker: "c1".to_string() };
        let refused = upload_by(&scene, &app(), &scene.session).await.unwrap_err();
        assert_eq!(refused.code, ErrorCode::NotFound, "{what}: {refused:?}");
        assert!(meanwhile.lock().unwrap().is_none(), "{what}: the engine was asked while the hook was set");
        assert_eq!(scene.bench.remote.files().kept(), 0, "{what}");
    }
}

#[tokio::test]
async fn the_inputs_of_an_action_are_its_own_and_another_actions_are_refused_not_ignored() {
    let scene = scene("up-inputs");
    let dispatcher = scene.bench.remote.dispatcher();
    let caller = maker_caller(&scene);
    let call = |input: Value| dispatcher.call(&caller, "file_link", input);
    let session = &scene.session;
    // Each of these gives the action an input of another action.
    for (input, key) in [
        (json!({"action": "upload", "id": session, "request": "abc"}), "request"),
        (json!({"action": "download", "id": session, "path": "out/chart.png", "request": "abc"}), "request"),
        (json!({"action": "status", "request": "abc", "id": session}), "id"),
        (json!({"action": "status", "request": "abc", "path": "out/chart.png"}), "path"),
    ] {
        let refused = call(input.clone()).await.unwrap_err();
        assert_eq!(refused.code, ErrorCode::InvalidInput, "{input}");
        assert!(refused.message.contains(&format!("`{key}`")), "{input}: {refused:?}");
    }
    assert_eq!(scene.bench.remote.files().kept(), 0, "nothing was made");
    // What each action asks for comes before who asks: an inside caller that leaves it out is told so.
    for (input, key) in [
        (json!({"action": "download", "path": "out/chart.png"}), "id"),
        (json!({"action": "upload"}), "id"),
        (json!({"action": "status"}), "request"),
    ] {
        let refused = dispatcher.call(&Caller::cli(), "file_link", input.clone()).await.unwrap_err();
        assert_eq!(refused.code, ErrorCode::InvalidInput, "{input}");
        assert_eq!(refused.message, format!("`{key}` is required."), "{input}");
    }
    // What each action asks for.
    for (input, key) in [
        (json!({"action": "download", "path": "out/chart.png"}), "id"),
        (json!({"action": "upload"}), "id"),
        (json!({"action": "status"}), "request"),
    ] {
        let refused = call(input.clone()).await.unwrap_err();
        assert_eq!(refused.code, ErrorCode::InvalidInput, "{input}");
        assert_eq!(refused.message, format!("`{key}` is required."), "{input}");
    }
}

// ---- status through the tool ----

#[tokio::test]
async fn status_answers_only_for_a_session_in_sight_and_with_nothing_but_the_state_until_a_file_came() {
    let scene = scene("up-status-who");
    let (_, request, _) = upload_link(&scene).await;
    let answer = status_of(&scene, &request).await.unwrap();
    assert_eq!(answer, json!({"state": "waiting"}), "nothing but the state until a file came");
    // An unknown request.
    let unknown = status_of(&scene, "0123456789abcdef0123456789abcdef").await.unwrap_err();
    assert_eq!(unknown.code, ErrorCode::NotFound);
    // A session out of sight is no session: the answer is that of an unknown request.
    scene.bench.remote.store().set_mark(Mark::Hidden, &scene.session).unwrap();
    let hidden = status_of(&scene, &request).await.unwrap_err();
    assert_eq!(hidden.to_json(), unknown.to_json());
    scene.bench.remote.store().clear_mark(Mark::Hidden, &scene.session).unwrap();
    assert!(status_of(&scene, &request).await.is_ok(), "in sight again");
}

#[tokio::test]
async fn the_path_name_and_size_of_a_received_file_are_told_only_while_its_session_is_in_sight() {
    tokio::time::pause();
    let scene = scene("up-status-received-sight");
    let (ticket, request, _) = upload_link(&scene).await;
    let (sender, body) = fed(None);
    let task = put(&scene, &ticket, Some("photo.jpg"), body);
    sender.send(Ok(bytes_of(4321))).unwrap();
    drop(sender);
    ended(task).await;
    // In sight: the state, and what came in.
    let told = status_of(&scene, &request).await.unwrap();
    assert_eq!(told["state"], "received", "{told}");
    assert_eq!(told["bytes"], 4321, "{told}");
    assert!(told["name"].as_str().unwrap().ends_with("photo.jpg"), "{told}");
    assert_eq!(
        told["path"],
        json!(
            scene.work.canonicalize().unwrap().join("tenawa-received").join(told["name"].as_str().unwrap())
        ),
        "{told}"
    );
    let unknown = status_of(&scene, "0123456789abcdef0123456789abcdef").await.unwrap_err();

    // Hidden after the file came: the answer of a request nobody made, with none of the three.
    let store = scene.bench.remote.store();
    store.set_mark(Mark::Hidden, &scene.session).unwrap();
    let refusal = status_of(&scene, &request).await.unwrap_err();
    tells_nothing_of_the_file(&refusal, &unknown, &told);
    // Shown again: told again, as it was.
    store.clear_mark(Mark::Hidden, &scene.session).unwrap();
    assert_eq!(status_of(&scene, &request).await.unwrap(), told, "in sight again");

    // The session ended hidden after the link was made: it stays out of sight, the mark gone with it.
    scene.bench.pass(60);
    store.set_mark(Mark::Hidden, &scene.session).unwrap();
    assert!(store.forget_ended_mark(Mark::Hidden, &scene.session, scene.bench.remote.now()).unwrap());
    assert!(store.marked(Mark::Hidden).unwrap().is_empty(), "no mark is left");
    let refusal = status_of(&scene, &request).await.unwrap_err();
    tells_nothing_of_the_file(&refusal, &unknown, &told);

    // Its address is taken again by a session that is not hidden, and time passes: the link was made
    // before the session ended hidden, so it is still the ended session's. Judged from the moment
    // of the question instead of the moment the link was made, the entry would no longer cover it and
    // the file of the session that ended hidden would be told.
    scene.bench.pass(10);
    assert!(store.note_address_taken(&scene.session, scene.bench.remote.now()).unwrap());
    scene.bench.pass(100);
    let refusal = status_of(&scene, &request).await.unwrap_err();
    tells_nothing_of_the_file(&refusal, &unknown, &told);
}

#[tokio::test]
async fn the_state_of_a_failed_and_of_an_expired_upload_is_told_only_while_its_session_is_in_sight() {
    tokio::time::pause();
    let scene = scene("up-status-ended-sight");
    let store = scene.bench.remote.store();
    let unknown = status_of(&scene, "0123456789abcdef0123456789abcdef").await.unwrap_err();
    // One that failed (its request was dropped).
    let (failed, failed_request, _) = upload_link(&scene).await;
    let (_sender, body) = fed(None);
    let task = put(&scene, &failed, None, body);
    until("the upload to be taken", || scene.bench.remote.files().state_of(&failed) == Some(State::Claimed))
        .await;
    task.abort();
    let _ = task.await;
    assert_eq!(status_of(&scene, &failed_request).await.unwrap(), json!({"state": "failed"}));
    store.set_mark(Mark::Hidden, &scene.session).unwrap();
    let refusal = status_of(&scene, &failed_request).await.unwrap_err();
    assert_eq!((refusal.code, refusal.to_json()), (ErrorCode::NotFound, unknown.to_json()));
    store.clear_mark(Mark::Hidden, &scene.session).unwrap();
    assert_eq!(status_of(&scene, &failed_request).await.unwrap(), json!({"state": "failed"}));

    // One that ran out unused.
    let (_, unused_request, _) = upload_link(&scene).await;
    scene.bench.pass(u64::try_from(life()).unwrap() + 1);
    assert_eq!(status_of(&scene, &unused_request).await.unwrap(), json!({"state": "expired"}));
    store.set_mark(Mark::Hidden, &scene.session).unwrap();
    let refusal = status_of(&scene, &unused_request).await.unwrap_err();
    assert_eq!((refusal.code, refusal.to_json()), (ErrorCode::NotFound, unknown.to_json()));
    store.clear_mark(Mark::Hidden, &scene.session).unwrap();
    assert_eq!(status_of(&scene, &unused_request).await.unwrap(), json!({"state": "expired"}));
}

#[tokio::test]
async fn status_tells_waiting_receiving_received_failed_and_expired() {
    tokio::time::pause();
    let scene = scene("up-status-states");
    let (ticket, request, _) = upload_link(&scene).await;
    assert_eq!(state_of_request(&scene, &request).await, "waiting");
    let (sender, body) = fed(None);
    let task = put(&scene, &ticket, Some("a.txt"), body);
    sender.send(Ok(bytes_of(10))).unwrap();
    until("the upload to be taken", || scene.bench.remote.files().state_of(&ticket) == Some(State::Claimed))
        .await;
    assert_eq!(state_of_request(&scene, &request).await, "receiving");
    drop(sender);
    ended(task).await;
    assert_eq!(state_of_request(&scene, &request).await, "received");

    // Another link: one that failed (its request was dropped), and one that ran out unused.
    let (failed, failed_request, _) = upload_link(&scene).await;
    let (_sender, body) = fed(None);
    let task = put(&scene, &failed, None, body);
    until("the upload to be taken", || scene.bench.remote.files().state_of(&failed) == Some(State::Claimed))
        .await;
    task.abort();
    let _ = task.await;
    assert_eq!(state_of_request(&scene, &failed_request).await, "failed");
    let (_, unused_request, _) = upload_link(&scene).await;
    scene.bench.pass(u64::try_from(life()).unwrap() + 1);
    assert_eq!(state_of_request(&scene, &unused_request).await, "expired");
}

// ---- the page and the door of an upload link ----

#[tokio::test]
async fn looking_at_the_page_of_an_upload_link_uses_nothing_up() {
    let scene = scene("up-page");
    let bench = &scene.bench;
    let (ticket, request, _) = upload_link(&scene).await;
    let (settings, addresses) = (bench.settings(), addresses(bench));
    for _ in 0..2 {
        let _ = look(&bench.remote, &settings, &addresses, Some(&ticket));
    }
    assert_eq!(bench.remote.files().state_of(&ticket), Some(State::Waiting));
    assert_eq!(status_of(&scene, &request).await.unwrap()["state"], "waiting");
}

#[tokio::test]
async fn a_press_on_an_upload_link_opens_nothing_is_counted_and_leaves_the_link_waiting() {
    let scene = scene("up-press");
    let bench = &scene.bench;
    let (ticket, _, _) = upload_link(&scene).await;
    let (settings, lang) = (bench.settings(), Lang::of(&bench.settings()));
    fill_the_count(bench, WRONG_TICKETS_PER_MINUTE - 1);
    // The last that is answered, and it is the page of an address that opens nothing.
    assert_eq!(page_of(&take(&bench.remote, &settings, Some(&ticket)).await), (404, page::link_gone(lang)));
    assert!(matches!(wrong(&bench.remote, lang, bench.remote.now()), Served::Wait { .. }), "it was counted");
    assert_eq!(bench.remote.files().state_of(&ticket), Some(State::Waiting), "left as it is");
}

#[tokio::test]
async fn a_put_on_a_download_link_opens_nothing_reads_no_body_is_counted_and_leaves_the_link_waiting() {
    let scene = scene("up-put-on-download");
    let bench = &scene.bench;
    let (ticket, _) = made(&scene).await;
    let (settings, lang) = (bench.settings(), Lang::of(&bench.settings()));
    let polled = Arc::new(std::sync::atomic::AtomicBool::new(false));
    fill_the_count(bench, WRONG_TICKETS_PER_MINUTE - 1);
    let served = receive(&bench.remote, &settings, Some(&ticket), None, Spy(polled.clone())).await;
    assert_eq!(page_of(&served), (404, page::link_gone(lang)));
    assert!(!polled.load(Ordering::SeqCst), "the body was not read");
    assert!(matches!(wrong(&bench.remote, lang, bench.remote.now()), Served::Wait { .. }), "it was counted");
    assert_eq!(bench.remote.files().state_of(&ticket), Some(State::Waiting), "left as it is");
}

#[tokio::test]
async fn a_request_without_a_ticket_is_counted_at_a_put_too() {
    let scene = scene("up-put-wrong");
    let bench = &scene.bench;
    let (settings, lang) = (bench.settings(), Lang::of(&bench.settings()));
    fill_the_count(bench, WRONG_TICKETS_PER_MINUTE - 1);
    let (sender, body) = fed(Some(10));
    drop(sender);
    assert_eq!(
        page_of(&receive(&bench.remote, &settings, None, None, body).await),
        (404, page::link_gone(lang))
    );
    assert!(matches!(wrong(&bench.remote, lang, bench.remote.now()), Served::Wait { .. }), "it was counted");
}

#[tokio::test]
async fn a_declared_length_of_nothing_is_looked_at_before_the_ticket_and_is_no_wrong_address() {
    let scene = scene("up-empty-declared");
    let bench = &scene.bench;
    fill_the_count(bench, WRONG_TICKETS_PER_MINUTE - 1);
    let (sender, body) = fed(Some(0));
    drop(sender);
    // An address nobody made: the answer is about the length, and it is not counted.
    let served = receive(&bench.remote, &bench.settings(), Some("0123"), None, body).await;
    assert_eq!(plainly(served), (400, NOTHING_TO_SAVE));
    assert!(bench.remote.limits().wrong_ticket(bench.remote.now()).is_ok(), "the last one that is answered");
}

#[tokio::test]
async fn a_declared_length_above_the_bound_is_a_413_before_the_claim_and_is_no_wrong_address() {
    let scene = scene("up-big-declared");
    let bench = &scene.bench;
    fill_the_count(bench, WRONG_TICKETS_PER_MINUTE - 1);
    let (sender, body) = fed(Some(MAX_FILE_BYTES + 1));
    drop(sender);
    let served = receive(&bench.remote, &bench.settings(), Some("0123"), None, body).await;
    assert_eq!(plainly(served), (413, TOO_BIG));
    assert!(bench.remote.limits().wrong_ticket(bench.remote.now()).is_ok(), "not counted");
}

#[tokio::test]
async fn a_declared_length_of_exactly_the_bound_is_taken() {
    tokio::time::pause();
    let scene = scene("up-bound-declared");
    let (ticket, request, _) = upload_link(&scene).await;
    let (_sender, body) = fed(Some(MAX_FILE_BYTES));
    let task = put(&scene, &ticket, None, body);
    until("the upload to be under way", || {
        scene.bench.remote.files().state_of(&ticket) == Some(State::Claimed)
    })
    .await;
    assert_eq!(status_of(&scene, &request).await.unwrap()["state"], "receiving");
    task.abort();
}

#[tokio::test]
async fn with_no_free_place_an_upload_is_told_to_wait_and_its_link_still_waits() {
    let scene = scene("up-busy");
    let bench = &scene.bench;
    let (ticket, request, _) = upload_link(&scene).await;
    let places: Vec<_> = std::iter::from_fn(|| bench.remote.files().slot()).collect();
    assert_eq!(places.len(), MAX_TRANSFERS);
    let (sender, body) = fed(None);
    drop(sender);
    let served = receive(&bench.remote, &bench.settings(), Some(&ticket), None, body).await;
    assert!(matches!(served, Served::Busy));
    assert_eq!(status_of(&scene, &request).await.unwrap()["state"], "waiting");
    drop(places);
}

#[tokio::test]
async fn a_request_of_more_than_two_hundred_characters_is_refused() {
    let scene = scene("up-long-request");
    let refused = status_of(&scene, &"r".repeat(201)).await.unwrap_err();
    assert_eq!(refused.code, ErrorCode::InvalidInput, "{refused:?}");
}

#[test]
fn a_session_hidden_or_finished_while_the_folder_of_an_upload_is_looked_at_is_told_nothing_of_it() {
    for (what, ends) in [("hidden", false), ("finished", true)] {
        runtime_with_the_pool_held().block_on(async {
            let scene = scene(&format!("up-{what}-in-the-pool"));
            let input = json!({"action": "upload", "id": scene.session});
            let refused = asked_while_the_pool_waits(&scene, input, ends).await;
            assert_eq!(refused.code, ErrorCode::NotFound, "{what}: {refused:?}");
            assert_eq!(scene.bench.remote.files().kept(), 0, "{what}: no link was made");
        });
    }
    // Not even what is wrong with the folder.
    runtime_with_the_pool_held().block_on(async {
        let scene = scene("up-hidden-nothing-in-the-pool");
        clear_received(&scene);
        std::fs::write(received_of(&scene), b"a file").unwrap();
        let input = json!({"action": "upload", "id": scene.session});
        let refused = asked_while_the_pool_waits(&scene, input, false).await;
        assert_eq!(refused.code, ErrorCode::NotFound, "{refused:?}");
    });
}
