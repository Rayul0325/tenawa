#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
//! Several computers joined under one main computer, over a line that is
//! no network: the routing of calls, what holds for callers on every
//! computer, the rules for a computer out of reach, and the alerts.

mod common;

use common::{ADDRESS, MAIN, MEMBER, World, app, breathe, cli, ids, viewer};
use serde_json::{Value, json};
use std::time::Duration;
use tenawa_core::{ErrorCode, Level, ToolResult};
use tenawa_link::wire::{Up, WireCaller, WireFacts, WireSession, WireStanding};
use tenawa_link::{Entrance, MAX_PACKET_BYTES, Packet, Timing};
use tenawa_session::SessionState;
use tenawa_store::{AlertKind, Mark, Secret};
use tenawa_tools::Caller;

const ALL: [AlertKind; 4] = [AlertKind::NeedsYou, AlertKind::Error, AlertKind::Done, AlertKind::Exited];

fn hosts(result: &Value) -> Vec<(String, bool)> {
    let lines = result["hosts"].as_array().unwrap();
    lines
        .iter()
        .map(|line| (line["host"].as_str().unwrap().to_string(), line["connected"].as_bool().unwrap()))
        .collect()
}

/// A world with one joined computer whose line is up.
async fn joined() -> World {
    let mut world = World::new();
    world.join(MEMBER);
    breathe().await;
    assert!(world.hub.is_connected(MEMBER), "the joined computer dialed the main one");
    world
}

// ---- the line of the tests -------------------------------------------------------

/// A jump of the stopped clock ends the hub's hold and the line's limit in one step. The line of these tests
/// takes the answer then; one that picks one of the two at random gives a message up somewhere in forty jumps.
#[tokio::test(start_paused = true)]
async fn the_line_of_the_tests_is_not_lost_when_the_clock_jumps() {
    let world = joined().await;
    for _ in 0..40 {
        tokio::time::advance(Duration::from_secs(30)).await;
        breathe().await;
    }
    assert_eq!(world.member(MEMBER).line.gave_up.load(std::sync::atomic::Ordering::SeqCst), 0);
}

/// The other order. The real client looks at its limit before the answer, so there an answer that is due
/// together with the limit is a lost one (that takes an answer 10 s later than the hub's hold). An order that
/// was handed out in it never ran, and does not run later. The main computer cannot tell that from a call that is
/// still running: the caller waits out the tool's own time limit and gets `timeout`.
#[tokio::test(start_paused = true)]
async fn a_call_handed_out_in_an_answer_that_the_line_gave_up_is_a_timeout_and_the_line_comes_back() {
    let world = joined().await;
    let member = world.member(MEMBER);
    let there = member.agent("web", Some("idle"));
    // The question that waits now brings what is asked before the call; the one after it brings the call.
    *member.line.lose_next.lock().unwrap() = Some("wait".to_string());
    let say = json!({"id": "mb/t1", "text": "go on"});
    let error = world.main.call(&cli(), "say", say.clone()).await.unwrap_err();
    assert_eq!(error.code, ErrorCode::Timeout, "{}", error.message);
    assert!(error.message.contains("may still have run"), "{}", error.message);
    assert!(member.typed(&there).is_empty(), "the order was in the answer that was lost");
    // The line is back by itself, and the next call runs, once.
    world.main.call(&cli(), "say", say).await.unwrap();
    assert_eq!(member.typed(&there), ["go on"]);
}

// ---- one list, and calls to the right computer ---------------------------------

#[tokio::test(start_paused = true)]
async fn the_sessions_of_both_computers_are_one_list_on_either_side() {
    let world = joined().await;
    let here = world.main.agent("api", Some("working"));
    let there = world.member(MEMBER).agent("web", Some("blocked"));
    assert_eq!((here.as_str(), there.as_str()), ("t1", "t1"), "the same address on both computers");

    // On the main computer, for an outside connection and for the command line.
    for caller in [viewer(), cli()] {
        let overview = world.main.call(&caller, "overview", json!({})).await.unwrap();
        assert_eq!(hosts(&overview), [(MAIN.to_string(), true), (MEMBER.to_string(), true)]);
        assert_eq!(ids(&overview["sessions"]), ["t1", "mb/t1"], "its own bare, the other's with its name");
        assert_eq!(overview["sessions"][1]["host"], MEMBER);
        assert_eq!(overview["sessions"][1]["name"], "web");
    }
    // On the joined computer, for its command line: the same sessions, seen from there.
    let overview = world.member(MEMBER).call(&cli(), "overview", json!({})).await.unwrap();
    assert_eq!(hosts(&overview), [(MEMBER.to_string(), true), (MAIN.to_string(), true)]);
    assert_eq!(ids(&overview["sessions"]), ["t1", "studio/t1"]);
    assert_eq!(overview["sessions"][1]["name"], "api");
    // `my_turn` covers every computer too.
    let turn = world.main.call(&viewer(), "my_turn", json!({})).await.unwrap();
    assert_eq!(ids(&turn["waiting"]), ["mb/t1"]);
    // One computer alone.
    let only = world.main.call(&cli(), "overview", json!({"host": MEMBER})).await.unwrap();
    assert_eq!(
        (hosts(&only), ids(&only["sessions"])),
        (vec![(MEMBER.to_string(), true)], vec!["mb/t1".into()])
    );
}

#[tokio::test(start_paused = true)]
async fn a_call_reaches_a_session_of_the_other_computer_in_both_directions() {
    let world = joined().await;
    let member = world.member(MEMBER);
    let here = world.main.agent("api", Some("idle"));
    let there = member.agent("web", Some("idle"));
    world.main.engine.set_screen(&here, "the screen on the main computer");
    member.engine.set_screen(&there, "the screen on the joined computer");

    // From the main computer to the joined one.
    for id in ["mb/t1", "web"] {
        let look = world.main.call(&cli(), "look", json!({"id": id})).await.unwrap();
        assert_eq!(look["screen"], "the screen on the joined computer", "{id}");
        assert_eq!((&look["id"], &look["host"]), (&json!("mb/t1"), &json!(MEMBER)));
    }
    let said = world.main.call(&cli(), "say", json!({"id": "mb/t1", "text": "go on"})).await.unwrap();
    assert_eq!((&said["ok"], &said["id"]), (&json!(true), &json!("mb/t1")));
    assert_eq!(member.typed(&there), ["go on"], "typed by the joined computer's engine");
    assert!(world.main.typed(&here).is_empty());

    // From the joined computer to the main one.
    let look = member.call(&cli(), "look", json!({"id": "studio/t1"})).await.unwrap();
    assert_eq!(look["screen"], "the screen on the main computer");
    assert_eq!(look["id"], "studio/t1");
    member.call(&Caller::stdio(), "say", json!({"id": "api", "text": "and you"})).await.unwrap();
    assert_eq!(world.main.typed(&here), ["and you"]);

    // Each computer wrote what it ran, under the caller it really came from.
    let on_member: Vec<(String, String)> =
        member.history().iter().map(|line| (line.caller.clone(), line.tool.clone())).collect();
    assert!(on_member.contains(&("studio:cli".to_string(), "say".to_string())), "{on_member:?}");
    assert!(on_member.contains(&("cli".to_string(), "look".to_string())), "its own caller, in its own words");
    let on_main: Vec<(String, String)> =
        world.main.history().iter().map(|line| (line.caller.clone(), line.tool.clone())).collect();
    assert!(on_main.contains(&("mb:cli".to_string(), "look".to_string())), "{on_main:?}");
    assert!(on_main.contains(&("mb:stdio".to_string(), "say".to_string())), "{on_main:?}");
}

