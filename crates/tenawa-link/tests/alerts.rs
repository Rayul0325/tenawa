#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
//! The alerts across computers (9.8): the main computer keeps them all, a
//! joined computer only passes on what its sessions do, keeps that while
//! it cannot reach the main one, and says what is true when it can again.

mod common;

use common::{ADDRESS, MAIN, MEMBER, World, app, breathe, cli, viewer};
use serde_json::json;
use std::sync::atomic::Ordering;
use tenawa_alerts::EXIT_GRACE_SECONDS;
use tenawa_core::ErrorCode;
use tenawa_engine::EngineExt;
use tenawa_store::{AlertKind, Mark, TargetKind};

/// How long a silent session is given before its exit is born.
const GRACE: u64 = EXIT_GRACE_SECONDS;

const ALL: [AlertKind; 4] = [AlertKind::NeedsYou, AlertKind::Error, AlertKind::Done, AlertKind::Exited];

async fn joined() -> World {
    let mut world = World::new();
    world.join(MEMBER);
    breathe().await;
    assert!(world.hub.is_connected(MEMBER));
    world
}

/// The ledger as `(host, id, kind)`.
fn told(world: &World) -> Vec<(String, String, AlertKind)> {
    world.main.ledger().into_iter().map(|alert| (alert.host, alert.id, alert.kind)).collect()
}

#[tokio::test(start_paused = true)]
async fn a_joined_computers_session_that_becomes_blocked_is_alerted_by_the_main_computer() {
    let world = joined().await;
    world.webhook(&ALL);
    let member = world.member(MEMBER);
    let here = world.main.agent("api", Some("working"));
    let there = member.agent("web", Some("working"));
    world.pass(1).await;
    assert!(world.main.ledger().is_empty());

    world.main.state(&here, "blocked");
    breathe().await;
    member.state(&there, "blocked");
    breathe().await;
    let ledger = world.main.ledger();
    assert_eq!(
        told(&world),
        [(MAIN.to_string(), here, AlertKind::NeedsYou), (MEMBER.to_string(), there, AlertKind::NeedsYou)]
    );
    assert_eq!(ledger.iter().map(|alert| alert.seq).collect::<Vec<_>>(), [1, 2], "one line of numbers");
    assert_eq!(ledger[1].name.as_deref(), Some("web"));
    assert!(!ledger[1].after_restart);
    assert_eq!(world.webhooks.seqs(), [vec![1], vec![2]], "sent by the main computer, at once");
    // The joined computer keeps no ledger and sends nothing itself.
    assert!(member.ledger().is_empty());
    // An outside connection reads both from the main computer's one ledger.
    let news = world.main.call(&viewer(), "whats_new", json!({})).await.unwrap();
    assert_eq!(news["alerts"].as_array().unwrap().len(), 2);
    assert_eq!(news["cursor"], 2);
}

/// What `whats_new` of the main computer shows `caller`: `(host, id, kind)`.
async fn news(world: &World, caller: &tenawa_tools::Caller) -> Vec<(String, String, String)> {
    let news = world.main.call(caller, "whats_new", json!({})).await.unwrap();
    let word = |alert: &serde_json::Value, key: &str| alert[key].as_str().unwrap().to_string();
    let alerts = news["alerts"].as_array().unwrap().iter();
    alerts.map(|alert| (word(alert, "host"), word(alert, "id"), word(alert, "kind"))).collect()
}

/// The first question of the built-in agent `codex`, and what follows it.
const TRUST: &str = "Folder access\n/work/example\n\nTrust this folder? Codex can read, edit, and run files here.\n\n› 1. Trust and continue\n  2. Back to Agent Command Center\n";
const PROMPT: &str = "OpenAI Codex\n/work/example\n\n› Ask Codex to do anything\n";

fn silent_agent(computer: &common::Computer, name: &str, screen: &str) -> String {
    let address = computer.engine.add_terminal(json!({
        "name": name, "cwd": format!("/work/{name}"),
        "foreground": {"name": "codex", "argv": ["codex"], "cwd": format!("/work/{name}"), "pid": 7}
    }));
    computer.engine.set_screen(&address, screen);
    address
}

#[tokio::test(start_paused = true)]
async fn a_first_question_told_by_the_screen_of_a_joined_computer_is_a_wait_and_never_an_exit() {
    let world = joined().await;
    world.webhook(&ALL);
    let member = world.member(MEMBER);
    let session = silent_agent(&member.computer, "api", PROMPT);
    world.pass(3).await;
    assert!(told(&world).is_empty());

    // A screen is no engine event: the question is found at the regular look
    // (every 30 s), and the alert is that late.
    member.engine.set_screen(&session, TRUST);
    world.pass(40).await;
    assert_eq!(told(&world), [(MEMBER.to_string(), session.clone(), AlertKind::NeedsYou)]);

    // The question is answered while nobody can be told, and the line is back later.
    member.line.cut(true);
    world.pass(5).await;
    member.engine.set_screen(&session, PROMPT);
    world.pass(70).await;
    member.line.cut(false);
    world.pass(120).await;
    assert!(world.hub.is_connected(MEMBER));
    assert_eq!(told(&world).len(), 1, "no exit: {:?}", told(&world));
    assert!(world.webhooks.seqs().iter().all(|sent| sent == &vec![1]));

    // What the joined computer remembers to say later never holds a wait the screen told.
    let carried = member.line.carried.lock().unwrap().clone();
    let pictures: Vec<_> = carried.iter().filter(|body| body["kind"] == "picture").collect();
    assert!(!pictures.is_empty());
    for picture in pictures {
        for entry in picture["sessions"].as_array().unwrap() {
            assert!(entry.get("was").is_none(), "{entry}");
        }
        assert_eq!(picture["ended"], json!([]));
    }
}

#[tokio::test(start_paused = true)]
async fn a_muted_session_leaves_no_done_and_no_exit_in_the_ledger_or_at_a_target_on_either_computer() {
    let world = joined().await;
    world.webhook(&ALL);
    let member = world.member(MEMBER);
    let here = world.main.agent("api", Some("working"));
    let there = member.agent("web", Some("working"));
    let ends_here = world.main.agent("short", Some("working"));
    let ends_there = member.agent("brief", Some("working"));
    world.pass(1).await;
    let far = |address: &str| format!("{MEMBER}/{address}");
    for id in [here.clone(), ends_here.clone(), far(&there), far(&ends_there)] {
        let muted = world.main.call(&cli(), "mute", json!({"id": id, "on": true})).await.unwrap();
        assert_eq!(muted["muted"], true, "{muted}");
    }
    assert_eq!(member.store.marked(Mark::Muted).unwrap().len(), 2, "a mark lives where its session does");

    // Each finishes a turn, and one on each computer ends while working:
    // nothing is entered, nothing is sent, and nobody is shown anything.
    world.main.state(&here, "done");
    member.state(&there, "done");
    world.pass(1).await;
    world.main.engine.finish(&ends_here, 1);
    member.engine.finish(&ends_there, 1);
    world.pass(60).await;
    assert!(world.main.ledger().is_empty(), "{:?}", told(&world));
    assert!(world.webhooks.seqs().is_empty());
    for caller in [cli(), viewer()] {
        assert!(news(&world, &caller).await.is_empty());
    }

    // Each needs an answer: entered and sent at once, as for any session.
    world.main.state(&here, "blocked");
    breathe().await;
    member.state(&there, "blocked");
    breathe().await;
    let needs = [
        (MAIN.to_string(), here.clone(), "needs_you".to_string()),
        (MEMBER.to_string(), there.clone(), "needs_you".to_string()),
    ];
    assert_eq!(news(&world, &viewer()).await, needs);
    assert_eq!(world.webhooks.seqs(), [vec![1], vec![2]]);

    // The mutes end while both work on. What they finish next is entered
    // and sent; nothing is made up for the muted time.
    for id in [here.clone(), far(&there)] {
        world.main.call(&cli(), "mute", json!({"id": id, "on": false})).await.unwrap();
    }
    world.main.state(&here, "working");
    member.state(&there, "working");
    world.pass(30).await;
    assert_eq!(world.main.ledger().len(), 2, "{:?}", told(&world));
    world.main.state(&here, "done");
    breathe().await;
    member.state(&there, "done");
    world.pass(30).await;
    let kinds: Vec<(String, AlertKind)> =
        told(&world).into_iter().map(|(host, _, kind)| (host, kind)).collect();
    assert_eq!(
        kinds[2..],
        [(MAIN.to_string(), AlertKind::Done), (MEMBER.to_string(), AlertKind::Done)],
        "{:?}",
        told(&world)
    );
    assert_eq!(world.webhooks.seqs(), [vec![1], vec![2], vec![3, 4]]);
}

