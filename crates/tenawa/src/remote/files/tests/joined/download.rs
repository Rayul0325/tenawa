//! Tests of the far path of a download: the making, the page, the button, and the transfer.

use super::*;

// ---- the line: a joined computer and the main one, in memory ----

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