#[tokio::test(start_paused = true)]
async fn a_call_from_one_joined_computer_to_another_goes_through_the_main_one() {
    let mut world = joined().await;
    world.join("air");
    breathe().await;
    let far = world.member("air").agent("far", Some("idle"));
    world.member("air").engine.set_screen(&far, "the screen on air");

    let member = world.member(MEMBER);
    let overview = member.call(&cli(), "overview", json!({})).await.unwrap();
    let names: Vec<String> = hosts(&overview).into_iter().map(|(host, _)| host).collect();
    assert_eq!(names, [MEMBER, MAIN, "air"]);
    assert_eq!(ids(&overview["sessions"]), ["air/t1"]);
    let look = member.call(&cli(), "look", json!({"id": "air/t1"})).await.unwrap();
    assert_eq!((&look["screen"], &look["id"]), (&json!("the screen on air"), &json!("air/t1")));
    // The computer that ran it knows whose inside caller it was.
    let line = world.member("air").history().pop().unwrap();
    assert_eq!((line.caller.as_str(), line.tool.as_str()), ("mb:cli", "look"));
}

// ---- what holds for an outside connection on every computer --------------------

#[tokio::test(start_paused = true)]
async fn a_connections_level_holds_on_the_joined_computer_too() {
    let world = joined().await;
    let member = world.member(MEMBER);
    let there = member.agent("web", Some("idle"));

    // The main computer's own dispatcher refuses first.
    let refused = world.main.call(&viewer(), "say", json!({"id": "mb/t1", "text": "x"})).await.unwrap_err();
    assert_eq!(refused.code, ErrorCode::ForbiddenLevel);
    // And should a call of that connection ever get past it, the joined
    // computer runs it as the same connection with the same level.
    let computers = world.main.context.computers();
    let handed =
        computers.run(MEMBER, &viewer(), "say", json!({"id": "mb/t1", "text": "x"})).await.unwrap_err();
    assert_eq!(handed.code, ErrorCode::ForbiddenLevel);
    assert!(member.typed(&there).is_empty(), "nothing was typed");
    let line = member.history().pop().unwrap();
    assert_eq!((line.caller.as_str(), line.error), ("viewer", Some(ErrorCode::ForbiddenLevel)));

    // A `full` connection may; what the `view` one may do, it does there too.
    world.main.call(&app(), "say", json!({"id": "mb/t1", "text": "go"})).await.unwrap();
    assert_eq!(member.typed(&there), ["go"]);
    world.main.call(&viewer(), "look", json!({"id": "mb/t1"})).await.unwrap();
}

#[tokio::test(start_paused = true)]
async fn results_from_the_joined_computer_are_redacted_for_a_connection() {
    let world = joined().await;
    let member = world.member(MEMBER);
    let there = member.agent("web", Some("blocked"));
    let secret = format!("sk-{}", "a1B2c3D4".repeat(5));
    member.engine.set_screen(&there, &format!("export KEY={secret}\nready"));

    let look = world.main.call(&viewer(), "look", json!({"id": "mb/t1"})).await.unwrap();
    assert!(!look.to_string().contains(&secret), "{look}");
    assert!(look["screen"].as_str().unwrap().contains("[redacted]"), "{look}");
    let turn = world.main.call(&viewer(), "my_turn", json!({})).await.unwrap();
    assert!(!turn.to_string().contains(&secret), "{turn}");
    // An inside caller sees it as it is.
    let look = world.main.call(&cli(), "look", json!({"id": "mb/t1"})).await.unwrap();
    assert!(look["screen"].as_str().unwrap().contains(&secret));
}

#[tokio::test(start_paused = true)]
async fn a_session_hidden_on_the_joined_computer_does_not_exist_for_a_connection() {
    let world = joined().await;
    let member = world.member(MEMBER);
    let shown = member.agent("shown", Some("idle"));
    let secret = member.agent("secret", Some("idle"));
    member.store.set_mark(Mark::Hidden, &secret).unwrap();

    let outside = world.main.call(&app(), "overview", json!({})).await.unwrap();
    assert_eq!(ids(&outside["sessions"]), [format!("mb/{shown}")]);
    for id in [format!("mb/{secret}"), "secret".to_string()] {
        let missing = world.main.call(&app(), "look", json!({"id": id})).await.unwrap_err();
        assert_eq!(missing.code, ErrorCode::NotFound, "{id}");
        let refused = world.main.call(&app(), "say", json!({"id": id, "text": "x"})).await.unwrap_err();
        assert_eq!(refused.code, ErrorCode::NotFound, "{id}");
    }
    // Handed over all the same, the joined computer itself does not know it for that caller.
    let computers = world.main.context.computers();
    let input = json!({"id": format!("mb/{secret}")});
    assert_eq!(computers.run(MEMBER, &app(), "look", input).await.unwrap_err().code, ErrorCode::NotFound);
    assert!(member.typed(&secret).is_empty());
    // What the main computer knows as hidden there.
    let hidden = computers.hidden().await.unwrap();
    assert!(hidden.hides(Some(MEMBER), &secret) && !hidden.hides(Some(MEMBER), &shown));
    // The joined computer knows its own marks; of the others it knows
    // none, so for an outside caller there it shows none of their sessions.
    let from_there = member.context.computers().hidden().await.unwrap();
    assert!(from_there.hides(Some(MEMBER), &secret) && !from_there.hides(Some(MEMBER), &shown));
    assert!(from_there.hides(Some(MAIN), "t1"));

    // Inside callers of either computer see it, marked.
    let inside = world.main.call(&cli(), "overview", json!({})).await.unwrap();
    assert_eq!(ids(&inside["sessions"]), [format!("mb/{shown}"), format!("mb/{secret}")]);
    assert_eq!(inside["sessions"][1]["hidden"], true);
}

fn alert_about(world: &World, host: &str, id: &str) {
    world
        .main
        .store
        .append_alert(tenawa_store::NewAlert {
            at: world.main.context.now(),
            kind: AlertKind::NeedsYou,
            wait_kind: None,
            id: id.to_string(),
            host: host.to_string(),
            name: None,
            title: None,
            msg: None,
            turn: None,
            reminder: false,
            after_restart: false,
        })
        .unwrap();
}

#[tokio::test(start_paused = true)]
async fn a_joined_computer_whose_marks_nobody_knows_shows_nothing_to_a_connection() {
    let world = joined().await;
    // `air` is joined, but was never heard from since this service started.
    let new = tenawa_store::NewConnection::Member { host: "air".to_string() };
    world.main.store.create_connection(new, world.main.context.now()).unwrap();
    let member = world.member(MEMBER);
    let shown = member.agent("shown", Some("idle"));
    let secret = member.agent("secret", Some("idle"));
    member.store.set_mark(Mark::Hidden, &secret).unwrap();
    for (host, id) in [("air", "t1"), (MEMBER, shown.as_str()), (MEMBER, secret.as_str())] {
        alert_about(&world, host, id);
    }
    let seen_by = |caller: Caller| {
        let main = &world.main;
        async move {
            let news = main.call(&caller, "whats_new", json!({})).await.unwrap();
            let alerts = news["alerts"].as_array().unwrap().clone();
            alerts
                .iter()
                .map(|alert| format!("{}/{}", alert["host"].as_str().unwrap(), alert["id"].as_str().unwrap()))
                .collect::<Vec<_>>()
        }
    };
    // Nobody knows which of air's sessions are hidden: none of them is shown outside.
    assert_eq!(seen_by(viewer()).await, [format!("mb/{shown}")]);
    assert_eq!(seen_by(cli()).await.len(), 3, "inside callers see everything");

    // A computer that said its marks and then went out of reach cannot be
    // asked now either: what it said before does not count.
    member.line.cut(true);
    world.pass(10).await;
    assert!(!world.hub.is_connected(MEMBER));
    assert!(seen_by(viewer()).await.is_empty(), "nothing of a computer that cannot be asked");
    assert_eq!(seen_by(cli()).await.len(), 3, "inside callers see everything");
    member.line.cut(false);
    world.pass(8).await;
    assert_eq!(seen_by(viewer()).await, [format!("mb/{shown}")], "asked again, shown again");
}

// ---- a computer out of reach ----------------------------------------------------