#[tokio::test(start_paused = true)]
async fn a_session_muted_after_the_last_look_that_then_ends_leaves_no_exit_on_either_computer() {
    let world = joined().await;
    world.webhook(&ALL);
    let member = world.member(MEMBER);
    let here = world.main.agent("api", Some("working"));
    let there = member.agent("web", Some("working"));
    let loud = member.agent("loud", Some("working"));
    world.pass(1).await;
    // Muted through the tool (which makes no watcher look) and ended
    // right after: no list ever showed these sessions as muted.
    for id in [here.clone(), format!("{MEMBER}/{there}")] {
        world.main.call(&cli(), "mute", json!({"id": id, "on": true})).await.unwrap();
    }
    world.main.engine.finish(&here, 1);
    member.engine.finish(&there, 1);
    member.engine.finish(&loud, 1);
    world.pass(60).await;
    assert_eq!(told(&world), [(MEMBER.to_string(), loud, AlertKind::Exited)], "only the one not muted");
    assert_eq!(world.webhooks.seqs(), [vec![1]]);
    assert!(news(&world, &viewer()).await.iter().all(|(_, id, _)| *id != here && *id != there));
}

#[tokio::test(start_paused = true)]
async fn a_session_muted_and_ended_while_the_main_computer_is_out_of_reach_leaves_no_exit() {
    let world = joined().await;
    world.webhook(&ALL);
    let member = world.member(MEMBER);
    let there = member.agent("web", Some("working"));
    let loud = member.agent("loud", Some("working"));
    world.pass(1).await;
    member.line.cut(true);
    world.pass(1).await;
    member.store.set_mark(Mark::Muted, &there).unwrap();
    member.engine.finish(&there, 1);
    member.engine.finish(&loud, 1);
    world.pass(30).await;
    member.line.cut(false);
    world.pass(60).await;
    assert_eq!(told(&world), [(MEMBER.to_string(), loud, AlertKind::Exited)], "only the one not muted");
}

#[tokio::test(start_paused = true)]
async fn what_a_session_did_out_of_reach_before_it_was_muted_is_not_told_once_it_ended_muted() {
    let world = joined().await;
    world.webhook(&ALL);
    let member = world.member(MEMBER);
    let there = member.agent("web", Some("working"));
    world.pass(1).await;
    member.line.cut(true);
    world.pass(1).await;
    // Its status vanishes straight from working: an exit nobody can be
    // told about yet. Then it is muted, and ends muted.
    member.engine.set_status(&there, None);
    world.pass(5).await;
    member.store.set_mark(Mark::Muted, &there).unwrap();
    member.engine.finish(&there, 1);
    world.pass(30).await;
    member.line.cut(false);
    world.pass(60).await;
    assert!(world.main.ledger().is_empty(), "{:?}", told(&world));
    assert!(world.webhooks.seqs().is_empty());
}

#[tokio::test(start_paused = true)]
async fn a_hidden_session_of_a_joined_computer_is_never_alerted_about() {
    let world = joined().await;
    world.webhook(&ALL);
    let member = world.member(MEMBER);
    let secret = member.agent("secret", Some("working"));
    member.store.set_mark(Mark::Hidden, &secret).unwrap();
    world.pass(1).await;
    for state in ["blocked", "error", "done"] {
        member.state(&secret, state);
        world.pass(1).await;
    }
    member.engine.finish(&secret, 1);
    world.pass(30).await;
    assert!(world.main.ledger().is_empty(), "{:?}", world.main.ledger());
    assert!(world.webhooks.seqs().is_empty());
    // And nothing of its text ever crossed the line.
    let carried = serde_json::to_string(&*member.line.carried.lock().unwrap()).unwrap();
    assert!(!carried.contains("secret") && !carried.contains("blocked now"), "{carried}");
}

#[tokio::test(start_paused = true)]
async fn a_computer_out_of_reach_has_not_ended_its_sessions() {
    let world = joined().await;
    world.webhook(&ALL);
    let member = world.member(MEMBER);
    member.agent("busy", Some("working"));
    member.agent("waits", Some("blocked"));
    world.pass(1).await;
    assert_eq!(told(&world).len(), 1);

    member.line.cut(true);
    world.pass(1800).await;
    assert_eq!(told(&world).len(), 1, "no `exited`, and no reminder for a wait nobody can check");
    assert_eq!(world.webhooks.seqs(), [vec![1]]);
}

#[tokio::test(start_paused = true)]
async fn what_happened_while_the_line_was_down_is_said_by_the_rules_when_it_is_back() {
    let world = joined().await;
    world.webhook(&ALL);
    let member = world.member(MEMBER);
    let resolved = member.agent("resolved", Some("working"));
    let waits = member.agent("waits", Some("working"));
    let ends = member.agent("ends", Some("idle"));
    let finishes = member.agent("finishes", Some("working"));
    world.pass(1).await;
    assert!(world.main.ledger().is_empty());

    member.line.cut(true);
    world.pass(10).await;
    // While nobody can be told: one waits and is answered again, one
    // starts to wait and still does, one works and ends, one finishes.
    member.state(&resolved, "blocked");
    member.state(&waits, "blocked");
    member.state(&ends, "working");
    world.pass(5).await;
    member.state(&resolved, "working");
    member.engine.finish(&ends, 1);
    member.state(&finishes, "done");
    world.pass(60).await;
    assert!(world.main.ledger().is_empty(), "nothing can be sent while the line is down");
    assert!(world.webhooks.seqs().is_empty());

    member.line.cut(false);
    world.pass(8).await;
    let ledger = told(&world);
    assert!(ledger.contains(&(MEMBER.to_string(), waits.clone(), AlertKind::NeedsYou)), "{ledger:?}");
    assert!(ledger.contains(&(MEMBER.to_string(), ends.clone(), AlertKind::Exited)), "{ledger:?}");
    assert!(ledger.contains(&(MEMBER.to_string(), finishes.clone(), AlertKind::Done)), "{ledger:?}");
    assert_eq!(ledger.len(), 3, "nothing about the wait that was resolved meanwhile: {ledger:?}");
    assert!(!ledger.iter().any(|(_, id, _)| *id == resolved));
    // What still waits went out at once, by itself; the rest waits for its batch.
    let needs_you = world.main.ledger().into_iter().find(|alert| alert.kind == AlertKind::NeedsYou).unwrap();
    assert_eq!(world.webhooks.seqs(), [vec![needs_you.seq]]);
    world.pass(20).await;
    let sent = world.webhooks.seqs();
    assert_eq!(sent.len(), 2, "{sent:?}");
    assert_eq!(sent[1].len(), 2, "the exit and the done as one batch");
}

#[tokio::test(start_paused = true)]
async fn a_terminal_target_on_a_joined_computer_is_typed_into_by_that_computer() {
    let world = joined().await;
    let member = world.member(MEMBER);
    let boss = member.agent("boss", Some("idle"));
    let here = world.main.agent("api", Some("working"));
    world.pass(1).await;

    // Registered on the main computer, named by the joined computer's own caller.
    let added = member
        .call(&cli(), "alert_targets", json!({"action": "add", "kind": "terminal", "value": "boss"}))
        .await
        .unwrap();
    assert_eq!(added["created"], true);
    let targets = world.main.store.alert_targets().unwrap();
    assert_eq!(targets.len(), 1);
    assert_eq!((targets[0].kind, targets[0].value.as_str()), (TargetKind::Terminal, "mb/t1"));
    assert_eq!(targets[0].added_by, "mb:cli");
    assert!(member.store.alert_targets().unwrap().is_empty(), "nothing is kept on the joined computer");

    world.main.state(&here, "blocked");
    world.pass(1).await;
    let typed = member.typed(&boss);
    assert_eq!(typed.len(), 1, "typed through the joined computer's own engine");
    assert!(typed[0].contains("api"), "{}", typed[0]);
    assert!(world.main.engine.calls_of("terminal.send").is_empty());

    // Never forced into a director that waits for an answer itself.
    world.main.state(&here, "working");
    member.state(&boss, "blocked");
    world.pass(1).await;
    world.main.state(&here, "error");
    world.pass(1).await;
    assert_eq!(member.typed(&boss).len(), 1);
    assert_eq!(world.main.ledger().len(), 3, "the alert is in the ledger all the same");
}

