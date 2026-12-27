//! Tests of the far path of an upload: the making, the page and `status`, the button, the asker, and the
//! answer that is the authority.

use super::*;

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

/// A test's jump of the stopped clock ends the hub's hold and the line's limit in one step. The line of the
/// stand-in takes the answer then, so no message is given up; a line that picks one of the two at random
/// gives one up somewhere in forty jumps.
#[tokio::test(start_paused = true)]
async fn the_line_of_the_test_is_not_lost_when_the_clock_jumps() {
    let line = line("far-up-jumps").await;
    for _ in 0..40 {
        line.passes(30).await;
    }
    assert_eq!(line.wire.gave_up.load(Ordering::SeqCst), 0);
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