#[tokio::test(start_paused = true)]
async fn a_joined_computer_out_of_reach_is_not_connected_and_calls_to_it_are_host_unavailable() {
    let world = joined().await;
    let member = world.member(MEMBER);
    world.main.agent("api", Some("idle"));
    member.agent("web", Some("idle"));
    let timing = Timing::default();

    member.line.cut(true);
    // Noticed in seconds: within the hold of a question plus the grace.
    let cut_at = tokio::time::Instant::now();
    while world.hub.is_connected(MEMBER) {
        tokio::time::sleep(Duration::from_millis(100)).await;
        assert!(
            cut_at.elapsed() <= timing.hold + timing.grace + Duration::from_secs(1),
            "not noticed in time"
        );
    }
    assert!(!world.hub.status()[0].connected);

    for caller in [cli(), viewer()] {
        let overview = world.main.call(&caller, "overview", json!({})).await.unwrap();
        assert_eq!(hosts(&overview), [(MAIN.to_string(), true), (MEMBER.to_string(), false)]);
        assert!(overview["hosts"][1]["message"].as_str().unwrap().contains("cannot be reached"));
        assert_eq!(ids(&overview["sessions"]), ["t1"], "its sessions dropped out, the rest is there");
    }
    for (tool, input) in [
        ("look", json!({"id": "mb/t1"})),
        ("say", json!({"id": "mb/t1", "text": "x"})),
        ("overview", json!({"host": MEMBER})),
        ("engine_functions", json!({"host": MEMBER})),
        // Its name in another letter case is the same computer, out of reach.
        ("overview", json!({"host": "MB"})),
        ("engine_functions", json!({"host": "Mb"})),
    ] {
        let error = world.main.call(&cli(), tool, input).await.unwrap_err();
        assert_eq!(error.code, ErrorCode::HostUnavailable, "{tool}");
    }
    // A name nobody has is still unknown, not unavailable.
    let nobody = world.main.call(&cli(), "overview", json!({"host": "nowhere"})).await.unwrap_err();
    assert_eq!(nobody.code, ErrorCode::HostUnknown);

    // Back: by itself, without anybody doing anything.
    member.line.cut(false);
    world.pass(8).await;
    assert!(world.hub.is_connected(MEMBER), "the joined computer dialed again");
    let look = world.main.call(&cli(), "look", json!({"id": "mb/t1"})).await.unwrap();
    assert_eq!(look["name"], "web");
}

#[tokio::test(start_paused = true)]
async fn a_joined_computer_that_does_not_reach_the_main_one_still_handles_its_own_sessions() {
    let world = joined().await;
    let member = world.member(MEMBER);
    world.main.agent("api", Some("idle"));
    let own = member.agent("web", Some("idle"));
    member.line.cut(true);
    world.pass(1).await;
    assert!(!member.link.state().reachable);

    // Its own sessions: everything works.
    let overview = member.call(&cli(), "overview", json!({})).await.unwrap();
    assert_eq!(hosts(&overview), [(MEMBER.to_string(), true), (MAIN.to_string(), false)]);
    assert_eq!(ids(&overview["sessions"]), ["t1"]);
    for id in ["t1", "web", "mb/t1"] {
        member.call(&cli(), "say", json!({"id": id, "text": "still here"})).await.unwrap();
    }
    assert_eq!(member.typed(&own).len(), 3);
    assert_eq!(
        member.call(&cli(), "overview", json!({"host": MEMBER})).await.unwrap()["sessions"][0]["id"],
        "t1"
    );

    // Anything that needs another computer, the alerts or their targets.
    for (tool, input) in [
        ("look", json!({"id": "studio/t1"})),
        ("say", json!({"id": "api", "text": "x"})),
        ("overview", json!({"host": MAIN})),
        ("overview", json!({"host": "air"})),
        ("overview", json!({"host": "STUDIO"})),
        ("engine_functions", json!({"host": MAIN})),
        ("whats_new", json!({})),
        ("alert_targets", json!({"action": "list"})),
        ("alert_targets", json!({"action": "add", "kind": "webhook", "value": ADDRESS})),
    ] {
        let error = member.call(&cli(), tool, input.clone()).await.unwrap_err();
        assert_eq!(error.code, ErrorCode::MainUnreachable, "{tool} {input}");
    }
    assert!(world.main.store.alert_targets().unwrap().is_empty());

    member.line.cut(false);
    world.pass(8).await;
    assert!(member.link.state().reachable, "the line came back by itself");
    assert_eq!(member.call(&cli(), "look", json!({"id": "studio/t1"})).await.unwrap()["name"], "api");
}

// ---- the join key ---------------------------------------------------------------

#[tokio::test(start_paused = true)]
async fn a_message_without_the_key_of_a_joined_computer_gets_nothing() {
    let world = joined().await;
    world.member(MEMBER).agent("web", Some("idle"));
    let key_of_a_connection = {
        let new = tenawa_store::NewConnection::Key { name: "bot".to_string(), level: Level::Full };
        world.main.store.create_connection(new, world.main.context.now()).unwrap().1
    };
    let ask = |key: Option<Secret>, up: Up| {
        let hub = world.hub.clone();
        async move { hub.receive(Packet { key, body: serde_json::to_value(up).unwrap() }).await }
    };
    for key in [None, Some(Secret::new("tnw_0000")), Some(Secret::new("")), Some(key_of_a_connection)] {
        for up in [
            Up::Hello,
            Up::Wait { can: Vec::new() },
            Up::Sessions { host: None, audience: tenawa_session::Audience::Inside.into() },
            Up::Run {
                host: None,
                caller: WireCaller { kind: tenawa_core::CallerKind::Cli, name: "x:cli".into(), level: None },
                tool: "overview".into(),
                input: json!({}),
            },
            Up::Picture { sessions: Vec::new(), ended: Vec::new(), ended_shown: Vec::new() },
            Up::Leave,
        ] {
            let kind = up.kind();
            let answer = ask(key.clone(), up).await;
            assert_eq!(answer["ok"], false, "{kind}");
            assert_eq!(answer["error"]["error"], "unauthorized", "{kind}: {answer}");
            assert!(!answer.to_string().contains("web"), "{answer}");
        }
    }
    // What is no message at all is refused as such.
    let nonsense = world.hub.receive(Packet { key: None, body: json!({"kind": "shell"}) }).await;
    assert_eq!(nonsense["error"]["error"], "invalid_input");
    assert_eq!(world.hub.member_hosts(), [MEMBER], "nobody was added, nobody was removed");
}

#[tokio::test(start_paused = true)]
async fn a_computer_with_a_wrong_key_never_gets_a_line() {
    let world = joined().await;
    world.main.agent("api", Some("idle"));
    let stranger = world.computer("mb", Secret::new("tnw_made_up_by_somebody_else"), String::new());
    world.pass(3).await;
    let state = stranger.link.state();
    assert!(!state.reachable && state.refused, "{state:?}");
    let error = stranger.call(&cli(), "look", json!({"id": "studio/t1"})).await.unwrap_err();
    assert_eq!(error.code, ErrorCode::MainUnreachable);
    assert!(error.message.contains("tenawa leave"), "{}", error.message);
    // Nor is anything it would have done there even sent.
    let error = stranger.link.mark_elsewhere(MAIN, "api", true).await.unwrap_err();
    assert_eq!(error.code, ErrorCode::MainUnreachable);
    assert!(!stranger.line.kinds().iter().any(|kind| kind != "hello"), "nothing but hello was tried");
}