#[tokio::test(start_paused = true)]
async fn on_a_joined_computer_the_alerts_and_their_targets_are_the_main_computers() {
    let world = joined().await;
    let member = world.member(MEMBER);
    let here = world.main.agent("api", Some("working"));
    world.pass(1).await;

    member
        .call(&cli(), "alert_targets", json!({"action": "add", "kind": "webhook", "value": ADDRESS}))
        .await
        .unwrap();
    let listed = member.call(&cli(), "alert_targets", json!({"action": "list"})).await.unwrap();
    assert_eq!(listed["targets"].as_array().unwrap().len(), 1);
    assert_eq!(world.main.store.alert_targets().unwrap().len(), 1);

    world.main.state(&here, "blocked");
    world.pass(1).await;
    assert_eq!(world.webhooks.seqs(), [vec![1]], "the target added from the joined computer is in force");
    let news = member.call(&cli(), "whats_new", json!({})).await.unwrap();
    assert_eq!(news["alerts"][0]["host"], MAIN);
    assert_eq!(news["cursor"], 1);
    // The main computer wrote who asked.
    let line = world.main.history().pop().unwrap();
    assert_eq!((line.caller.as_str(), line.tool.as_str()), ("mb:cli", "whats_new"));
}

#[tokio::test(start_paused = true)]
async fn a_session_is_hidden_on_the_computer_it_lives_on() {
    let world = joined().await;
    let member = world.member(MEMBER);
    let here = world.main.agent("api", Some("idle"));
    let there = member.agent("web", Some("idle"));

    // From the main computer: the mark goes into the joined computer's store.
    let hidden = world.hub.mark_on(MEMBER, &there, true).await.unwrap();
    assert_eq!(hidden, json!({"id": there, "host": MEMBER, "name": "web", "hidden": true, "changed": true}));
    assert!(member.store.marked(Mark::Hidden).unwrap().contains(&there));
    assert!(world.main.store.marked(Mark::Hidden).unwrap().is_empty());
    let outside = world.main.call(&viewer(), "overview", json!({})).await.unwrap();
    assert_eq!(common::ids(&outside["sessions"]), std::slice::from_ref(&here));
    assert_eq!(world.hub.mark_on(MEMBER, "web", false).await.unwrap()["changed"], true);
    assert!(member.store.marked(Mark::Hidden).unwrap().is_empty());

    // From the joined computer: into the main computer's store.
    let hidden = member.link.mark_elsewhere(MAIN, "api", true).await.unwrap();
    assert_eq!((&hidden["host"], &hidden["hidden"]), (&json!(MAIN), &json!(true)));
    assert!(world.main.store.marked(Mark::Hidden).unwrap().contains(&here));
    assert!(member.store.marked(Mark::Hidden).unwrap().is_empty());

    // A session nobody has, a computer that is not there.
    assert_eq!(world.hub.mark_on(MEMBER, "t99", true).await.unwrap_err().code, ErrorCode::NotFound);
    member.line.cut(true);
    world.pass(10).await;
    assert_eq!(world.hub.mark_on(MEMBER, &there, true).await.unwrap_err().code, ErrorCode::HostUnavailable);
    let error = member.link.mark_elsewhere(MAIN, "api", false).await.unwrap_err();
    assert_eq!(error.code, ErrorCode::MainUnreachable);
}

#[tokio::test(start_paused = true)]
async fn a_picture_that_did_not_get_through_is_sent_again_at_once_not_at_the_next_look() {
    let world = joined().await;
    world.webhook(&ALL);
    let member = world.member(MEMBER);
    let there = member.agent("web", Some("working"));
    world.pass(1).await;

    // The line is up, but the main computer fails to take this one picture.
    *member.line.fail_next.lock().unwrap() = Some("picture".to_string());
    member.state(&there, "blocked");
    world.pass(3).await;
    assert!(member.link.state().reachable, "the line never went down");
    assert_eq!(told(&world), [(MEMBER.to_string(), there, AlertKind::NeedsYou)], "within seconds");
    let pictures = member.line.kinds().iter().filter(|kind| *kind == "picture").count();
    assert!(pictures >= 3, "said again after the failure: {pictures}");
}

#[tokio::test(start_paused = true)]
async fn a_terminal_target_whose_session_is_hidden_on_its_computer_does_not_exist_for_a_connection() {
    let world = joined().await;
    let member = world.member(MEMBER);
    let boss = member.agent("boss", Some("idle"));
    world.main.agent("boss", Some("idle"));
    let add = json!({"action": "add", "kind": "terminal", "value": "mb/t1"});
    world.main.call(&cli(), "alert_targets", add).await.unwrap();
    let listed = |caller| {
        let main = &world.main;
        async move {
            let list = main.call(&caller, "alert_targets", json!({"action": "list"})).await.unwrap();
            list["targets"].as_array().unwrap().len()
        }
    };
    assert_eq!(listed(viewer()).await, 1);
    // Hidden where it lives; the main computer's session of the same address is not.
    member.store.set_mark(Mark::Hidden, &boss).unwrap();
    assert_eq!(listed(viewer()).await, 0, "hidden on its own computer, gone for a connection");
    assert_eq!(listed(cli()).await, 1);
    member.store.clear_mark(Mark::Hidden, &boss).unwrap();
    world.main.store.set_mark(Mark::Hidden, "t1").unwrap();
    assert_eq!(listed(viewer()).await, 1, "the other computer's session of that address is not the target");
}

#[tokio::test(start_paused = true)]
async fn a_session_hidden_after_it_was_alerted_about_is_not_shown_while_its_computer_cannot_be_asked() {
    let world = joined().await;
    world.webhook(&ALL);
    let member = world.member(MEMBER);
    let there = member.agent("web", Some("working"));
    world.pass(1).await;
    // An alert about it is in the ledger and a call to it in the history,
    // both from before anybody hid it.
    member.state(&there, "blocked");
    world.pass(1).await;
    world.main.call(&viewer(), "look", json!({"id": "mb/t1"})).await.unwrap();
    let of_member = |caller| {
        let main = &world.main;
        async move {
            let news = main.call(&caller, "whats_new", json!({})).await.unwrap();
            let history = main.call(&caller, "history", json!({})).await.unwrap();
            let about = |lines: &serde_json::Value| {
                lines.as_array().unwrap().iter().filter(|line| line["host"] == MEMBER).count()
            };
            (about(&news["alerts"]), about(&history["entries"]))
        }
    };
    assert_eq!(of_member(viewer()).await, (1, 1));

    // Hidden on its own computer, and the line goes down before the main
    // computer asked again: the mark never arrived.
    member.store.set_mark(Mark::Hidden, &there).unwrap();
    member.line.cut(true);
    world.pass(10).await;
    assert_eq!(of_member(viewer()).await, (0, 0), "nothing of a computer that cannot be asked");
    assert_eq!(of_member(cli()).await, (1, 1), "an inside caller reads everything");

    // Back in reach, still hidden: said so now.
    member.line.cut(false);
    world.pass(8).await;
    assert_eq!(of_member(viewer()).await, (0, 0));
    // Not hidden any more: there again.
    member.store.clear_mark(Mark::Hidden, &there).unwrap();
    assert_eq!(of_member(viewer()).await, (1, 1));
    // None of this changed what was sent to the targets.
    assert_eq!(world.webhooks.seqs(), [vec![1]]);
}

#[tokio::test(start_paused = true)]
async fn an_end_that_was_said_twice_because_its_answer_was_lost_is_alerted_once() {
    let world = joined().await;
    world.webhook(&ALL);
    let member = world.member(MEMBER);
    let ends = member.agent("ends", Some("working"));
    world.pass(1).await;
    assert!(world.main.ledger().is_empty());

    // The main computer takes the picture that says the end; its answer
    // never arrives, so the joined computer says the same once more.
    *member.line.lose_next.lock().unwrap() = Some("picture".to_string());
    member.engine.finish(&ends, 1);
    world.pass(60).await;
    let said_the_end = {
        let carried = member.line.carried.lock().unwrap();
        carried.iter().filter(|body| body["ended"].as_array().is_some_and(|ended| !ended.is_empty())).count()
    };
    assert!(said_the_end >= 2, "the end was said again: {said_the_end}");
    assert_eq!(told(&world), [(MEMBER.to_string(), ends, AlertKind::Exited)], "and alerted once");
}

#[tokio::test(start_paused = true)]
async fn an_alert_of_a_computer_that_was_out_of_reach_comes_to_a_connection_once_it_can_be_asked_again() {
    let world = joined().await;
    world.webhook(&ALL);
    let member = world.member(MEMBER);
    let there = member.agent("web", Some("working"));
    world.pass(1).await;
    member.state(&there, "blocked");
    world.pass(1).await;
    assert_eq!(told(&world), [(MEMBER.to_string(), there.clone(), AlertKind::NeedsYou)]);
    assert_eq!(world.webhooks.seqs(), [vec![1]], "the webhook got it");
    // An outside connection, as the service admits it.
    let new = tenawa_store::NewConnection::Key { name: "bot".to_string(), level: tenawa_core::Level::View };
    let (made, _) = world.main.store.create_connection(new, world.main.context.now()).unwrap();
    let bot = tenawa_tools::Caller::connection("bot", tenawa_core::Level::View).with_connection_id(made.id);
    world.main.call(&bot, "look", json!({"id": "mb/t1"})).await.unwrap();
    let news = |caller: &tenawa_tools::Caller, cursor: u64| {
        let (main, caller) = (&world.main, caller.clone());
        async move {
            let answer = main.call(&caller, "whats_new", json!({"cursor": cursor})).await.unwrap();
            let alerts = answer["alerts"].as_array().unwrap().clone();
            let seqs: Vec<u64> = alerts.iter().map(|alert| alert["seq"].as_u64().unwrap()).collect();
            (seqs, answer["cursor"].as_u64().unwrap())
        }
    };
    let lines_of_member = |caller: &tenawa_tools::Caller| {
        let (main, caller) = (&world.main, caller.clone());
        async move {
            let history = main.call(&caller, "history", json!({})).await.unwrap();
            history["entries"].as_array().unwrap().iter().filter(|line| line["host"] == MEMBER).count()
        }
    };
    assert_eq!(lines_of_member(&bot).await, 1);

    // The line goes down: nobody can ask the joined computer what is hidden.
    member.line.cut(true);
    world.pass(10).await;
    assert_eq!(news(&bot, 0).await, (vec![], 1), "not shown now; the cursor moves on");
    assert_eq!(lines_of_member(&bot).await, 0, "nor its lines of the history");
    assert_eq!(news(&cli(), 0).await, (vec![1], 1), "an inside caller reads it all along");
    assert_eq!(lines_of_member(&cli()).await, 1);

    // Back in reach, still waiting, never hidden: the connection learns of
    // it with its next question, once.
    member.line.cut(false);
    world.pass(8).await;
    assert_eq!(news(&bot, 1).await, (vec![1], 1));
    assert_eq!(news(&bot, 1).await, (vec![], 1));
    assert_eq!(lines_of_member(&bot).await, 1, "and the history has its lines again");
    assert_eq!(world.webhooks.seqs(), [vec![1]], "nothing of this changed what was sent");
}

// ---- a hidden session of a joined computer reaches no alert, by any road ----------

#[tokio::test(start_paused = true)]
async fn a_session_hidden_while_its_computer_was_out_of_reach_never_reaches_an_alert_target() {
    // Out of reach, and the same steps in reach.
    for cut in [true, false] {
        let world = joined().await;
        world.webhook(&ALL);
        let member = world.member(MEMBER);
        let secret = member.agent("secretproject", Some("working"));
        world.pass(2).await;
        assert!(world.main.ledger().is_empty());

        member.line.cut(cut);
        world.pass(10).await;
        member.store.set_mark(Mark::Hidden, &secret).unwrap();
        world.pass(300).await;
        member.engine.finish(&secret, 1);
        world.pass(60).await;
        member.line.cut(false);
        world.pass(120).await;
        assert!(world.hub.is_connected(MEMBER));
        assert!(world.main.ledger().is_empty(), "cut {cut}: {:?}", world.main.ledger());
        assert!(world.webhooks.seqs().is_empty(), "cut {cut}: nothing was sent");
    }
}

#[tokio::test(start_paused = true)]
async fn a_session_hidden_while_its_computer_was_out_of_reach_and_still_alive_alerts_nothing() {
    let world = joined().await;
    world.webhook(&ALL);
    let member = world.member(MEMBER);
    let secret = member.agent("secretproject", Some("working"));
    world.pass(2).await;

    member.line.cut(true);
    world.pass(10).await;
    member.store.set_mark(Mark::Hidden, &secret).unwrap();
    // It even starts to wait for an answer while nobody can be told.
    member.state(&secret, "blocked");
    world.pass(300).await;
    member.line.cut(false);
    world.pass(1800).await;
    assert!(world.hub.is_connected(MEMBER));
    assert!(world.main.ledger().is_empty(), "{:?}", world.main.ledger());
    assert!(world.webhooks.seqs().is_empty());
    // It ends, still hidden: nothing either.
    member.engine.finish(&secret, 1);
    world.pass(120).await;
    assert!(world.main.ledger().is_empty(), "{:?}", world.main.ledger());
}

#[tokio::test(start_paused = true)]
async fn a_session_that_is_hidden_and_ends_between_two_looks_is_not_said_to_have_ended() {
    let world = joined().await;
    world.webhook(&ALL);
    let member = world.member(MEMBER);
    let secret = member.agent("secretproject", Some("working"));
    let open = member.agent("open", Some("working"));
    world.pass(2).await;
    // Hidden and ended in one moment: no look ever saw it hidden.
    member.store.set_mark(Mark::Hidden, &secret).unwrap();
    member.engine.finish(&secret, 1);
    member.engine.finish(&open, 1);
    world.pass(120).await;
    // The one that was never hidden is said, the other is not.
    assert_eq!(told(&world), [(MEMBER.to_string(), open, AlertKind::Exited)]);
    let carried = serde_json::to_string(&*member.line.carried.lock().unwrap()).unwrap();
    assert_eq!(carried.matches("\"ended\":[{").count(), 1, "one end was said, once: {carried}");
}

// ---- what a computer that is not there any more left behind --------------------------

/// An outside connection of the main computer, as the service admits it.
fn outside(world: &World, name: &str) -> tenawa_tools::Caller {
    let new = tenawa_store::NewConnection::Key { name: name.to_string(), level: tenawa_core::Level::View };
    let (made, _) = world.main.store.create_connection(new, world.main.context.now()).unwrap();
    tenawa_tools::Caller::connection(name, tenawa_core::Level::View).with_connection_id(made.id)
}

/// What `caller` is shown of the main computer's ledger and history: the
/// seqs after `cursor`, and how many history lines name the computer `mb`.
async fn shown(world: &World, caller: &tenawa_tools::Caller, cursor: u64) -> (Vec<u64>, usize) {
    let news = world.main.call(caller, "whats_new", json!({"cursor": cursor})).await.unwrap();
    let seqs = news["alerts"].as_array().unwrap().iter().map(|alert| alert["seq"].as_u64().unwrap());
    let history = world.main.call(caller, "history", json!({})).await.unwrap();
    let lines = history["entries"].as_array().unwrap().iter().filter(|line| line["host"] == MEMBER);
    (seqs.collect(), lines.count())
}

/// Remove the joined computer the way `connections revoke` does.
fn revoke(world: &World) {
    assert!(world.main.store.revoke_connection(&world.member(MEMBER).connection).unwrap());
    world.hub.removed(MEMBER);
}

#[tokio::test(start_paused = true)]
async fn what_a_removed_computer_left_behind_is_never_shown_to_a_connection() {
    let world = joined().await;
    world.webhook(&ALL);
    let member = world.member(MEMBER);
    let there = member.agent("web", Some("working"));
    world.pass(1).await;
    member.state(&there, "blocked");
    world.pass(1).await;
    let bot = outside(&world, "bot");
    world.main.call(&bot, "look", json!({"id": "mb/t1"})).await.unwrap();
    // A call of the owner that does something and names a computer but no
    // session (a call that only reads would not be shown to a connection).
    let args = json!({"host": MEMBER, "function": "terminal.list", "args": {}});
    world.main.call(&cli(), "engine_call", args).await.unwrap();
    assert_eq!(shown(&world, &bot, 0).await, (vec![1], 2));

    // Hidden, in reach: gone for the connection.
    member.store.set_mark(Mark::Hidden, &there).unwrap();
    assert_eq!(shown(&world, &bot, 0).await, (vec![], 1), "the line that names no session stays");
    // The computer is removed. Nobody can ask it any more: nothing of it
    // comes back, with or without a session in the line.
    revoke(&world);
    assert_eq!(shown(&world, &bot, 0).await, (vec![], 0));
    // An inside caller reads everything, as before.
    assert_eq!(shown(&world, &cli(), 0).await, (vec![1], 2));
}