#[tokio::test(start_paused = true)]
async fn revoking_the_connection_on_the_main_computer_ends_the_line_and_the_trust() {
    let world = joined().await;
    let member = world.member(MEMBER);
    world.main.agent("api", Some("idle"));
    member.agent("web", Some("blocked"));
    world.webhook(&ALL);
    world.pass(1).await;
    assert_eq!(world.main.ledger().len(), 1);

    assert!(world.main.store.revoke_connection(&member.connection).unwrap());
    world.pass(8).await;
    // On the main computer it is no computer any more.
    assert!(world.hub.member_hosts().is_empty());
    let overview = world.main.call(&cli(), "overview", json!({})).await.unwrap();
    assert_eq!(hosts(&overview), [(MAIN.to_string(), true)]);
    let gone = world.main.call(&cli(), "look", json!({"id": "mb/t1"})).await.unwrap_err();
    assert_eq!(gone.code, ErrorCode::HostUnknown);
    // Its sessions have not ended: no alert about that.
    world.pass(30).await;
    assert_eq!(world.main.ledger().len(), 1, "{:?}", world.main.ledger());

    // On the joined computer: its own sessions, and nothing of the others.
    let state = member.link.state();
    assert!(!state.reachable && state.refused, "{state:?}");
    assert_eq!(member.call(&cli(), "look", json!({"id": "t1"})).await.unwrap()["name"], "web");
    let error = member.call(&cli(), "look", json!({"id": "studio/t1"})).await.unwrap_err();
    assert_eq!(error.code, ErrorCode::MainUnreachable);
}

#[tokio::test(start_paused = true)]
async fn leaving_removes_the_joined_computers_connection_on_the_main_one() {
    let world = joined().await;
    let member = world.member(MEMBER);
    member.link.leave().await.unwrap();
    assert!(world.main.store.connections().unwrap().is_empty(), "the member connection is gone");
    assert!(world.hub.member_hosts().is_empty());
    // The key it still holds opens nothing.
    world.pass(3).await;
    assert!(member.link.state().refused);
}

#[tokio::test(start_paused = true)]
async fn a_joined_computers_line_carries_only_the_calls_of_its_own_inside_callers() {
    let world = joined().await;
    let member = world.member(MEMBER);
    world.main.agent("api", Some("idle"));
    // Whatever name it claims, the main computer writes whose line it was.
    let computers = member.context.computers();
    let forged = Caller::joined_cli("studio");
    computers.run(MAIN, &forged, "look", json!({"id": "studio/t1"})).await.unwrap();
    let line = world.main.history().pop().unwrap();
    assert_eq!(line.caller, "mb:cli");
    // And it cannot speak for an outside connection, whose level it would choose itself.
    let as_connection = computers.run(MAIN, &app(), "say", json!({"id": "studio/t1", "text": "x"})).await;
    assert_eq!(as_connection.unwrap_err().code, ErrorCode::Unauthorized);
    assert!(world.main.typed("t1").is_empty());
}

/// The joined computer's own program never sends such a message: this is
/// what the main computer does with a line that sends it all the same (a
/// joined computer that was taken over, or a changed program). A call that
/// claims to come from an outside connection would choose its own level;
/// the main computer runs none of it, whatever the level and the name say.
#[tokio::test(start_paused = true)]
async fn the_main_computer_refuses_a_line_that_claims_to_be_a_connection() {
    let world = joined().await;
    let key = member_key(&world);
    world.main.agent("api", Some("idle"));
    let claims = [
        WireCaller {
            kind: tenawa_core::CallerKind::Connection,
            name: "bot".to_string(),
            level: Some(Level::Full),
        },
        WireCaller {
            kind: tenawa_core::CallerKind::Connection,
            name: "bot".to_string(),
            level: Some(Level::View),
        },
        WireCaller { kind: tenawa_core::CallerKind::Connection, name: "studio:cli".to_string(), level: None },
    ];
    for caller in claims {
        // On the main computer itself (no `host`), and on it by its name.
        for host in [None, Some(MAIN.to_string())] {
            let up = Up::Run {
                host: host.clone(),
                caller: caller.clone(),
                tool: "say".to_string(),
                input: json!({"id": "t1", "text": "typed by a forged connection"}),
            };
            let body = serde_json::to_value(&up).unwrap();
            let answer = world.hub.receive(Packet { key: key.clone(), body }).await;
            let outcome = &answer["reply"]["outcome"];
            let refusal = if answer["ok"] == true { &outcome["error"] } else { &answer["error"] };
            assert_eq!(refusal["error"], "unauthorized", "{caller:?} {host:?}: {answer}");
        }
    }
    assert!(world.main.typed("t1").is_empty(), "nothing was typed into the session");
    assert!(world.main.history().is_empty(), "and no call was run: {:?}", world.main.history());

    // The same message as what the line may carry, an inside caller of its computer, is run.
    let up = Up::Run {
        host: None,
        caller: WireCaller { kind: tenawa_core::CallerKind::Cli, name: "mb:cli".to_string(), level: None },
        tool: "say".to_string(),
        input: json!({"id": "t1", "text": "typed by its own command line"}),
    };
    let answer = world.hub.receive(Packet { key, body: serde_json::to_value(&up).unwrap() }).await;
    assert_eq!(answer["ok"], true, "{answer}");
    assert_eq!(world.main.typed("t1"), ["typed by its own command line"]);
}

#[tokio::test(start_paused = true)]
async fn what_is_too_large_is_refused() {
    let world = joined().await;
    let facts = WireFacts {
        name: None,
        title: String::new(),
        state: SessionState::Idle,
        wait_kind: None,
        msg: String::new(),
        turn: 0,
        standing: WireStanding::Watched,
        muted: false,
        told_by_screen: false,
    };
    let sessions: Vec<WireSession> = (0..=tenawa_link::wire::MAX_PICTURE_SESSIONS)
        .map(|index| WireSession { id: format!("t{index}"), facts: facts.clone(), was: None })
        .collect();
    let key = world.main.store.connections().unwrap();
    assert_eq!(key.len(), 1);
    let up = Up::Picture { sessions, ended: Vec::new(), ended_shown: Vec::new() };
    // Through the joined computer's own line, with its own key.
    let body = serde_json::to_value(&up).unwrap();
    let key = member_key(&world);
    let answer = world.hub.receive(Packet { key: key.clone(), body }).await;
    assert_eq!(answer["error"]["error"], "invalid_input", "{answer}");
    // So is a picture that vouches for more ends than one computer can have sessions.
    let ended_shown = (0..=tenawa_link::wire::MAX_PICTURE_SESSIONS).map(|index| format!("t{index}"));
    let up = Up::Picture { sessions: Vec::new(), ended: Vec::new(), ended_shown: ended_shown.collect() };
    let body = serde_json::to_value(&up).unwrap();
    let answer = world.hub.receive(Packet { key, body }).await;
    assert_eq!(answer["error"]["error"], "invalid_input", "{answer}");
    assert_eq!(MAX_PACKET_BYTES, 4 * 1024 * 1024, "the stated bound of one message");
}

/// A fresh key for the joined computer (the store hands a key out once).
fn member_key(world: &World) -> Option<Secret> {
    let member = world.member(MEMBER);
    world.main.store.revoke_connection(&member.connection).unwrap();
    let new = tenawa_store::NewConnection::Member { host: MEMBER.to_string() };
    Some(world.main.store.create_connection(new, world.main.context.now()).unwrap().1)
}

#[tokio::test(start_paused = true)]
async fn a_call_under_way_fails_as_soon_as_its_computer_is_known_to_be_out_of_reach() {
    let world = joined().await;
    let member = world.member(MEMBER);
    member.agent("web", Some("idle"));
    let timing = Timing::default();
    // Cut a moment ago (the question it had with the main computer is gone
    // with the line): the main computer still takes it for connected, and
    // puts a call for it into its queue that may take minutes. Nothing
    // comes to fetch it.
    member.line.cut(true);
    breathe().await;
    assert!(world.hub.is_connected(MEMBER));
    let asked = tokio::time::Instant::now();
    let computers = world.main.context.computers();
    let error = computers.run(MEMBER, &cli(), "look", json!({"id": "mb/t1"})).await.unwrap_err();
    assert_eq!(error.code, ErrorCode::HostUnavailable, "not a timeout minutes later: {}", error.message);
    let noticed = timing.hold + timing.grace + timing.check + Duration::from_secs(1);
    assert!(asked.elapsed() <= noticed, "{:?}", asked.elapsed());
}