#[tokio::test(start_paused = true)]
async fn what_was_remembered_of_a_computer_is_dropped_when_it_is_removed() {
    let world = joined().await;
    let member = world.member(MEMBER);
    let there = member.agent("web", Some("working"));
    world.pass(1).await;
    member.state(&there, "blocked");
    world.pass(1).await;
    let bot = outside(&world, "bot");
    // Remembered while the computer could not be asked ...
    member.line.cut(true);
    world.pass(10).await;
    assert_eq!(shown(&world, &bot, 0).await.0, Vec::<u64>::new());
    assert_eq!(world.main.context.withheld().count(&bot), 1);
    // ... then hidden over there, and the computer is removed.
    member.store.set_mark(Mark::Hidden, &there).unwrap();
    revoke(&world);
    assert_eq!(world.main.context.withheld().count(&bot), 0, "dropped with the computer");
    for cursor in [1, 0] {
        assert_eq!(shown(&world, &bot, cursor).await, (vec![], 0), "cursor {cursor}");
    }
    assert_eq!(shown(&world, &cli(), 0).await.0, [1]);
}

#[tokio::test(start_paused = true)]
async fn a_computer_that_takes_a_removed_computers_name_does_not_bring_its_entries_back() {
    let mut world = joined().await;
    let there = world.member(MEMBER).agent("web", Some("working"));
    world.pass(1).await;
    world.member(MEMBER).state(&there, "blocked");
    world.pass(1).await;
    let bot = outside(&world, "bot");
    world.main.call(&bot, "look", json!({"id": "mb/t1"})).await.unwrap();
    world.member(MEMBER).line.cut(true);
    world.pass(10).await;
    assert_eq!(shown(&world, &bot, 0).await, (vec![], 0));
    world.member(MEMBER).store.set_mark(Mark::Hidden, &there).unwrap();
    revoke(&world);
    world.pass(5).await;

    // Another computer joins under the name. It knows nothing of the old
    // one's sessions, and its marks say nothing about the old one's entries.
    world.clock_forward(60);
    world.join(MEMBER);
    world.pass(8).await;
    assert!(world.hub.is_connected(MEMBER));
    assert_eq!(shown(&world, &bot, 0).await, (vec![], 0), "not judged by the new computer's marks");
    assert_eq!(shown(&world, &cli(), 0).await, (vec![1], 1), "an inside caller reads everything");

    // What the new computer does is the new computer's: shown.
    let fresh = world.member(MEMBER).agent("fresh", Some("working"));
    world.pass(1).await;
    world.member(MEMBER).state(&fresh, "blocked");
    world.pass(1).await;
    world.main.call(&bot, "look", json!({"id": "mb/t1"})).await.unwrap();
    assert_eq!(shown(&world, &bot, 0).await, (vec![2], 1));

    // The main computer's service starts anew: what was written down holds.
    world.member(MEMBER).line.cut(true);
    world.restart_main().await;
    world.member(MEMBER).line.cut(false);
    world.pass(8).await;
    assert!(world.hub.is_connected(MEMBER));
    // (What still waits is alerted again after a restart: that is seq 3.)
    assert_eq!(shown(&world, &bot, 0).await, (vec![2, 3], 1), "the removed computer's stay out");
    assert_eq!(shown(&world, &cli(), 0).await.0, [1, 2, 3]);
}

// ---- the regular look, whatever else there is to do ---------------------------------

/// Whether the ledger says anything about the session `id` of `host`.
fn said_of(world: &World, host: &str, id: &str) -> Vec<AlertKind> {
    let about = world.main.ledger().into_iter().filter(|alert| alert.host == host && alert.id == id);
    about.map(|alert| alert.kind).collect()
}

#[tokio::test(start_paused = true)]
async fn reports_of_joined_computers_do_not_keep_the_main_computer_from_its_regular_look() {
    let world = joined().await;
    world.webhook(&ALL);
    let member = world.member(MEMBER);
    let busy = member.agent("busy", Some("working"));
    let secret = world.main.agent("secretproject", Some("working"));
    world.pass(2).await;
    // Hidden some other way than by the hide operation: only the regular
    // look finds that out.
    world.main.store.set_mark(Mark::Hidden, &secret).unwrap();
    // Ten minutes in which the joined computer says something every 7 s.
    for round in 0..86 {
        member.state(&busy, if round % 2 == 0 { "idle" } else { "working" });
        world.pass(7).await;
    }
    // It ends, and its mark is forgotten in the same moment by another job.
    world.main.engine.finish(&secret, 1);
    world.main.store.clear_mark(Mark::Hidden, &secret).unwrap();
    world.pass(60).await;
    assert_eq!(said_of(&world, MAIN, &secret), [], "{:?}", world.main.ledger());
}

#[tokio::test(start_paused = true)]
async fn engine_events_that_do_not_matter_do_not_keep_a_computer_from_its_regular_look() {
    // No joined computer at all.
    let world = World::new();
    world.webhook(&ALL);
    let secret = world.main.agent("secretproject", Some("working"));
    world.pass(2).await;
    world.main.store.set_mark(Mark::Hidden, &secret).unwrap();
    // Its window is resized every few seconds, for two minutes.
    for round in 0..40 {
        world.main.engine.emit("size", Some(&secret), json!({"cols": 80 + round, "rows": 24}));
        world.pass(3).await;
    }
    world.main.engine.finish(&secret, 1);
    world.main.store.clear_mark(Mark::Hidden, &secret).unwrap();
    world.pass(60).await;
    assert!(world.main.ledger().is_empty(), "{:?}", world.main.ledger());
}

// ---- hiding takes effect at the moment of hiding ---------------------------------------

#[tokio::test(start_paused = true)]
async fn a_session_hidden_and_ended_in_the_same_moment_reaches_no_alert_on_either_computer() {
    let world = joined().await;
    world.webhook(&ALL);
    let member = world.member(MEMBER);
    let own = world.main.agent("secretproject", Some("working"));
    let far = member.agent("secretproject", Some("working"));
    world.pass(2).await;

    // Each is hidden by the hide operation where it lives, ends, and has its
    // mark forgotten by another job of its service before any look.
    for (computer, session) in [(&world.main, &own), (&member.computer, &far)] {
        let hidden = tenawa_link::set_hidden(computer.context.this_computer(), session, true).await;
        assert_eq!(hidden.unwrap()["changed"], true);
        computer.engine.finish(session, 1);
        computer.store.clear_mark(Mark::Hidden, session).unwrap();
    }
    world.pass(120).await;
    assert!(world.main.ledger().is_empty(), "{:?}", world.main.ledger());
    assert!(world.webhooks.seqs().is_empty());
}

#[tokio::test(start_paused = true)]
async fn a_session_hidden_on_a_joined_computer_is_not_found_waiting_by_a_main_service_that_starts_anew() {
    let mut world = joined().await;
    world.webhook(&ALL);
    let waits = world.member(MEMBER).agent("waits", Some("blocked"));
    world.pass(2).await;
    assert_eq!(said_of(&world, MEMBER, &waits), [AlertKind::NeedsYou]);

    // Hidden from the main computer's side; the joined computer looks at
    // once and says so, long before its next regular look.
    world.hub.mark_on(MEMBER, &waits, true).await.unwrap();
    world.pass(1).await;
    // The main computer's service starts anew a moment later.
    world.member(MEMBER).line.cut(true);
    world.restart_main().await;
    world.pass(2).await;
    world.member(MEMBER).line.cut(false);
    world.pass(8).await;
    assert!(world.hub.is_connected(MEMBER));
    assert_eq!(said_of(&world, MEMBER, &waits), [AlertKind::NeedsYou], "nothing found after the restart");
    assert_eq!(world.webhooks.seqs(), [vec![1]]);
}

#[tokio::test(start_paused = true)]
async fn a_session_that_is_shown_again_is_watched_again_at_once() {
    let world = joined().await;
    world.webhook(&ALL);
    let member = world.member(MEMBER);
    let own = world.main.agent("own", Some("working"));
    let far = member.agent("far", Some("working"));
    world.pass(2).await;
    for (computer, session) in [(&world.main, &own), (&member.computer, &far)] {
        tenawa_link::set_hidden(computer.context.this_computer(), session, true).await.unwrap();
    }
    world.pass(1).await;
    // Both start to wait while hidden: nothing.
    world.main.state(&own, "blocked");
    member.state(&far, "blocked");
    world.pass(3).await;
    assert!(world.main.ledger().is_empty(), "{:?}", world.main.ledger());

    // Shown again: each is alerted within the second, not at the next
    // regular look half a minute later.
    for (computer, session) in [(&world.main, &own), (&member.computer, &far)] {
        tenawa_link::set_hidden(computer.context.this_computer(), session, false).await.unwrap();
    }
    world.pass(1).await;
    assert_eq!(said_of(&world, MAIN, &own), [AlertKind::NeedsYou]);
    assert_eq!(said_of(&world, MEMBER, &far), [AlertKind::NeedsYou]);
}

// ---- what already waited to be said when a session was hidden is not said either -------

#[tokio::test(start_paused = true)]
async fn an_exit_that_waits_in_the_batch_is_withdrawn_when_its_session_is_hidden_and_ends() {
    let world = World::new();
    world.webhook(&ALL);
    let secret = world.main.agent("secretproject", Some("working"));
    world.pass(3).await;
    assert!(world.main.ledger().is_empty());
    // It stops reporting while alive: an `exited` alert is born, to go out with the batch.
    world.main.engine.set_status(&secret, None);
    world.pass(GRACE + 4).await;
    let born: Vec<AlertKind> = world.main.ledger().iter().map(|alert| alert.kind).collect();
    assert_eq!(born, [AlertKind::Exited], "born before it was hidden");
    assert!(world.webhooks.seqs().is_empty(), "the batch has not gone out yet");
    // Hidden, and ended while hidden, before the batch goes out.
    world.main.store.set_mark(Mark::Hidden, &secret).unwrap();
    world.pass(4).await;
    world.main.engine.finish(&secret, 1);
    world.pass(120).await;
    assert!(world.webhooks.seqs().is_empty(), "sent: {:?}", world.webhooks.seqs());
}

#[tokio::test(start_paused = true)]
async fn a_session_that_fell_silent_out_of_reach_and_was_then_hidden_and_ended_is_never_said() {
    let world = joined().await;
    world.webhook(&ALL);
    let member = world.member(MEMBER);
    let secret = member.agent("secretproject", Some("working"));
    world.pass(2).await;
    member.line.cut(true);
    world.pass(10).await;
    member.engine.set_status(&secret, None);
    world.pass(40).await;
    member.store.set_mark(Mark::Hidden, &secret).unwrap();
    world.pass(40).await;
    member.engine.finish(&secret, 1);
    world.pass(40).await;
    member.line.cut(false);
    world.pass(120).await;
    assert!(world.hub.is_connected(MEMBER));
    assert!(world.main.ledger().is_empty(), "{:?}", world.main.ledger());
    assert!(world.webhooks.seqs().is_empty());
}

/// A joined computer's session works, stops reporting while alive (the main
/// computer bears an `exited` alert that waits for its batch), and is then
/// hidden where it lives and ends hidden. `between`: what happens between
/// the hiding and the end.
async fn exit_waits_on_the_main_computer_then_hidden_and_ended(world: &World, seen_hidden: bool) {
    let member = world.member(MEMBER);
    let secret = member.agent("secretproject", Some("working"));
    world.pass(2).await;
    member.engine.set_status(&secret, None);
    world.pass(GRACE + 3).await;
    assert_eq!(said_of(world, MEMBER, &secret), [AlertKind::Exited], "born while it could be seen");
    assert!(world.webhooks.seqs().is_empty(), "the batch has not gone out yet");
    let hidden = tenawa_link::set_hidden(member.context.this_computer(), &secret, true).await;
    assert_eq!(hidden.unwrap()["changed"], true);
    if seen_hidden {
        // The joined computer looks, and the main one hears that it is hidden.
        world.pass(3).await;
    }
    member.engine.finish(&secret, 1);
    member.store.clear_mark(Mark::Hidden, &secret).unwrap();
}

#[tokio::test(start_paused = true)]
async fn an_exit_that_waits_on_the_main_computer_is_withdrawn_when_the_joined_computer_says_it_is_hidden() {
    let world = joined().await;
    world.webhook(&ALL);
    exit_waits_on_the_main_computer_then_hidden_and_ended(&world, true).await;
    world.pass(120).await;
    assert!(world.webhooks.seqs().is_empty(), "sent: {:?}", world.webhooks.seqs());
}

#[tokio::test(start_paused = true)]
async fn an_exit_that_waits_on_the_main_computer_is_withdrawn_when_its_session_ends_hidden_unseen() {
    let world = joined().await;
    world.webhook(&ALL);
    // Hidden and ended in one moment: the main computer never saw it hidden.
    exit_waits_on_the_main_computer_then_hidden_and_ended(&world, false).await;
    world.pass(120).await;
    assert!(world.webhooks.seqs().is_empty(), "sent: {:?}", world.webhooks.seqs());
    // Its computer never said that it ended, in any way.
    let carried = world.member(MEMBER).line.carried.lock().unwrap().clone();
    let said: Vec<_> = carried.iter().filter(|body| body["kind"] == "picture").collect();
    assert!(said.iter().all(|body| body["ended"] == json!([]) && body["ended_shown"] == json!([])));
}

#[tokio::test(start_paused = true)]
async fn an_exit_that_waits_on_the_main_computer_goes_out_when_its_session_then_ends_unhidden() {
    let world = joined().await;
    world.webhook(&ALL);
    let member = world.member(MEMBER);
    let open = member.agent("open", Some("working"));
    world.pass(2).await;
    member.engine.set_status(&open, None);
    world.pass(GRACE + 3).await;
    assert_eq!(said_of(&world, MEMBER, &open), [AlertKind::Exited]);
    assert!(world.webhooks.seqs().is_empty(), "the batch has not gone out yet");
    // It ends before the batch goes out, never hidden: its computer says
    // so, and the exit that waited is still said.
    member.engine.finish(&open, 1);
    world.pass(120).await;
    assert_eq!(world.webhooks.seqs(), [vec![1]]);
}

#[tokio::test(start_paused = true)]
async fn a_joined_computer_whose_service_started_anew_vouches_for_nothing_that_ended_before() {
    let mut world = joined().await;
    world.webhook(&ALL);
    let open = world.member(MEMBER).agent("open", Some("working"));
    world.pass(2).await;
    world.member(MEMBER).engine.set_status(&open, None);
    world.pass(GRACE + 3).await;
    assert_eq!(said_of(&world, MEMBER, &open), [AlertKind::Exited]);
    // The line goes down before the batch goes out, the session ends, and
    // the joined computer's service is put together anew: its new link
    // never saw the session, so it cannot say how it ended.
    world.member(MEMBER).line.cut(true);
    world.pass(30).await;
    world.member(MEMBER).engine.finish(&open, 1);
    world.restart_member(MEMBER).await;
    world.pass(5).await;
    world.member(MEMBER).line.cut(false);
    world.pass(120).await;
    assert!(world.hub.is_connected(MEMBER));
    assert!(world.webhooks.seqs().is_empty(), "sent: {:?}", world.webhooks.seqs());
}