#[tokio::test(start_paused = true)]
async fn what_a_joined_computer_remembers_while_the_line_is_down_is_bounded() {
    use tenawa_alerts::{Outlet, SessionFacts, Standing};
    let world = joined().await;
    let member = world.member(MEMBER);
    member.line.cut(true);
    world.pass(1).await;
    let busy = SessionFacts {
        name: None,
        title: String::new(),
        state: SessionState::Working,
        wait_kind: None,
        msg: String::new(),
        turn: 1,
        standing: Standing::Watched,
        muted: false,
        told_by_screen: false,
    };
    // Far more sessions than are remembered work and end while nobody can be told.
    let many = tenawa_link::MAX_REMEMBERED + 300;
    for round in 0..3 {
        let sessions = (0..many).map(|index| (format!("t{round}x{index}"), busy.clone())).collect();
        member.link.picture(sessions, Default::default(), Default::default());
        member.link.picture(Vec::new(), Default::default(), Default::default());
    }
    member.line.cut(false);
    world.pass(8).await;
    let carried = member.line.carried.lock().unwrap().clone();
    let pictures: Vec<&Value> = carried.iter().filter(|body| body["kind"] == "picture").collect();
    let most = pictures.iter().map(|body| body["ended"].as_array().unwrap().len()).max().unwrap();
    assert_eq!(most, tenawa_link::MAX_REMEMBERED, "no more than the bound was kept");
}

/// What the joined computer's pictures vouched for (`ended_shown`), each
/// picture that vouched for anything.
fn vouched(member: &common::Joined) -> Vec<Vec<String>> {
    let carried = member.line.carried.lock().unwrap();
    let pictures = carried.iter().filter(|body| body["kind"] == "picture");
    let lists = pictures.map(|body| {
        let list = body["ended_shown"].as_array().unwrap();
        list.iter().map(|id| id.as_str().unwrap().to_string()).collect::<Vec<_>>()
    });
    lists.filter(|list| !list.is_empty()).collect()
}

#[tokio::test(start_paused = true)]
async fn a_joined_computer_vouches_only_for_ends_it_knows_to_be_unhidden() {
    use std::collections::BTreeSet;
    use tenawa_alerts::{Outlet, SessionFacts, Standing};
    let world = joined().await;
    let member = world.member(MEMBER);
    world.pass(1).await;
    let idle = |standing: Standing| SessionFacts {
        name: None,
        title: String::new(),
        state: SessionState::Idle,
        wait_kind: None,
        msg: String::new(),
        turn: 1,
        standing,
        muted: false,
        told_by_screen: false,
    };
    // Five sessions, one of them hidden; then only one is listed any more.
    // Of one the watcher says that it carried the hidden mark to its end.
    // The one last seen hidden is said by nobody to have ended hidden (its
    // mark was forgotten before the look): it is not vouched for either.
    let all = vec![
        ("t1".to_string(), idle(Standing::Watched)),
        ("t2".to_string(), idle(Standing::Quiet)),
        ("t3".to_string(), idle(Standing::Watched)),
        ("t4".to_string(), idle(Standing::Unwatched)),
        ("t5".to_string(), idle(Standing::Watched)),
    ];
    member.link.picture(all, BTreeSet::new(), Default::default());
    world.pass(2).await;
    assert!(vouched(member).is_empty());
    let stays = vec![("t5".to_string(), idle(Standing::Watched))];
    member.link.picture(stays, BTreeSet::from(["t3".to_string()]), Default::default());
    world.pass(2).await;
    assert_eq!(vouched(member), [vec!["t1".to_string(), "t2".to_string()]]);
    // Said once: what the main computer took is not said again. (The
    // joined computer's own watcher looks meanwhile, finds no session at
    // all, and so vouches for the one that was left.)
    world.pass(120).await;
    let all: Vec<String> = vouched(member).concat();
    assert_eq!(all, ["t1", "t2", "t5"], "{:?}", vouched(member));
}

#[tokio::test(start_paused = true)]
async fn the_ends_a_joined_computer_vouches_for_while_the_line_is_down_are_bounded() {
    use tenawa_alerts::{Outlet, SessionFacts, Standing};
    let world = joined().await;
    let member = world.member(MEMBER);
    member.line.cut(true);
    world.pass(1).await;
    let idle = SessionFacts {
        name: None,
        title: String::new(),
        state: SessionState::Idle,
        wait_kind: None,
        msg: String::new(),
        turn: 1,
        standing: Standing::Watched,
        muted: false,
        told_by_screen: false,
    };
    // Far more sessions than are remembered come and go while nobody can be told.
    let many = tenawa_link::MAX_REMEMBERED + 300;
    for round in 0..3 {
        let sessions = (0..many).map(|index| (format!("t{round}x{index}"), idle.clone())).collect();
        member.link.picture(sessions, Default::default(), Default::default());
        member.link.picture(Vec::new(), Default::default(), Default::default());
    }
    member.line.cut(false);
    world.pass(8).await;
    let most = vouched(member).iter().map(Vec::len).max().unwrap();
    assert_eq!(most, tenawa_link::MAX_REMEMBERED, "no more than the bound was kept");
}

#[tokio::test(start_paused = true)]
async fn the_end_of_a_session_that_ended_hidden_is_never_said() {
    use std::collections::BTreeSet;
    use tenawa_alerts::{Outlet, SessionFacts, Standing};
    let world = joined().await;
    world.webhook(&ALL);
    let member = world.member(MEMBER);
    world.pass(1).await;
    let busy = |name: &str| SessionFacts {
        name: Some(name.to_string()),
        title: String::new(),
        state: SessionState::Working,
        wait_kind: None,
        msg: String::new(),
        turn: 1,
        standing: Standing::Watched,
        muted: false,
        told_by_screen: false,
    };
    // Two sessions work and are gone at the next look; one of them carried
    // the hidden mark to its end.
    let both = vec![("t7".to_string(), busy("secret")), ("t8".to_string(), busy("open"))];
    member.link.picture(both, BTreeSet::new(), Default::default());
    member.link.picture(Vec::new(), BTreeSet::from(["t7".to_string()]), Default::default());
    world.pass(30).await;
    let ended: Vec<String> =
        world.main.ledger().into_iter().map(|alert| alert.name.unwrap_or_default()).collect();
    assert_eq!(ended, ["open"], "the one that ended hidden is not said");
    let carried = serde_json::to_string(&*member.line.carried.lock().unwrap()).unwrap();
    assert!(!carried.contains("secret"), "{carried}");
}

#[tokio::test(start_paused = true)]
async fn a_main_computer_that_started_anew_is_told_everything_again_at_once() {
    let mut world = joined().await;
    world.webhook(&ALL);
    let waits = world.member(MEMBER).agent("waits", Some("blocked"));
    world.pass(1).await;
    assert_eq!(world.main.ledger().len(), 1);

    // The main computer's service restarts; nothing changes on the joined one.
    world.member(MEMBER).line.cut(true);
    world.restart_main().await;
    world.pass(2).await;
    world.member(MEMBER).line.cut(false);
    world.pass(8).await;
    // What still waits is alerted again, as found after a restart, without
    // waiting for the joined computer's next look.
    let ledger = world.main.ledger();
    assert_eq!(ledger.len(), 2, "{ledger:?}");
    assert_eq!((ledger[1].host.as_str(), ledger[1].id.as_str()), (MEMBER, waits.as_str()));
    assert!(ledger[1].after_restart);
}

// ---- a computer that is removed, a service that is put together anew --------------

/// Start `tool` on `computer` as its own command line, on a task of its own.
fn under_way(
    computer: &common::Computer,
    tool: &'static str,
    input: Value,
) -> tokio::task::JoinHandle<ToolResult> {
    let dispatcher = computer.dispatcher.clone();
    tokio::spawn(async move { dispatcher.call(&cli(), tool, input).await })
}