#[tokio::test(start_paused = true)]
async fn an_exit_held_back_for_a_computer_out_of_reach_is_withdrawn_when_its_session_ended_hidden_meanwhile()
{
    let world = joined().await;
    world.webhook(&ALL);
    let member = world.member(MEMBER);
    let secret = member.agent("secretproject", Some("working"));
    let open = member.agent("open", Some("working"));
    world.pass(2).await;
    member.engine.set_status(&secret, None);
    member.engine.set_status(&open, None);
    world.pass(GRACE + 3).await;
    assert_eq!(told(&world).len(), 2, "two exits wait for their batch");
    // The line goes down before the batch goes out: nobody can tell whether
    // the two are still silent, so their alerts are held back.
    member.line.cut(true);
    world.pass(60).await;
    assert!(world.webhooks.seqs().is_empty(), "held back");
    // One of them is hidden and ends hidden while nobody can be told.
    tenawa_link::set_hidden(member.context.this_computer(), &secret, true).await.unwrap();
    world.pass(5).await;
    member.engine.finish(&secret, 1);
    world.pass(30).await;
    member.line.cut(false);
    world.pass(120).await;
    assert!(world.hub.is_connected(MEMBER));
    // The exit of the one that was never hidden goes out; the other never does.
    let exit_of = |id: &str| {
        let ledger = world.main.ledger();
        ledger.iter().find(|alert| alert.id == id).map(|alert| alert.seq).unwrap()
    };
    assert_eq!(world.webhooks.seqs(), [vec![exit_of(&open)]]);
    assert_ne!(exit_of(&secret), exit_of(&open));
}

#[tokio::test(start_paused = true)]
async fn what_a_session_was_before_it_was_hidden_never_crosses_the_line() {
    let world = joined().await;
    world.webhook(&ALL);
    let member = world.member(MEMBER);
    member.line.cut(true);
    world.pass(10).await;
    // It works, falls silent and is hidden, all while nobody can be told:
    // the joined computer kept what it was, to say the exit later.
    let secret = member.agent("secretproject", Some("working"));
    world.pass(5).await;
    member.engine.set_status(&secret, None);
    world.pass(40).await;
    member.store.set_mark(Mark::Hidden, &secret).unwrap();
    world.pass(40).await;
    // The line is back while it is still alive and hidden.
    member.line.cut(false);
    world.pass(120).await;
    assert!(world.hub.is_connected(MEMBER));
    assert!(world.main.ledger().is_empty(), "{:?}", world.main.ledger());
    let carried = serde_json::to_string(&*member.line.carried.lock().unwrap()).unwrap();
    assert!(carried.contains("\"picture\""), "pictures were carried: {carried}");
    assert!(!carried.contains("secretproject") && !carried.contains("working now"), "{carried}");
}

#[tokio::test(start_paused = true)]
async fn a_session_that_fell_silent_out_of_reach_and_was_hidden_and_ended_in_one_moment_is_never_said() {
    let world = joined().await;
    world.webhook(&ALL);
    let member = world.member(MEMBER);
    let secret = member.agent("secretproject", Some("working"));
    world.pass(2).await;
    member.line.cut(true);
    world.pass(10).await;
    member.engine.set_status(&secret, None);
    world.pass(40).await;
    // Hidden by the hide operation, ended, and its mark forgotten by another
    // job, all before the joined computer looked: no look saw it hidden.
    tenawa_link::set_hidden(member.context.this_computer(), &secret, true).await.unwrap();
    member.engine.finish(&secret, 1);
    member.store.clear_mark(Mark::Hidden, &secret).unwrap();
    world.pass(40).await;
    member.line.cut(false);
    world.pass(120).await;
    assert!(world.hub.is_connected(MEMBER));
    assert!(world.main.ledger().is_empty(), "{:?}", world.main.ledger());
    assert!(world.webhooks.seqs().is_empty());
}

#[tokio::test(start_paused = true)]
async fn an_exit_that_waits_in_the_batch_is_withdrawn_the_moment_its_session_is_hidden() {
    let world = World::new();
    world.webhook(&ALL);
    let secret = world.main.agent("secretproject", Some("working"));
    world.pass(3).await;
    world.main.engine.set_status(&secret, None);
    world.pass(GRACE + 4).await;
    assert_eq!(said_of(&world, MAIN, &secret), [AlertKind::Exited], "born while it could be seen");
    // Hidden by the hide operation: looked at at once. Then it ends, and
    // another job of the service forgets its mark before the next look, so
    // that nobody can tell any more that it ended hidden.
    tenawa_link::set_hidden(world.main.context.this_computer(), &secret, true).await.unwrap();
    world.pass(3).await;
    world.main.engine.finish(&secret, 1);
    world.main.store.clear_mark(Mark::Hidden, &secret).unwrap();
    world.pass(120).await;
    assert!(world.webhooks.seqs().is_empty(), "sent: {:?}", world.webhooks.seqs());
}

// ---- what was recorded about a session that ended hidden ---------------------------------

#[tokio::test(start_paused = true)]
async fn an_alert_born_before_its_session_was_hidden_is_shown_to_no_outside_caller_once_it_ended_hidden() {
    let world = World::new();
    world.webhook(&ALL);
    let bot = outside(&world, "bot");
    let secret = world.main.agent("secretproject", Some("working"));
    world.pass(3).await;
    world.main.engine.set_status(&secret, None);
    world.pass(GRACE + 4).await;
    assert_eq!(said_of(&world, MAIN, &secret), [AlertKind::Exited], "born while it could be seen");
    let news = |caller: &tenawa_tools::Caller, cursor: Option<u64>| {
        let (main, caller) = (&world.main, caller.clone());
        async move {
            let input = cursor.map_or(json!({}), |cursor| json!({"cursor": cursor}));
            let answer = main.call(&caller, "whats_new", input).await.unwrap();
            let alerts = answer["alerts"].as_array().unwrap().clone();
            let seqs: Vec<u64> = alerts.iter().map(|alert| alert["seq"].as_u64().unwrap()).collect();
            (seqs, answer["cursor"].as_u64().unwrap())
        }
    };

    // Before it is hidden an outside caller reads the entry like any other.
    assert_eq!(news(&bot, Some(0)).await, (vec![1], 1));

    // Hidden: no alert target hears of it, and no outside caller is shown
    // the entry. A caller that asks now has its cursor moved past it.
    tenawa_link::set_hidden(world.main.context.this_computer(), &secret, true).await.unwrap();
    world.pass(3).await;
    assert_eq!(news(&bot, Some(0)).await, (vec![], 1));
    assert_eq!(news(&cli(), Some(0)).await, (vec![1], 1), "an inside caller reads everything");

    // It ends hidden. Its mark goes with it, and the computer keeps that
    // it ended hidden.
    world.main.engine.finish(&secret, 1);
    world.pass(120).await;
    assert!(world.main.store.marked(Mark::Hidden).unwrap().is_empty());
    let ended = world.main.store.ended_hidden().unwrap();
    assert_eq!(ended.iter().map(|ended| ended.session.as_str()).collect::<Vec<_>>(), [secret.as_str()]);
    assert!(world.webhooks.seqs().is_empty(), "never sent to a target");
    assert_eq!(world.main.ledger().len(), 1, "nothing was added about its end, nothing taken away");
    // What an outside caller could not see while the session was hidden,
    // it cannot see after the session ended hidden: not from its cursor,
    // not from before the entry, not without a cursor.
    assert_eq!(news(&bot, Some(1)).await, (vec![], 1));
    assert_eq!(news(&bot, Some(0)).await, (vec![], 1));
    assert_eq!(news(&bot, None).await, (vec![], 1));
    assert_eq!(news(&cli(), Some(0)).await, (vec![1], 1), "an inside caller reads everything, as before");
}

/// What `caller` is shown about the session `id` of the joined computer:
/// the seqs of the alerts about it (from the start of the ledger), and how
/// many lines of the history are aimed at it.
async fn shown_of(world: &World, caller: &tenawa_tools::Caller, id: &str) -> (Vec<u64>, usize) {
    let news = world.main.call(caller, "whats_new", json!({"cursor": 0})).await.unwrap();
    let alerts = news["alerts"].as_array().unwrap().iter();
    let about = alerts.filter(|alert| alert["host"] == MEMBER && alert["id"] == id);
    let seqs = about.map(|alert| alert["seq"].as_u64().unwrap()).collect();
    let history = world.main.call(caller, "history", json!({})).await.unwrap();
    let lines = history["entries"].as_array().unwrap().iter();
    (seqs, lines.filter(|line| line["host"] == MEMBER && line["session"] == id).count())
}

/// A session of the joined computer is alerted about and looked at through
/// the main computer, then hidden where it lives, and ends hidden.
async fn a_joined_session_ends_hidden(world: &World, bot: &tenawa_tools::Caller) -> String {
    let member = world.member(MEMBER);
    let there = member.agent("secretproject", Some("working"));
    world.pass(3).await;
    member.state(&there, "blocked");
    world.pass(3).await;
    assert_eq!(said_of(world, MEMBER, &there), [AlertKind::NeedsYou], "born while it could be seen");
    let id = format!("{MEMBER}/{there}");
    // A call of the owner that does something: the line of a call that only
    // reads is not shown to a connection. Whether the words are taken does not matter here.
    let _ = world.main.call(&cli(), "say", json!({"id": id, "text": "a word"})).await;
    assert_eq!(shown_of(world, bot, &there).await, (vec![1], 1), "before it is hidden");

    tenawa_link::set_hidden(member.context.this_computer(), &there, true).await.unwrap();
    world.pass(3).await;
    assert_eq!(shown_of(world, bot, &there).await, (vec![], 0), "while it is hidden");

    member.engine.finish(&there, 0);
    world.pass(40).await;
    assert!(member.store.marked(Mark::Hidden).unwrap().is_empty(), "the mark went with the session");
    there
}

#[tokio::test(start_paused = true)]
async fn what_the_main_computer_recorded_about_a_joined_computers_session_that_ended_hidden_stays_out() {
    let world = joined().await;
    let bot = outside(&world, "bot");
    let member = world.member(MEMBER);
    let there = a_joined_session_ends_hidden(&world, &bot).await;
    // That it ended hidden is kept where the session lived, and nowhere else.
    let ended = member.store.ended_hidden().unwrap();
    assert_eq!(ended.iter().map(|ended| ended.session.as_str()).collect::<Vec<_>>(), [there.as_str()]);
    assert!(world.main.store.ended_hidden().unwrap().is_empty());

    // The ledger and the history outside callers read are the main
    // computer's: the joined computer says what ended hidden, and when.
    assert_eq!(shown_of(&world, &bot, &there).await, (vec![], 0), "after it ended hidden");
    assert!(news(&world, &bot).await.is_empty(), "nor without a cursor");
    assert_eq!(shown_of(&world, &cli(), &there).await, (vec![1], 1), "an inside caller reads everything");

    // The record its engine still holds, asked for through the main computer.
    assert_eq!(member.engine.record(&there).unwrap()["state"], "finished");
    let get = json!({"function": "terminal.get", "args": {"terminal": there}, "host": MEMBER});
    let error = world.main.call(&app(), "engine_call", get.clone()).await.unwrap_err();
    assert_eq!((error.code, error.message.as_str()), (ErrorCode::NotFound, "no terminal \"t1\""));
    let listed = json!({"function": "terminal.list", "args": {"all": true}, "host": MEMBER});
    let listed = world.main.call(&app(), "engine_call", listed).await.unwrap();
    assert_eq!(listed["result"]["terminals"], json!([]));
    // To a tool that acts on a session it does not exist: not `not_running`.
    let id = format!("{MEMBER}/{there}");
    let said = world.main.call(&app(), "say", json!({"id": id, "text": "hello"})).await.unwrap_err();
    assert_eq!(said.code, ErrorCode::NotFound);
    let inside = world.main.call(&cli(), "engine_call", get).await.unwrap();
    assert_eq!(inside["result"]["name"], "secretproject");
    let said = world.main.call(&cli(), "say", json!({"id": id, "text": "hello"})).await.unwrap_err();
    assert_eq!(said.code, ErrorCode::NotRunning);

    // While that computer cannot be asked nothing of it is shown at all,
    // and once it can be asked again it says the same.
    member.line.cut(true);
    world.pass(12).await;
    assert_eq!(shown_of(&world, &bot, &there).await, (vec![], 0));
    member.line.cut(false);
    world.pass(12).await;
    assert!(world.hub.is_connected(MEMBER));
    assert_eq!(shown_of(&world, &bot, &there).await, (vec![], 0));
    assert_eq!(shown_of(&world, &cli(), &there).await.0, vec![1]);
}

/// A joined computer that runs an older tenawa says which of its sessions
/// are hidden, and nothing of the ones that ended hidden. For such a
/// computer everything is as it was: its marks alone are known, and when
/// the mark is gone the entries are shown again.
#[tokio::test(start_paused = true)]
async fn a_joined_computer_with_an_older_tenawa_is_judged_by_its_marks_alone_as_before() {
    let world = joined().await;
    let bot = outside(&world, "bot");
    world.member(MEMBER).line.older.store(true, Ordering::SeqCst);
    let there = a_joined_session_ends_hidden(&world, &bot).await;
    assert_eq!(shown_of(&world, &bot, &there).await, (vec![1], 1));
}

/// The moments a joined computer names of its sessions that ended hidden
/// are of its own clock; the lines and alerts they are held against are the
/// main computer's, in the main computer's time. Here the two clocks are
/// three hours apart, each way round: what was recorded before the end
/// stays out, and what is recorded about a later session under the address
/// is shown.
#[tokio::test(start_paused = true)]
async fn what_ended_hidden_on_a_joined_computer_whose_clock_is_set_differently_is_judged_in_the_main_computers_time()
 {
    for ahead in [3 * 3600, -3 * 3600] {
        let mut world = World::new();
        world.join_with_its_clock_ahead(MEMBER, ahead);
        breathe().await;
        assert!(world.hub.is_connected(MEMBER));
        let bot = outside(&world, "bot");
        let member = world.member(MEMBER);
        let there = a_joined_session_ends_hidden(&world, &bot).await;
        // The entry carries the time of the clock it was written by.
        let entry = member.store.ended_hidden().unwrap().remove(0);
        let apart = entry.ended_at.signed_duration_since(world.main.context.now()).num_seconds();
        assert!(
            (apart - ahead).abs() < 60,
            "{ahead}: the end was written {apart} s from the main computer's now"
        );
        assert_eq!(shown_of(&world, &bot, &there).await, (vec![], 0), "{ahead}: after it ended hidden");
        assert_eq!(shown_of(&world, &cli(), &there).await, (vec![1], 1));

        // A minute later the engine's state is wiped there, and another
        // session is made under the address. It is not hidden.
        world.pass(60).await;
        member.engine.remove(&there).await.unwrap();
        let later = json!({
            "address": there, "name": "later", "cwd": "/work/later", "title": "later title",
            "foreground": {"name": "claude", "argv": ["claude"], "cwd": "/work/later", "pid": 7}
        });
        assert_eq!(member.engine.add_terminal(later), there);
        world.pass(5).await;
        let entry = member.store.ended_hidden().unwrap().remove(0);
        assert!(entry.taken_at.is_some_and(|taken| taken > entry.ended_at), "{ahead}: {entry:?}");
        // Another minute later the owner looks at that session.
        world.pass(60).await;
        let id = format!("{MEMBER}/{there}");
        // A call of the owner that does something: the line of a call that only
        // reads is not shown to a connection. Whether the words are taken does not matter here.
        let _ = world.main.call(&cli(), "say", json!({"id": id, "text": "a word"})).await;
        assert_eq!(
            shown_of(&world, &bot, &there).await,
            (vec![], 1),
            "{ahead}: the line about the later session, and nothing of the one that ended hidden"
        );
        assert_eq!(shown_of(&world, &cli(), &there).await, (vec![1], 2));
    }
}

/// The lines and alerts the entries of a joined computer keep out of sight
/// are in the main computer's files, kept for as long as the main computer
/// keeps them: the joined computer is told how long with every question,
/// and keeps its entries by that when it is longer than its own time.
#[tokio::test(start_paused = true)]
async fn a_joined_computer_keeps_what_ended_hidden_for_as_long_as_the_main_computer_keeps_its_files() {
    let world = joined().await;
    let bot = outside(&world, "bot");
    // The main computer keeps its history 90 days; the joined one its own 30.
    world.main.store.update_settings(|settings| settings.history.retention_days = 90).unwrap();
    let there = a_joined_session_ends_hidden(&world, &bot).await;
    let member = world.member(MEMBER);
    member.engine.remove(&there).await.unwrap();
    let ended_at = member.store.ended_hidden().unwrap()[0].ended_at;
    let day = tenawa_store::chrono::TimeDelta::days(1);
    let second = tenawa_store::chrono::TimeDelta::seconds(1);
    let nothing_held = std::collections::BTreeSet::new();
    for (now, dropped) in [
        // By its own settings alone the entry would go here.
        (ended_at + day * 31 + second, 0),
        (ended_at + day * 91, 0),
        (ended_at + day * 91 + second, 1),
    ] {
        assert_eq!(member.store.prune_ended_hidden(now, &nothing_held).unwrap(), dropped, "{now}");
    }
}