#[tokio::test(start_paused = true)]
async fn a_call_handed_to_a_computer_before_it_was_removed_runs_to_its_end_and_is_answered() {
    for leaves in [false, true] {
        let world = joined().await;
        let member = world.member(MEMBER);
        member.agent("web", Some("idle"));
        // Typing takes the joined computer's engine a while.
        member.slow.hold("terminal.send", Duration::from_secs(20));
        let said = under_way(&world.main, "say", json!({"id": "mb/t1", "text": "hello"}));
        world.pass(2).await;
        assert!(!said.is_finished() && member.typed("t1").is_empty(), "the call is under way over there");

        if leaves {
            member.link.leave().await.unwrap();
        } else {
            // What `connections revoke` does: the store, and the hub at once.
            assert!(world.main.store.revoke_connection(&member.connection).unwrap());
            world.hub.removed(MEMBER);
        }
        // The question it had standing is answered at once: it is told.
        breathe().await;
        assert!(member.link.state().refused, "leaves: {leaves}");
        // From this moment it is no computer: in no list, and nothing new goes to it.
        assert!(world.hub.member_hosts().is_empty() && world.hub.status().is_empty());
        let overview = world.main.call(&cli(), "overview", json!({})).await.unwrap();
        assert_eq!(hosts(&overview), [(MAIN.to_string(), true)]);
        let new = world.main.context.computers().run(MEMBER, &cli(), "look", json!({"id": "mb/t1"})).await;
        assert_eq!(new.unwrap_err().code, ErrorCode::HostUnknown, "leaves: {leaves}");
        // Its key opens nothing else.
        for kind in ["hello", "wait", "blind"] {
            let packet = Packet { key: Some(member.key.clone()), body: json!({"kind": kind}) };
            let answer = world.hub.receive(packet).await;
            assert_eq!(answer["error"]["error"], "unauthorized", "{kind}: {answer}");
        }
        assert!(world.hub.awaits_answers_of(member.key.expose()), "only the answer is still awaited");

        // The call runs to its end over there, and its result comes back.
        world.pass(25).await;
        let result = said.await.unwrap().unwrap_or_else(|error| panic!("leaves {leaves}: {error:?}"));
        assert_eq!(result["ok"], true, "{result}");
        assert_eq!(member.typed("t1"), ["hello"]);
        // With the last answer the key is forgotten for good.
        assert!(!world.hub.awaits_answers_of(member.key.expose()));
        let late = Packet {
            key: Some(member.key.clone()),
            body: json!({"kind": "answer", "order": 1, "answer": {"ok": {}}}),
        };
        assert_eq!(world.hub.receive(late).await["error"]["error"], "unauthorized");
    }
}

#[tokio::test(start_paused = true)]
async fn a_removed_computer_is_awaited_no_longer_than_its_callers_wait() {
    let world = joined().await;
    let member = world.member(MEMBER);
    member.agent("web", Some("idle"));
    let timing = Timing::default();
    member.slow.hold("terminal.send", Duration::from_secs(20));
    let caller = cli();
    let computers = world.main.context.computers();
    let asked = tokio::time::Instant::now();
    let (answer, ()) =
        tokio::join!(computers.run(MEMBER, &caller, "say", json!({"id": "mb/t1", "text": "x"})), async {
            world.pass(2).await;
            assert!(world.main.store.revoke_connection(&member.connection).unwrap());
            world.hub.removed(MEMBER);
            assert!(world.hub.awaits_answers_of(member.key.expose()));
            // The removed computer never gets its answer through.
            member.line.cut(true);
        });
    assert_eq!(answer.unwrap_err().code, ErrorCode::Timeout);
    assert_eq!(asked.elapsed(), timing.call, "the caller gave up when a call's time was over");
    // Nobody waits any more: nothing of the removed computer is kept.
    assert!(!world.hub.awaits_answers_of(member.key.expose()));
}

#[tokio::test(start_paused = true)]
async fn an_answer_nobody_waits_for_is_refused_and_not_said_again() {
    let world = joined().await;
    let member = world.member(MEMBER);
    member.agent("web", Some("idle"));
    member.slow.hold("terminal.send", Duration::from_secs(20));
    // Whoever asked stops waiting, and then the computer is removed: no
    // answer of it is awaited.
    let caller = cli();
    let computers = world.main.context.computers();
    tokio::select! {
        answer = computers.run(MEMBER, &caller, "say", json!({"id": "mb/t1", "text": "x"})) => {
            panic!("answered before anybody stopped waiting: {answer:?}")
        }
        () = world.pass(2) => {}
    }
    assert!(world.main.store.revoke_connection(&member.connection).unwrap());
    world.hub.removed(MEMBER);
    assert!(!world.hub.awaits_answers_of(member.key.expose()));

    world.pass(60).await;
    assert_eq!(member.typed("t1"), ["x"], "what was handed to it was carried out to its end");
    let answers = member.line.kinds().iter().filter(|kind| *kind == "answer").count();
    assert_eq!(answers, 1, "refused once, not tried again");
}

#[tokio::test(start_paused = true)]
async fn a_removed_computers_own_call_that_runs_on_the_main_computer_runs_to_its_end() {
    let world = joined().await;
    let member = world.member(MEMBER);
    world.main.agent("api", Some("idle"));
    world.main.slow.hold("terminal.send", Duration::from_secs(20));
    let said = under_way(member, "say", json!({"id": "studio/t1", "text": "hello"}));
    world.pass(2).await;
    assert!(!said.is_finished() && world.main.typed("t1").is_empty());

    assert!(world.main.store.revoke_connection(&member.connection).unwrap());
    world.hub.removed(MEMBER);
    world.pass(8).await;
    assert!(member.link.state().refused, "the joined computer knows it was removed");
    assert!(!said.is_finished());

    world.pass(20).await;
    let result = said.await.unwrap().unwrap();
    assert_eq!(result["ok"], true, "{result}");
    assert_eq!(world.main.typed("t1"), ["hello"]);
    // Nothing new of it is taken.
    let error = member.call(&cli(), "look", json!({"id": "studio/t1"})).await.unwrap_err();
    assert_eq!(error.code, ErrorCode::MainUnreachable);
}

#[tokio::test(start_paused = true)]
async fn revoking_a_joined_computer_is_known_before_anything_more_is_handed_to_it() {
    let world = joined().await;
    let member = world.member(MEMBER);
    member.agent("web", Some("idle"));
    world.pass(1).await;
    // Only the store was told; the hub has not looked yet, and the removed
    // computer's question is still held.
    assert!(world.main.store.revoke_connection(&member.connection).unwrap());
    let computers = world.main.context.computers();
    let error = computers.run(MEMBER, &cli(), "say", json!({"id": "mb/t1", "text": "x"})).await.unwrap_err();
    assert!(
        matches!(error.code, ErrorCode::HostUnavailable | ErrorCode::HostUnknown),
        "{:?}: {}",
        error.code,
        error.message
    );
    world.pass(30).await;
    assert!(member.typed("t1").is_empty(), "nothing was handed to the held question");
    let got: Vec<Value> = member.line.carried.lock().unwrap().clone();
    assert!(!got.iter().any(|body| body["kind"] == "answer"), "it never had anything to answer");
}

#[tokio::test(start_paused = true)]
async fn a_call_under_way_with_a_joined_computer_outlives_a_service_that_puts_itself_together_anew() {
    let mut world = joined().await;
    world.member(MEMBER).agent("web", Some("idle"));
    world.member(MEMBER).slow.hold("terminal.send", Duration::from_secs(20));
    let said = under_way(&world.main, "say", json!({"id": "mb/t1", "text": "hello"}));
    world.pass(2).await;
    assert!(!said.is_finished());

    // New dispatcher, new watcher; the hub is the one it was.
    world.reassemble_main().await;
    // New calls are the new service's at once.
    let look = world.main.call(&cli(), "look", json!({"id": "mb/t1"})).await.unwrap();
    assert_eq!(look["name"], "web");
    world.pass(25).await;
    let result = said.await.unwrap().unwrap();
    assert_eq!(result["ok"], true, "{result}");
    assert_eq!(world.member(MEMBER).typed("t1"), ["hello"]);
}

#[tokio::test(start_paused = true)]
async fn an_answer_that_cannot_be_sent_for_a_moment_is_sent_again() {
    let world = joined().await;
    let member = world.member(MEMBER);
    member.agent("web", Some("idle"));
    member.slow.hold("terminal.send", Duration::from_secs(4));
    let said = under_way(&world.main, "say", json!({"id": "mb/t1", "text": "hello"}));
    world.pass(3).await;
    // The line is down for the moment in which the call gets done: shorter
    // than it takes the main computer to count the joined one as gone.
    member.line.cut(true);
    world.pass(2).await;
    assert_eq!(member.typed("t1"), ["hello"], "done over there, and the answer could not be sent");
    assert!(!said.is_finished());
    member.line.cut(false);
    world.pass(3).await;
    assert!(said.is_finished(), "the answer was sent again");
    assert_eq!(said.await.unwrap().unwrap()["ok"], true);

    // A line that stays down longer than the main computer waits: the call
    // was done over there, the main computer gives up waiting, and its
    // answer is not sent after all that time. Whoever asked is not told
    // that nothing happened.
    let said = under_way(&world.main, "say", json!({"id": "mb/t1", "text": "again"}));
    world.pass(3).await;
    member.line.cut(true);
    world.pass(30).await;
    assert_eq!(said.await.unwrap().unwrap_err().code, ErrorCode::Timeout);
    assert_eq!(member.typed("t1"), ["hello", "again"]);
    let before = member.line.kinds().iter().filter(|kind| *kind == "answer").count();
    member.line.cut(false);
    world.pass(20).await;
    let after = member.line.kinds().iter().filter(|kind| *kind == "answer").count();
    assert_eq!(after, before, "nobody waits for it any more");
}

#[tokio::test(start_paused = true)]
async fn a_call_handed_to_a_computer_that_then_goes_out_of_reach_is_a_timeout_and_keeps_its_place() {
    let world = joined().await;
    let member = world.member(MEMBER);
    member.agent("web", Some("idle"));
    // One changing call a minute, so that a place that is kept shows.
    world.main.store.update_settings(|settings| settings.limits.changes_per_minute = 1).unwrap();
    // The joined computer has taken the call and is busy with it when the
    // line goes down.
    member.slow.hold("terminal.send", Duration::from_secs(4));
    let dispatcher = world.main.dispatcher.clone();
    let said =
        tokio::spawn(
            async move { dispatcher.call(&app(), "say", json!({"id": "mb/t1", "text": "hello"})).await },
        );
    world.pass(3).await;
    member.line.cut(true);
    world.pass(30).await;
    let error = said.await.unwrap().unwrap_err();
    assert_eq!(error.code, ErrorCode::Timeout, "{}", error.message);
    assert!(error.message.contains("may still happen"), "{}", error.message);
    assert_eq!(member.typed("t1"), ["hello"], "and it did happen over there");
    // It may have run, so its place in the runaway guard is not given back.
    let next = world.main.call(&app(), "say", json!({"id": "mb/t1", "text": "again"})).await.unwrap_err();
    assert_eq!(next.code, ErrorCode::SlowDown, "{}", next.message);

    // A call that never left the main computer did not run: it is
    // `host_unavailable`, and its place is free again for the next one.
    let other = Caller::connection("other", Level::Full);
    for _ in 0..2 {
        let error = world.main.call(&other, "say", json!({"id": "mb/t1", "text": "x"})).await.unwrap_err();
        assert_eq!(error.code, ErrorCode::HostUnavailable, "{}", error.message);
    }
}

#[tokio::test(start_paused = true)]
async fn a_call_the_joined_computer_sent_whose_answer_never_came_back_is_a_timeout_and_keeps_its_place() {
    let world = joined().await;
    let member = world.member(MEMBER);
    world.main.agent("api", Some("idle"));
    member.store.update_settings(|settings| settings.limits.changes_per_minute = 1).unwrap();
    // The main computer takes the call and does it; its answer is lost on
    // the way back.
    *member.line.lose_next.lock().unwrap() = Some("run".to_string());
    let error = member.call(&cli(), "say", json!({"id": "studio/t1", "text": "hello"})).await.unwrap_err();
    assert_eq!(error.code, ErrorCode::Timeout, "{}", error.message);
    assert!(error.message.contains("may still happen"), "{}", error.message);
    assert_eq!(world.main.typed("t1"), ["hello"], "and it did happen over there");
    assert!(member.link.state().reachable, "one lost answer is not a line that is down");
    // It may have run, so its place in the runaway guard is not given back.
    let next = member.call(&cli(), "say", json!({"id": "studio/t1", "text": "again"})).await.unwrap_err();
    assert_eq!(next.code, ErrorCode::SlowDown, "{}", next.message);
}

#[tokio::test(start_paused = true)]
async fn a_call_the_joined_computer_sent_before_the_line_broke_is_a_timeout_not_main_unreachable() {
    let world = joined().await;
    let member = world.member(MEMBER);
    world.main.agent("api", Some("idle"));
    // The call is with the main computer, which is busy with it, when the
    // line breaks.
    world.main.slow.hold("terminal.send", Duration::from_secs(4));
    let said = under_way(&member.computer, "say", json!({"id": "studio/t1", "text": "hello"}));
    world.pass(2).await;
    member.line.cut(true);
    world.pass(10).await;
    let error = said.await.unwrap().unwrap_err();
    assert_eq!(error.code, ErrorCode::Timeout, "{}", error.message);
    assert!(error.message.contains("may still happen"), "{}", error.message);
    assert_eq!(world.main.typed("t1"), ["hello"], "the main computer did it all the same");
    // A call made while the line is known to be down was never sent.
    let error = member.call(&cli(), "say", json!({"id": "studio/t1", "text": "x"})).await.unwrap_err();
    assert_eq!(error.code, ErrorCode::MainUnreachable, "{}", error.message);
    assert_eq!(world.main.typed("t1").len(), 1);
}

#[tokio::test(start_paused = true)]
async fn a_call_that_was_not_sent_or_was_refused_by_the_main_computer_did_not_run_and_is_no_timeout() {
    let world = joined().await;
    let member = world.member(MEMBER);
    world.main.agent("api", Some("idle"));
    // What the main computer itself answers, a refusal too, is its answer.
    *member.line.fail_next.lock().unwrap() = Some("mark".to_string());
    let error = member.link.mark_elsewhere(MAIN, "api", true).await.unwrap_err();
    assert_eq!(error.code, ErrorCode::Internal, "{}", error.message);
    // The line was cut this moment: the joined computer still takes it for
    // whole and tries, and no connection can be made. Nothing was sent.
    member.line.cut(true);
    assert!(member.link.state().reachable);
    let error = member.link.mark_elsewhere(MAIN, "api", true).await.unwrap_err();
    assert_eq!(error.code, ErrorCode::MainUnreachable, "{}", error.message);
    assert!(world.main.store.marked(Mark::Hidden).unwrap().is_empty(), "nothing was hidden");
}

#[tokio::test(start_paused = true)]
async fn the_time_the_main_computers_own_entrance_is_closed_is_not_counted_against_a_joined_computer() {
    let timing = Timing::default();
    let mut world = joined().await;
    // A second joined computer, which is out of reach before any of it.
    world.join("air");
    breathe().await;
    world.member("air").line.cut(true);
    world.pass(10).await;
    assert!(!world.hub.is_connected("air"));
    let member = world.member(MEMBER);
    member.agent("web", Some("idle"));
    member.slow.hold("terminal.send", Duration::from_secs(30));
    let said = under_way(&world.main, "say", json!({"id": "mb/t1", "text": "hello"}));
    world.pass(2).await;

    // The main computer's entrance closes for reasons of its own, far
    // longer than the grace: the joined computer cannot get through.
    world.hub.entrance_closed();
    member.line.cut(true);
    world.pass(20).await;
    assert!(world.hub.is_connected(MEMBER), "it did not go anywhere");
    assert!(!said.is_finished(), "the call that is under way with it goes on");
    assert!(!world.hub.is_connected("air"), "and one that was out of reach stays that");
    // The entrance listens again: the grace starts now, for the one that was there.
    world.hub.entrance_decided(true);
    world.pass(timing.grace.as_secs() - 1).await;
    assert!(world.hub.is_connected(MEMBER) && !world.hub.is_connected("air"));
    member.line.cut(false);
    world.pass(30).await;
    assert_eq!(said.await.unwrap().unwrap()["ok"], true);
    assert_eq!(member.typed("t1"), ["hello"]);

    // A computer that does not come back when the entrance listens again
    // is out of reach when the grace is over, as always.
    world.hub.entrance_closed();
    member.line.cut(true);
    world.pass(20).await;
    world.hub.entrance_decided(true);
    world.pass(timing.grace.as_secs() - 1).await;
    assert!(world.hub.is_connected(MEMBER));
    world.pass(3).await;
    assert!(!world.hub.is_connected(MEMBER), "the grace did start, and it ran out");
    member.line.cut(false);
    world.pass(8).await;
    assert!(world.hub.is_connected(MEMBER));

    // An entrance that does not listen again for now: counted at once.
    world.hub.entrance_closed();
    member.line.cut(true);
    world.pass(20).await;
    assert!(world.hub.is_connected(MEMBER));
    world.hub.entrance_decided(false);
    world.pass(2).await;
    assert!(!world.hub.is_connected(MEMBER));
}

// ---- bounds, and whose name counts ----------------------------------------------

#[tokio::test(start_paused = true)]
async fn a_joined_computer_works_on_a_bounded_number_of_orders_at_once() {
    let world = joined().await;
    let member = world.member(MEMBER);
    let many = tenawa_link::MAX_AT_ONCE * 2 + 5;
    // One session each: calls to one session wait for each other anyway.
    let sessions: Vec<String> =
        (0..many).map(|index| member.agent(&format!("a{index}"), Some("idle"))).collect();
    member.slow.hold("terminal.send", Duration::from_secs(5));
    let computers = world.main.context.computers();
    let caller = cli();
    let calls = sessions.iter().map(|session| {
        let input = json!({"id": format!("mb/{session}"), "text": "x"});
        computers.run(MEMBER, &caller, "say", input)
    });
    let (answers, ()) = tokio::join!(futures_util::future::join_all(calls), world.pass(60));
    let failed: Vec<_> = answers.iter().filter_map(|answer| answer.as_ref().err()).collect();
    assert!(failed.is_empty(), "every one of them was done in the end: {failed:?}");
    assert_eq!(member.slow.most_at_once(), tenawa_link::MAX_AT_ONCE);
}

#[tokio::test(start_paused = true)]
async fn the_sessions_of_a_joined_computer_carry_the_name_the_main_computer_knows_it_by() {
    let mut world = World::new();
    // Joined as `mb`; its own service says another name for itself.
    world.join_as(MEMBER, "elsewhere");
    breathe().await;
    let member = world.member(MEMBER);
    let lives = member.agent("web", Some("idle"));
    let ended = member.agent("old", Some("idle"));
    member.engine.finish(&ended, 0);
    world.pass(1).await;

    let overview = world.main.call(&cli(), "overview", json!({})).await.unwrap();
    assert_eq!(hosts(&overview), [(MAIN.to_string(), true), (MEMBER.to_string(), true)]);
    assert_eq!(ids(&overview["sessions"]), [format!("mb/{lives}")]);
    assert_eq!(overview["sessions"][0]["host"], MEMBER, "{overview}");
    // A session that ended, too.
    let sessions = world.main.context.computers().sessions(tenawa_session::Audience::Inside, None).await;
    let of_member = sessions.iter().find(|computer| computer.host == MEMBER).unwrap();
    let exited = &of_member.sessions.as_ref().unwrap().exited;
    assert_eq!(exited.len(), 1, "{exited:?}");
    assert_eq!((exited[0].host.as_str(), exited[0].id.as_str()), (MEMBER, format!("mb/{ended}").as_str()));
    assert!(!serde_json::to_string(&overview).unwrap().contains("elsewhere"), "{overview}");
}

// ---- keeping watch (`my_turn` with `wait`) over the line --------------------------

/// `caller` calls `my_turn` with `input` on the main computer, and the test
/// goes on while the call is open.
fn watching(world: &World, caller: Caller, input: Value) -> tokio::task::JoinHandle<(ToolResult, Duration)> {
    let dispatcher = world.main.dispatcher.clone();
    tokio::spawn(async move {
        let started = tokio::time::Instant::now();
        let result = dispatcher.call(&caller, "my_turn", input).await;
        (result, started.elapsed())
    })
}

#[tokio::test(start_paused = true)]
async fn my_turn_wait_of_the_main_computer_ends_when_a_session_of_a_joined_computer_starts_to_wait_whatever_its_clock_says()
 {
    for ahead in [0, 3 * 3600, -3 * 3600] {
        let mut world = World::new();
        world.join_with_its_clock_ahead(MEMBER, ahead);
        breathe().await;
        assert!(world.hub.is_connected(MEMBER));
        let member = world.member(MEMBER);
        let there = member.agent("web", Some("working"));
        let here = world.main.agent("api", Some("working"));

        for caller in [viewer(), cli()] {
            let call = watching(&world, caller.clone(), json!({"wait": 40}));
            world.pass(5).await;
            assert!(!call.is_finished(), "{ahead}: nothing waits yet");
            member.state(&there, "blocked");
            world.pass(4).await;
            let (result, took) = call.await.unwrap();
            let result = result.unwrap();
            assert!(took < Duration::from_secs(30), "{ahead}: {took:?}, far before the 40 s");
            assert_eq!(ids(&result["woke"]), [format!("{MEMBER}/{there}")], "{ahead}");
            assert_eq!(ids(&result["waiting"]), [format!("{MEMBER}/{there}")]);
            assert_eq!(result["waiting"][0]["host"], MEMBER);

            // Told once: the same session does not end the next watch, whatever the clock of
            // its computer says; the one that stops at a question now does.
            let mark = result["mark"].as_str().unwrap().to_string();
            let call = watching(&world, caller.clone(), json!({"wait": 40, "after": mark}));
            world.pass(10).await;
            assert!(!call.is_finished(), "{ahead}: it was told");
            world.main.state(&here, "blocked");
            world.pass(4).await;
            let (again, _) = call.await.unwrap();
            assert_eq!(ids(&again.unwrap()["woke"]), [here.as_str()], "{ahead}");

            // And the other way round for the next round: both answered.
            member.state(&there, "working");
            world.main.state(&here, "working");
            world.pass(4).await;
        }
    }
}

#[tokio::test(start_paused = true)]
async fn my_turn_wait_goes_on_when_the_line_to_a_joined_computer_is_cut_and_says_so_in_hosts() {
    let world = joined().await;
    let member = world.member(MEMBER);
    let there = member.agent("web", Some("blocked"));
    let first = world.main.call(&viewer(), "my_turn", json!({"wait": 20})).await.unwrap();
    assert_eq!(ids(&first["woke"]), [format!("{MEMBER}/{there}")]);
    let mark = first["mark"].as_str().unwrap().to_string();

    let call = watching(&world, viewer(), json!({"wait": 25, "after": mark}));
    world.pass(4).await;
    member.line.cut(true);
    let (result, took) = call.await.unwrap();
    let result = result.expect("a computer out of reach is no failure of the watch");
    assert!(took >= Duration::from_secs(25), "{took:?}");
    assert_eq!(result["woke"], json!([]));
    assert_eq!(hosts(&result), [(MAIN.to_string(), true), (MEMBER.to_string(), false)]);
    assert_eq!(result["mark"], "m", "what cannot be asked is named by nothing");
}
