#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
//! The watcher over the in-memory engine: the rules of section 9 from an
//! engine change to the ledger, the targets file and the receivers, with a
//! clock that only moves when told to.

mod common;

use common::{ADDRESS, ALL, Bench, HOST, KEY, START, URGENT, at};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;
use tenawa_agents::AgentSet;
use tenawa_alerts::{EXIT_GRACE_SECONDS, Watcher, WatcherOptions};
use tenawa_core::engine::LABEL_SEEN;
use tenawa_engine::fake::FakeEngine;
use tenawa_engine::{
    AttachRequest, Attachment, BoxFuture, ChangeStream, Engine, EngineError, EngineExt, SubscribeOptions,
};
use tenawa_store::chrono::{DateTime, Utc};
use tenawa_store::{
    AddressSource, AlertKind, AlertTarget, DeliveryError, Language, Mark, NewAlert, NewTarget,
    OutsideAddress, Store, TargetKind,
};
use tenawa_tools::{Clock, ManualClock, ToolContext};

const OTHER: &str = "https://other.example.org/hook";

fn permission() -> Value {
    json!({"state": "blocked", "kind": "permission", "msg": "wants to run a command"})
}

// ---- 9.2 the alert and the ledger -------------------------------------------

#[tokio::test]
async fn a_session_that_becomes_blocked_is_written_to_the_ledger_and_posted_at_once() {
    let mut bench = Bench::new();
    bench.webhook(ADDRESS, &URGENT, Some(KEY));
    let session = bench.agent("api", Some("working"));
    bench.look().await;
    assert!(bench.ledger().is_empty());
    assert_eq!(bench.webhooks.count(), 0);

    bench.status(&session, permission());
    bench.look().await;
    let ledger = bench.ledger();
    assert_eq!(ledger.len(), 1);
    let alert = &ledger[0];
    assert_eq!((alert.seq, alert.kind, alert.at), (1, AlertKind::NeedsYou, at(START)));
    assert_eq!((alert.id.as_str(), alert.host.as_str()), (session.as_str(), HOST));
    assert_eq!(alert.wait_kind.as_deref(), Some("permission"));
    assert_eq!(alert.name.as_deref(), Some("api"));
    assert_eq!(alert.title.as_deref(), Some("api title"));
    assert_eq!(alert.msg.as_deref(), Some("wants to run a command"));
    assert_eq!(alert.turn, Some(1));
    assert!(!alert.reminder && !alert.after_restart);

    let requests = bench.webhooks.requests();
    assert_eq!(requests.len(), 1);
    assert_eq!(requests[0].url, ADDRESS);
    assert_eq!(requests[0].key.as_ref().map(|key| key.expose()), Some(KEY));
    assert_eq!(requests[0].wait, Duration::from_secs(10));
    let body = &requests[0].body;
    assert_eq!(body["source"], "tenawa");
    assert_eq!(body["sent_at"], START);
    assert_eq!(body["connect"], Value::Null);
    assert_eq!(body["alerts"], json!([serde_json::to_value(alert).unwrap()]));
    assert_eq!(
        body["text"],
        format!("needs you (permission) · api · {HOST}/{session}: wants to run a command")
    );

    // The numbers go up by one.
    bench.state(&session, "working");
    bench.look().await;
    bench.state(&session, "error");
    bench.look().await;
    let seqs: Vec<u64> = bench.ledger().iter().map(|alert| alert.seq).collect();
    assert_eq!(seqs, [1, 2]);
    assert_eq!(bench.kinds(), [AlertKind::NeedsYou, AlertKind::Error]);
    assert_eq!(bench.webhooks.seqs(), [vec![1], vec![2]]);
}

#[tokio::test]
async fn an_alert_never_carries_screen_text() {
    let mut bench = Bench::new();
    bench.webhook(ADDRESS, &ALL, None);
    let session = bench.agent("api", Some("working"));
    bench.engine.set_screen(&session, "SCREEN-ONLY-TEXT the agent printed");
    bench.look().await;
    bench.status(&session, permission());
    bench.look().await;
    let everything = format!("{:?} {:?}", bench.ledger(), bench.webhooks.bodies());
    assert!(!everything.contains("SCREEN-ONLY-TEXT"), "{everything}");
    assert!(bench.engine.calls_of("terminal.read").is_empty(), "the screen is not even read");
}

#[tokio::test]
async fn done_and_exited_are_born_once_and_go_out_as_a_batch() {
    let mut bench = Bench::new();
    bench.webhook(ADDRESS, &ALL, None);
    let finishing = bench.agent("docs", Some("working"));
    let dying = bench.agent("build", Some("working"));
    bench.look().await;
    bench.state(&finishing, "done");
    bench.look().await;
    bench.engine.finish(&dying, 3);
    bench.look().await;
    assert_eq!(bench.kinds(), [AlertKind::Done, AlertKind::Exited]);
    assert_eq!(bench.ledger()[0].turn, Some(1));
    assert_eq!(bench.webhooks.count(), 0, "collected first");
    bench.pass(19).await;
    assert_eq!(bench.webhooks.count(), 0);
    bench.pass(1).await;
    assert_eq!(bench.webhooks.seqs(), [vec![1, 2]]);
    let text = bench.webhooks.bodies()[0]["text"].as_str().unwrap().to_string();
    assert_eq!(text.lines().count(), 2, "{text}");
    assert!(text.lines().next().unwrap().starts_with("done · docs"), "{text}");
    assert!(text.lines().nth(1).unwrap().starts_with("exited · build"), "{text}");
    // Seen again and again, the same turn is said once.
    bench.pass(60).await;
    assert_eq!(bench.ledger().len(), 2);
    assert_eq!(bench.webhooks.count(), 1);
}

#[tokio::test]
async fn an_idle_session_that_ends_is_no_alert() {
    let mut bench = Bench::new();
    bench.webhook(ADDRESS, &ALL, None);
    let session = bench.agent("api", Some("idle"));
    bench.look().await;
    bench.engine.finish(&session, 0);
    bench.pass(30).await;
    assert!(bench.ledger().is_empty());
}

#[tokio::test]
async fn a_status_that_vanishes_while_working_is_an_exit_of_a_living_session() {
    let mut bench = Bench::new();
    bench.webhook(ADDRESS, &ALL, None);
    let session = bench.agent("api", Some("working"));
    bench.look().await;
    bench.engine.set_status(&session, None);
    bench.look().await;
    // Not at once: the status may come back.
    assert!(bench.kinds().is_empty());
    bench.pass(EXIT_GRACE_SECONDS - 1).await;
    assert!(bench.kinds().is_empty(), "still inside the grace");
    bench.pass(1).await;
    assert_eq!(bench.kinds(), [AlertKind::Exited]);
    bench.pass(20).await;
    assert_eq!(bench.webhooks.seqs(), [vec![1]]);
}

#[tokio::test]
async fn a_status_that_comes_back_within_the_grace_is_no_exit_and_leaves_nothing_behind() {
    let mut bench = Bench::new();
    bench.webhook(ADDRESS, &ALL, None);
    let session = bench.agent("api", Some("working"));
    bench.look().await;
    bench.engine.set_status(&session, None);
    bench.look().await;
    bench.pass(EXIT_GRACE_SECONDS - 5).await;
    bench.state(&session, "working");
    bench.pass(EXIT_GRACE_SECONDS * 3).await;
    assert!(bench.ledger().is_empty(), "nothing is written to the ledger: {:?}", bench.kinds());
    assert_eq!(bench.webhooks.count(), 0);
    // Silent again for good: the exit of that stop.
    bench.engine.set_status(&session, None);
    bench.pass(EXIT_GRACE_SECONDS + 1).await;
    assert_eq!(bench.kinds(), [AlertKind::Exited]);
}

#[tokio::test]
async fn a_session_that_really_ends_while_its_exit_waits_is_alerted_once() {
    let mut bench = Bench::new();
    bench.webhook(ADDRESS, &ALL, None);
    let session = bench.agent("api", Some("working"));
    bench.look().await;
    bench.engine.set_status(&session, None);
    bench.pass(5).await;
    assert!(bench.kinds().is_empty());
    bench.engine.finish(&session, 0);
    bench.pass(EXIT_GRACE_SECONDS * 2).await;
    assert_eq!(bench.kinds(), [AlertKind::Exited], "exactly one exit for that turn");
}

/// The first question of the built-in agent `codex`, and what follows it.
const TRUST: &str = "Folder access\n/work/example\n\nTrust this folder? Codex can read, edit, and run files here.\n\n› 1. Trust and continue\n  2. Back to Agent Command Center\n";
const PROMPT: &str = "OpenAI Codex\n/work/example\n\n› Ask Codex to do anything\n";

/// A terminal running `codex` that reports no status, showing `screen`.
fn silent_agent(bench: &Bench, name: &str, screen: &str) -> String {
    let address = bench.engine.add_terminal(json!({
        "name": name, "cwd": format!("/work/{name}"),
        "foreground": {"name": "codex", "argv": ["codex"], "cwd": format!("/work/{name}"), "pid": 7}
    }));
    bench.engine.set_screen(&address, screen);
    address
}

#[tokio::test]
async fn an_agent_that_never_reports_asks_its_first_question_and_is_answered_without_an_exit() {
    let mut bench = Bench::new();
    bench.webhook(ADDRESS, &ALL, None);
    let session = silent_agent(&bench, "api", PROMPT);
    bench.look().await;
    assert!(bench.ledger().is_empty(), "nothing to say about an agent that is only silent");

    // The question comes up: a wait, said at once, once.
    bench.engine.set_screen(&session, TRUST);
    bench.pass(2).await;
    assert_eq!(bench.kinds(), [AlertKind::NeedsYou]);
    assert_eq!(bench.ledger()[0].wait_kind.as_deref(), Some("permission"));
    bench.pass(10).await;
    assert_eq!(bench.kinds(), [AlertKind::NeedsYou], "one stop is one alert");

    // Answered: the row goes back to `unknown`, and no exit is born, however long it is watched.
    bench.engine.set_screen(&session, PROMPT);
    bench.pass(EXIT_GRACE_SECONDS * 4).await;
    assert_eq!(bench.kinds(), [AlertKind::NeedsYou]);
    // Ending afterwards says nothing either: it never reported anything busy.
    bench.engine.finish(&session, 0);
    bench.pass(EXIT_GRACE_SECONDS * 2).await;
    assert_eq!(bench.kinds(), [AlertKind::NeedsYou]);
}

#[tokio::test]
async fn sessions_whose_read_is_skipped_by_the_cap_keep_their_wait_and_leave_no_exit_when_answered() {
    let mut bench = Bench::new();
    bench.webhook(ADDRESS, &ALL, None);
    let count = tenawa_tools::first_question::QUESTIONS_PER_CALL + 4;
    let sessions: Vec<String> = (0..count).map(|n| silent_agent(&bench, &format!("s{n}"), TRUST)).collect();
    bench.pass(4).await;
    assert_eq!(bench.kinds().len(), count, "every session told its question, read by the cap or not");
    assert!(bench.kinds().iter().all(|kind| *kind == AlertKind::NeedsYou));
    // Every one is answered; some are looked at later than others.
    for session in &sessions {
        bench.engine.set_screen(session, PROMPT);
    }
    bench.pass(EXIT_GRACE_SECONDS * 3).await;
    assert_eq!(bench.kinds().len(), count, "no exit, and no second wait: {:?}", bench.kinds());
}

#[tokio::test]
async fn a_word_the_engine_made_up_is_no_alert() {
    let mut bench = Bench::new();
    bench.webhook(ADDRESS, &ALL, None);
    let session = bench.agent("api", Some("working"));
    bench.look().await;
    bench.state(&session, "pondering");
    bench.pass(30).await;
    bench.engine.finish(&session, 0);
    bench.pass(30).await;
    assert!(bench.ledger().is_empty());
    assert_eq!(bench.webhooks.count(), 0);
}

#[tokio::test]
async fn an_engine_that_cannot_be_reached_has_not_ended_its_sessions() {
    let mut bench = Bench::new();
    bench.webhook(ADDRESS, &ALL, None);
    let muted = bench.agent("api", Some("working"));
    let boss = bench.agent("boss", Some("idle"));
    bench.store.set_mark(Mark::Muted, &muted).unwrap();
    let target = bench.terminal(&boss, &URGENT);
    bench.look().await;

    bench.engine.set_down(true);
    bench.pass(120).await;
    assert!(bench.ledger().is_empty(), "missing from a list nobody got is not ended");
    let said = bench.journal.all().iter().filter(|line| line.contains("cannot be listed")).count();
    assert_eq!(said, 1, "said once, not at every look: {:?}", bench.journal.all());
    assert!(
        bench.journal.all().iter().any(|line| line.contains("cannot be listed")),
        "{:?}",
        bench.journal.all()
    );
    // Nothing that belongs to a session is thrown away on a guess.
    assert_eq!(bench.store.marked(Mark::Muted).unwrap(), BTreeSet::from([muted.clone()]));
    assert!(bench.target(&target.target_id).is_some());

    bench.engine.set_down(false);
    bench.pass(30).await;
    assert!(bench.ledger().is_empty());
    // Out of reach once more: that is said again.
    bench.engine.set_down(true);
    bench.pass(30).await;
    let said = bench.journal.all().iter().filter(|line| line.contains("cannot be listed")).count();
    assert_eq!(said, 2, "{:?}", bench.journal.all());
}

#[tokio::test]
async fn nothing_is_reminded_or_batched_while_the_engine_is_out_of_reach() {
    let mut bench = Bench::new();
    bench.webhook(ADDRESS, &ALL, None);
    let waiting = bench.agent("api", Some("working"));
    let finishing = bench.agent("docs", Some("working"));
    bench.look().await;
    bench.status(&waiting, permission());
    bench.state(&finishing, "done");
    bench.look().await;
    assert_eq!(bench.webhooks.seqs(), [vec![1]]);
    bench.engine.set_down(true);
    bench.pass(1000).await;
    assert_eq!(bench.webhooks.count(), 1, "nobody can tell whether any of it is still so");
    bench.engine.set_down(false);
    bench.look().await;
    // Still done, still waiting: the batch and the reminder go out now.
    let mut after: Vec<Vec<u64>> = bench.webhooks.seqs().split_off(1);
    after.sort();
    assert_eq!(after, [vec![2], vec![3]]);
    assert!(bench.ledger()[2].reminder);
}

#[tokio::test]
async fn a_mark_is_understood_and_kept_in_either_spelling_of_the_session_id() {
    let mut bench = Bench::new();
    bench.webhook(ADDRESS, &ALL, None);
    let session = bench.agent("api", Some("working"));
    let spelled = format!("{HOST}/{session}");
    bench.store.set_mark(Mark::Muted, &spelled).unwrap();
    bench.look().await;
    bench.state(&session, "done");
    bench.look().await;
    bench.pass(25).await;
    assert_eq!(bench.webhooks.count(), 0, "muted");
    assert_eq!(bench.store.marked(Mark::Muted).unwrap(), BTreeSet::from([spelled]), "kept while it lives");
    bench.engine.finish(&session, 0);
    bench.look().await;
    assert!(bench.store.marked(Mark::Muted).unwrap().is_empty());
}

#[tokio::test]
async fn a_settings_file_with_a_mistake_leaves_the_last_settings_in_force() {
    let mut bench = Bench::new();
    bench.webhook(ADDRESS, &URGENT, None);
    bench.store.update_settings(|settings| settings.language = Some(Language::Ko)).unwrap();
    let session = bench.agent("api", Some("working"));
    bench.look().await;
    std::fs::write(bench.store.settings_path(), "language = [broken").unwrap();
    bench.status(&session, permission());
    bench.pass(3).await;
    assert_eq!(bench.webhooks.count(), 1, "alerts go on");
    assert!(bench.webhooks.bodies()[0]["text"].as_str().unwrap().starts_with("답 필요"));
    let said = bench.journal.all().iter().filter(|line| line.contains("settings cannot be read")).count();
    assert_eq!(said, 1, "{:?}", bench.journal.all());
}

// ---- 9.1 who is watched ------------------------------------------------------

#[tokio::test]
async fn a_hidden_session_is_never_alerted_about() {
    let mut bench = Bench::new();
    bench.webhook(ADDRESS, &ALL, None);
    let boss = bench.agent("boss", Some("idle"));
    bench.terminal(&boss, &ALL);
    let hidden = bench.agent("secret-work", Some("working"));
    bench.store.set_mark(Mark::Hidden, &hidden).unwrap();
    bench.look().await;
    for status in [
        permission(),
        json!({"state": "working"}),
        json!({"state": "error"}),
        json!({"state": "working"}),
        json!({"state": "done"}),
        json!({"state": "working"}),
    ] {
        bench.status(&hidden, status);
        bench.pass(25).await;
    }
    bench.engine.finish(&hidden, 1);
    bench.pass(25).await;
    assert!(bench.ledger().is_empty());
    assert_eq!(bench.webhooks.count(), 0);
    assert!(bench.typed(&boss).is_empty());
    // Also when the service starts while it waits.
    let waiting = bench.agent("secret-wait", Some("blocked"));
    bench.store.set_mark(Mark::Hidden, &waiting).unwrap();
    bench.restart();
    bench.pass(25).await;
    assert!(bench.ledger().is_empty());
    assert_eq!(bench.webhooks.count(), 0);
}

#[tokio::test]
async fn a_session_started_by_another_session_is_not_watched() {
    let mut bench = Bench::new();
    bench.webhook(ADDRESS, &ALL, None);
    let parent = bench.agent("lead", Some("working"));
    let child = bench.engine.add_terminal(json!({
        "name": "helper", "parent": parent,
        "foreground": {"name": "claude", "argv": ["claude"], "cwd": "/w", "pid": 9}
    }));
    bench.state(&child, "working");
    bench.look().await;
    bench.status(&child, permission());
    bench.pass(5).await;
    bench.engine.finish(&child, 1);
    bench.pass(25).await;
    assert!(bench.ledger().is_empty());
}

#[tokio::test]
async fn a_session_that_reports_no_status_is_not_watched() {
    let mut bench = Bench::new();
    bench.webhook(ADDRESS, &ALL, None);
    let silent = bench.agent("quiet", None);
    bench.look().await;
    bench.engine.finish(&silent, 1);
    bench.pass(25).await;
    assert!(bench.ledger().is_empty());
}

// ---- 9.3 targets --------------------------------------------------------------

#[tokio::test]
async fn each_target_gets_the_kinds_it_chose_and_a_key_only_where_one_is_stored() {
    let mut bench = Bench::new();
    bench.webhook(ADDRESS, &URGENT, Some(KEY));
    bench.webhook(OTHER, &[AlertKind::Done], None);
    let session = bench.agent("api", Some("working"));
    bench.look().await;
    bench.status(&session, permission());
    bench.look().await;
    bench.state(&session, "working");
    bench.look().await;
    bench.state(&session, "done");
    bench.look().await;
    bench.pass(20).await;
    let requests = bench.webhooks.requests();
    let to = |url: &str| -> Vec<Vec<String>> {
        requests
            .iter()
            .filter(|request| request.url == url)
            .map(|request| {
                request.body["alerts"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|alert| alert["kind"].as_str().unwrap().to_string())
                    .collect()
            })
            .collect()
    };
    assert_eq!(to(ADDRESS), [["needs_you"]]);
    assert_eq!(to(OTHER), [["done"]]);
    assert!(requests.iter().all(|request| request.key.is_some() == (request.url == ADDRESS)));
}

#[tokio::test]
async fn targets_and_settings_take_effect_without_a_restart() {
    let mut bench = Bench::new();
    let session = bench.agent("api", Some("working"));
    bench.look().await;
    bench.status(&session, permission());
    bench.look().await;
    assert_eq!(bench.webhooks.count(), 0, "no target yet");

    // A target added while running gets what comes next, in the language of now.
    let target = bench.webhook(ADDRESS, &ALL, None);
    bench
        .store
        .update_settings(|settings| {
            settings.language = Some(Language::Ko);
            settings.alerts.batch_window_s = 3;
            settings.outside = Some(OutsideAddress {
                address: "https://box.example.ts.net".to_string(),
                made_by: AddressSource::Manual,
            });
        })
        .unwrap();
    bench.state(&session, "working");
    bench.look().await;
    bench.state(&session, "error");
    bench.look().await;
    let bodies = bench.webhooks.bodies();
    assert_eq!(bodies.len(), 1);
    assert!(bodies[0]["text"].as_str().unwrap().starts_with("오류 · api"), "{}", bodies[0]["text"]);
    assert_eq!(bodies[0]["connect"], "https://box.example.ts.net");
    // The batch window of now.
    bench.state(&session, "working");
    bench.look().await;
    bench.state(&session, "done");
    bench.look().await;
    bench.pass(3).await;
    assert_eq!(bench.webhooks.count(), 2);
    assert!(bench.webhooks.bodies()[1]["text"].as_str().unwrap().starts_with("끝남 · api"));

    // A removed target gets nothing more.
    bench.store.remove_alert_target(&target.target_id).unwrap();
    bench.state(&session, "working");
    bench.look().await;
    bench.status(&session, permission());
    bench.pass(30).await;
    assert_eq!(bench.webhooks.count(), 2);
    assert_eq!(bench.ledger().len(), 4, "the ledger has it all the same");
}

// ---- 9.4 the immediate class ---------------------------------------------------

#[tokio::test]
async fn a_failed_delivery_is_retried_and_written_down_for_the_target() {
    let mut bench = Bench::new();
    let bad = bench.webhook(ADDRESS, &URGENT, None);
    let good = bench.webhook(OTHER, &URGENT, None);
    bench.webhooks.fail(ADDRESS, DeliveryError::Http5xx);
    let session = bench.agent("api", Some("working"));
    bench.look().await;
    bench.status(&session, permission());
    bench.look().await;
    let count = |bench: &Bench, url: &str| bench.webhooks.requests().iter().filter(|r| r.url == url).count();
    assert_eq!((count(&bench, ADDRESS), count(&bench, OTHER)), (1, 1));
    assert_eq!(bench.target(&bad.target_id).unwrap().last_error, Some(DeliveryError::Http5xx));
    assert_eq!(bench.target(&bad.target_id).unwrap().last_ok_at, None);
    assert_eq!(bench.target(&good.target_id).unwrap().last_ok_at, Some(at(START)));

    bench.pass(4).await;
    assert_eq!(count(&bench, ADDRESS), 1);
    bench.pass(1).await;
    assert_eq!(count(&bench, ADDRESS), 2, "after 5 s");
    bench.pass(10).await;
    assert_eq!(count(&bench, ADDRESS), 3, "then after 10 s");
    assert_eq!(count(&bench, OTHER), 1, "the one that got it is left alone");

    bench.webhooks.recover();
    bench.pass(20).await;
    assert_eq!(count(&bench, ADDRESS), 4);
    let healed = bench.target(&bad.target_id).unwrap();
    assert_eq!(healed.last_error, None);
    assert!(healed.last_ok_at.is_some());
    bench.pass(120).await;
    assert_eq!(count(&bench, ADDRESS), 4);
    assert_eq!(bench.ledger().len(), 1, "one alert, however often it was sent");
}

#[tokio::test]
async fn retrying_stops_when_the_session_is_answered() {
    let mut bench = Bench::new();
    bench.webhook(ADDRESS, &URGENT, None);
    bench.webhooks.fail(ADDRESS, DeliveryError::Unreachable);
    let session = bench.agent("api", Some("working"));
    bench.look().await;
    bench.status(&session, permission());
    bench.pass(6).await;
    assert_eq!(bench.webhooks.count(), 2);
    bench.state(&session, "working");
    bench.pass(600).await;
    assert_eq!(bench.webhooks.count(), 2);
}

#[tokio::test]
async fn a_wait_of_15_minutes_is_reminded_once() {
    let mut bench = Bench::new();
    bench.webhook(ADDRESS, &URGENT, None);
    let session = bench.agent("api", Some("working"));
    bench.look().await;
    bench.status(&session, permission());
    bench.look().await;
    bench.pass(899).await;
    assert_eq!(bench.webhooks.count(), 1);
    bench.pass(1).await;
    assert_eq!(bench.webhooks.seqs(), [vec![1], vec![2]]);
    let ledger = bench.ledger();
    assert!(ledger[1].reminder && !ledger[0].reminder);
    assert_eq!(
        (ledger[1].kind, ledger[1].turn, ledger[1].id.as_str()),
        (AlertKind::NeedsYou, Some(1), session.as_str())
    );
    assert!(bench.webhooks.bodies()[1]["text"].as_str().unwrap().starts_with("[reminder] needs you"));
    bench.pass(2000).await;
    assert_eq!(bench.webhooks.count(), 2);
}

#[tokio::test]
async fn what_waits_when_the_service_starts_again_is_alerted_as_after_restart() {
    let mut bench = Bench::new();
    bench.webhook(ADDRESS, &ALL, None);
    let waiting = bench.agent("api", Some("working"));
    let failed = bench.agent("build", Some("working"));
    let finished = bench.agent("docs", Some("working"));
    bench.look().await;
    bench.status(&waiting, permission());
    bench.state(&failed, "error");
    bench.state(&finished, "done");
    bench.look().await;
    bench.pass(20).await;
    assert_eq!(bench.ledger().len(), 3);
    let before = bench.webhooks.count();

    bench.restart();
    bench.pass(30).await;
    let ledger = bench.ledger();
    assert_eq!(ledger.len(), 5, "the two that wait, not the one that is done");
    let again: Vec<(AlertKind, &str, bool)> =
        ledger[3..].iter().map(|alert| (alert.kind, alert.id.as_str(), alert.after_restart)).collect();
    assert_eq!(
        again,
        [(AlertKind::NeedsYou, waiting.as_str(), true), (AlertKind::Error, failed.as_str(), true)]
    );
    assert!(ledger[..3].iter().all(|alert| !alert.after_restart));
    assert_eq!(bench.webhooks.count(), before + 2);
    let text = bench.webhooks.bodies()[before]["text"].as_str().unwrap().to_string();
    assert!(text.starts_with("[after restart] needs you"), "{text}");
}

#[tokio::test]
async fn what_became_blocked_while_the_engine_was_out_of_reach_is_alerted_when_it_is_back() {
    let mut bench = Bench::new();
    bench.webhook(ADDRESS, &URGENT, None);
    let session = bench.agent("api", Some("working"));
    let other = bench.agent("build", Some("working"));
    bench.look().await;
    bench.engine.set_down(true);
    bench.look().await;
    bench.status(&session, permission());
    bench.state(&other, "error");
    bench.pass(50).await;
    assert_eq!(bench.webhooks.count(), 0);
    bench.engine.set_down(false);
    bench.look().await;
    assert_eq!(bench.kinds(), [AlertKind::NeedsYou, AlertKind::Error]);
    assert!(bench.ledger().iter().all(|alert| !alert.after_restart));
    assert_eq!(bench.webhooks.count(), 2);
    assert_eq!(bench.webhooks.bodies()[0]["sent_at"], "2026-03-01T10:00:50Z");
}

#[tokio::test]
async fn an_engine_that_is_down_at_the_start_is_looked_at_as_a_start_once_it_answers() {
    let mut bench = Bench::new();
    bench.webhook(ADDRESS, &URGENT, None);
    bench.agent("api", Some("blocked"));
    bench.engine.set_down(true);
    bench.pass(10).await;
    assert!(bench.ledger().is_empty());
    bench.engine.set_down(false);
    bench.look().await;
    assert_eq!(bench.kinds(), [AlertKind::NeedsYou]);
    assert!(bench.ledger()[0].after_restart);
}

// ---- 9.5 the batched class and muting -------------------------------------------

#[tokio::test]
async fn what_was_looked_at_before_the_batch_goes_out_is_left_out() {
    let mut bench = Bench::new();
    bench.webhook(ADDRESS, &ALL, None);
    let seen = bench.agent("seen", Some("working"));
    let unseen = bench.agent("unseen", Some("working"));
    bench.look().await;
    bench.state(&seen, "done");
    bench.state(&unseen, "done");
    bench.look().await;
    bench.pass(10).await;
    // Somebody answers "seen": the engine label says its turn was looked at.
    bench.engine.label(&seen, &BTreeMap::from([(LABEL_SEEN.to_string(), "1".to_string())])).await.unwrap();
    bench.pass(10).await;
    let bodies = bench.webhooks.bodies();
    assert_eq!(bodies.len(), 1);
    let ids: Vec<&str> =
        bodies[0]["alerts"].as_array().unwrap().iter().map(|alert| alert["id"].as_str().unwrap()).collect();
    assert_eq!(ids, [unseen.as_str()]);
    assert_eq!(bench.ledger().len(), 2);
}

#[tokio::test]
async fn muting_switches_off_the_batched_alerts_of_one_session_only() {
    let mut bench = Bench::new();
    bench.webhook(ADDRESS, &ALL, None);
    let muted = bench.agent("muted", Some("working"));
    let loud = bench.agent("loud", Some("working"));
    bench.store.set_mark(Mark::Muted, &muted).unwrap();
    bench.look().await;
    bench.state(&muted, "done");
    bench.look().await;
    bench.pass(25).await;
    assert_eq!(bench.webhooks.count(), 0, "nothing is sent");
    assert!(bench.ledger().is_empty(), "and nothing is in the ledger");

    bench.state(&loud, "done");
    bench.look().await;
    bench.pass(20).await;
    assert_eq!(bench.webhooks.seqs(), [vec![1]]);

    // The immediate class does not care.
    bench.state(&muted, "working");
    bench.look().await;
    bench.status(&muted, permission());
    bench.look().await;
    assert_eq!(bench.webhooks.seqs(), [vec![1], vec![2]]);
    let entered: Vec<(String, AlertKind)> =
        bench.ledger().into_iter().map(|alert| (alert.id, alert.kind)).collect();
    assert_eq!(entered, [(loud.clone(), AlertKind::Done), (muted.clone(), AlertKind::NeedsYou)]);

    // The exit of a muted session is switched off as well; the mark goes with it.
    bench.state(&muted, "working");
    bench.look().await;
    bench.engine.finish(&muted, 1);
    bench.pass(25).await;
    assert_eq!(bench.webhooks.count(), 2);
    assert_eq!(bench.kinds(), [AlertKind::Done, AlertKind::NeedsYou], "no exit is entered");
    assert!(bench.store.marked(Mark::Muted).unwrap().is_empty(), "muting ends with the session");
}

#[tokio::test]
async fn a_session_that_is_muted_after_the_last_look_and_then_ends_leaves_no_exit() {
    let mut bench = Bench::new();
    bench.webhook(ADDRESS, &ALL, None);
    let muted = bench.agent("muted", Some("working"));
    let loud = bench.agent("loud", Some("working"));
    bench.look().await;
    // Muted, and gone before anybody looked again: the list of the next
    // look does not have the session any more, only its mark is left.
    bench.store.set_mark(Mark::Muted, &muted).unwrap();
    bench.engine.finish(&muted, 1);
    bench.engine.finish(&loud, 1);
    bench.pass(25).await;
    let entered: Vec<(String, AlertKind)> =
        bench.ledger().into_iter().map(|alert| (alert.id, alert.kind)).collect();
    assert_eq!(entered, [(loud, AlertKind::Exited)], "only the one that was not muted");
    assert_eq!(bench.webhooks.seqs(), [vec![1]]);
    assert!(bench.store.marked(Mark::Muted).unwrap().is_empty(), "the mark goes with the session");
}

#[tokio::test]
async fn a_batch_that_fails_three_times_is_given_up_and_that_is_on_the_record() {
    let mut bench = Bench::new();
    let target = bench.webhook(ADDRESS, &ALL, None);
    bench.webhooks.fail(ADDRESS, DeliveryError::Timeout);
    let session = bench.agent("api", Some("working"));
    bench.look().await;
    bench.state(&session, "done");
    bench.look().await;
    bench.pass(600).await;
    assert_eq!(bench.webhooks.count(), 3);
    let lines = bench.journal.all();
    assert_eq!(lines.len(), 1, "{lines:?}");
    assert!(lines[0].contains(&target.target_id) && lines[0].contains("timeout"), "{lines:?}");
    assert_eq!(bench.target(&target.target_id).unwrap().last_error, Some(DeliveryError::Timeout));
    assert_eq!(bench.ledger().len(), 1, "the ledger keeps it");
}

// ---- 9.6 terminal targets -------------------------------------------------------

#[tokio::test]
async fn a_terminal_target_gets_alerts_typed_in_but_none_about_itself() {
    let mut bench = Bench::new();
    let boss = bench.agent("boss", Some("idle"));
    bench.terminal(&boss, &ALL);
    let worker = bench.agent("api", Some("working"));
    bench.look().await;
    bench.status(&worker, permission());
    bench.look().await;
    assert_eq!(
        bench.typed(&boss),
        [format!("[tenawa alert] needs you (permission) · api · {HOST}/{worker}: wants to run a command")]
    );
    let sent = bench.engine.calls_of("terminal.send");
    assert_eq!(sent[0].get("force"), None, "never forced in");

    // Its own states are nobody's news in its own terminal.
    bench.state(&boss, "working");
    bench.look().await;
    bench.state(&boss, "error");
    bench.look().await;
    bench.state(&boss, "working");
    bench.look().await;
    bench.state(&boss, "done");
    bench.look().await;
    bench.pass(25).await;
    assert_eq!(bench.typed(&boss).len(), 1);
    assert_eq!(bench.ledger().len(), 3, "they are alerts all the same");
}

#[tokio::test]
async fn done_and_exited_of_a_terminal_target_reach_webhooks_but_no_other_terminal_target() {
    let mut bench = Bench::new();
    bench.webhook(ADDRESS, &ALL, None);
    let first = bench.agent("boss-a", Some("idle"));
    let second = bench.agent("boss-b", Some("working"));
    bench.terminal(&first, &ALL);
    bench.terminal(&second, &ALL);
    bench.look().await;
    bench.state(&second, "done");
    bench.look().await;
    bench.pass(20).await;
    assert!(bench.typed(&first).is_empty(), "directing agents do not wake each other");
    assert_eq!(bench.webhooks.count(), 1);
    // Its needs_you does get through.
    bench.state(&second, "working");
    bench.look().await;
    bench.status(&second, permission());
    bench.look().await;
    assert_eq!(bench.typed(&first).len(), 1);
    // And so does not its exit, though its registration ends with it.
    bench.engine.finish(&second, 1);
    bench.pass(25).await;
    assert_eq!(bench.typed(&first).len(), 1);
    assert_eq!(*bench.kinds().last().unwrap(), AlertKind::Exited);
    assert_eq!(bench.webhooks.count(), 3);
}

#[tokio::test]
async fn nothing_is_forced_into_a_blocked_terminal_target() {
    let mut bench = Bench::new();
    let boss = bench.agent("boss", Some("working"));
    let target = bench.terminal(&boss, &ALL);
    let worker = bench.agent("api", Some("working"));
    bench.look().await;
    bench.status(&boss, json!({"state": "blocked", "kind": "question"}));
    bench.look().await;
    bench.status(&worker, permission());
    bench.pass(30).await;
    assert!(bench.typed(&boss).is_empty());
    assert!(bench.engine.calls_of("terminal.send").is_empty(), "not even tried");
    assert_eq!(bench.target(&target.target_id).unwrap().last_error, Some(DeliveryError::Blocked));
    // Free again: the alert is still wanted.
    bench.state(&boss, "working");
    bench.pass(30).await;
    assert_eq!(bench.typed(&boss).len(), 1);
    assert_eq!(bench.target(&target.target_id).unwrap().last_error, None);
}

#[tokio::test]
async fn nothing_is_typed_into_a_terminal_target_that_reports_no_status() {
    let mut bench = Bench::new();
    let boss = bench.agent("boss", Some("idle"));
    let target = bench.terminal(&boss, &ALL);
    let worker = bench.agent("api", Some("working"));
    bench.look().await;
    // The agent is gone and a shell is left: typing there would run the text.
    bench.engine.set_status(&boss, None);
    bench.look().await;
    bench.status(&worker, permission());
    bench.pass(30).await;
    bench.state(&worker, "working");
    bench.look().await;
    bench.state(&worker, "done");
    bench.look().await;
    bench.pass(120).await;
    assert!(bench.engine.calls_of("terminal.send").is_empty());
    assert_eq!(bench.target(&target.target_id).unwrap().last_error, Some(DeliveryError::Refused));
}

#[tokio::test]
async fn a_terminal_target_is_removed_when_its_session_ends() {
    let mut bench = Bench::new();
    let boss = bench.agent("boss", Some("idle"));
    let target = bench.terminal(&boss, &ALL);
    let kept = bench.webhook(ADDRESS, &ALL, None);
    bench.look().await;
    assert!(bench.target(&target.target_id).is_some());
    bench.engine.finish(&boss, 0);
    bench.look().await;
    assert!(bench.target(&target.target_id).is_none());
    assert!(bench.target(&kept.target_id).is_some());
    assert!(
        bench.journal.all().iter().any(|line| line.contains(&target.target_id) && line.contains("removed")),
        "{:?}",
        bench.journal.all()
    );
    assert_eq!(bench.target(&kept.target_id).unwrap().kind, TargetKind::Webhook);
}

/// The in-memory engine. Once armed, right after it has listed the
/// terminals, a session starts and becomes a terminal target: the list it
/// gave cannot know that session.
struct StartsWhileListing {
    fake: FakeEngine,
    store: Store,
    armed: AtomicBool,
    started: Mutex<Option<AlertTarget>>,
}

impl Engine for StartsWhileListing {
    fn call<'a>(
        &'a self,
        method: &'a str,
        params: Value,
        timeout: Option<Duration>,
    ) -> BoxFuture<'a, Result<Value, EngineError>> {
        Box::pin(async move {
            let answer = self.fake.call(method, params, timeout).await;
            if method == "terminal.list" && self.armed.swap(false, Ordering::SeqCst) {
                let session = self.fake.add_terminal(json!({"name": "late"}));
                self.fake.set_status(&session, Some(json!({"state": "idle"})));
                let new = NewTarget {
                    kind: TargetKind::Terminal,
                    value: session,
                    kinds: ALL.into_iter().collect(),
                    key: None,
                    added_by: "cli".to_string(),
                };
                let (target, _) = self.store.add_alert_target(new, at(START)).unwrap();
                *self.started.lock().unwrap() = Some(target);
            }
            answer
        })
    }

    fn subscribe(&self, options: SubscribeOptions) -> ChangeStream {
        self.fake.subscribe(options)
    }

    fn attach(&self, request: AttachRequest) -> BoxFuture<'_, Result<Attachment, EngineError>> {
        self.fake.attach(request)
    }
}

#[tokio::test]
async fn a_target_whose_session_starts_while_the_engine_lists_is_not_removed() {
    let bench = Bench::new();
    let engine = Arc::new(StartsWhileListing {
        fake: bench.engine.clone(),
        store: bench.store.clone(),
        armed: AtomicBool::new(true),
        started: Mutex::default(),
    });
    let shared: Arc<dyn Engine> = engine.clone();
    let context =
        ToolContext::new(shared, bench.store.clone(), AgentSet::builtin(), HOST, bench.clock.clone());
    let mut watcher = Watcher::new(context, bench.senders.clone(), bench.journal.clone());

    watcher.look().await;
    let target = engine.started.lock().unwrap().clone().expect("a session started while the engine listed");
    assert!(bench.target(&target.target_id).is_some(), "the target of a session no list could know is gone");
    // The next look knows the session: the target stays.
    watcher.look().await;
    assert!(bench.target(&target.target_id).is_some());
}

// ---- 9.7 what goes out ------------------------------------------------------------

#[tokio::test]
async fn the_whole_webhook_body_goes_through_the_redaction() {
    let mut bench = Bench::new();
    bench.webhook(ADDRESS, &URGENT, None);
    bench
        .store
        .update_settings(|settings| settings.redaction.extra_patterns = vec![r"hunter\d+".to_string()])
        .unwrap();
    let session = bench.engine.add_terminal(json!({
        "name": "deploy hunter2", "title": "export API_KEY=abcd1234efgh",
        "foreground": {"name": "claude", "argv": ["claude"], "cwd": "/w", "pid": 7}
    }));
    bench.state(&session, "working");
    bench.look().await;
    bench.status(
        &session,
        json!({"state": "blocked", "kind": "auth", "msg": "paste sk-live-0123456789abcdef here"}),
    );
    bench.look().await;
    let body = bench.webhooks.bodies().remove(0);
    let sent = body.to_string();
    for secret in ["sk-live-0123456789abcdef", "abcd1234efgh", "hunter2"] {
        assert!(!sent.contains(secret), "{secret} left the computer: {sent}");
    }
    assert!(body["text"].as_str().unwrap().contains("[redacted]"), "{sent}");
    assert!(body["alerts"][0]["msg"].as_str().unwrap().contains("[redacted]"), "{sent}");
    assert!(body["alerts"][0]["title"].as_str().unwrap().contains("[redacted]"), "{sent}");
    assert!(body["alerts"][0]["name"].as_str().unwrap().contains("[redacted]"), "{sent}");
    // The ledger stays on the computer and keeps what the session said.
    assert_eq!(bench.ledger()[0].msg.as_deref(), Some("paste sk-live-0123456789abcdef here"));
}

#[tokio::test]
async fn the_line_of_a_channel_target_is_the_line_of_a_terminal_target_and_is_not_redacted_where_the_webhook_is()
 {
    // Decided: the redaction is for what leaves this computer. A `terminal`
    // and a `channel` target are an agent of the owner on this computer,
    // which can read the same session unredacted through the local
    // entrances, so both get the line as the session said it. A later
    // change of either is a decision, and this test is where it shows.
    let mut bench = Bench::new();
    bench.webhook(ADDRESS, &URGENT, None);
    bench.channel("desk", &URGENT);
    let boss = bench.agent("boss", Some("idle"));
    bench.terminal(&boss, &URGENT);
    let session = bench.agent("deploy", Some("working"));
    bench.look().await;
    bench.status(
        &session,
        json!({"state": "blocked", "kind": "auth", "msg": "paste sk-live-0123456789abcdef here"}),
    );
    bench.look().await;

    let secret = "sk-live-0123456789abcdef";
    let body = bench.webhooks.bodies().remove(0);
    assert!(!body.to_string().contains(secret), "the webhook body leaked it: {body}");
    assert!(body["alerts"][0]["msg"].as_str().unwrap().contains("[redacted]"), "{body}");

    let typed = bench.typed(&boss);
    let handed = bench.channels.handed();
    assert_eq!((typed.len(), handed.len()), (1, 1), "{typed:?} {handed:?}");
    assert_eq!(handed[0].0, "desk");
    assert_eq!(handed[0].1, typed[0], "one line for both targets that read on this computer");
    assert!(handed[0].1.contains(secret) && !handed[0].1.contains("[redacted]"), "{}", handed[0].1);
}

#[tokio::test]
async fn nothing_leaves_while_the_redaction_cannot_be_prepared() {
    let mut bench = Bench::new();
    let target = bench.webhook(ADDRESS, &URGENT, None);
    bench
        .store
        .update_settings(|settings| settings.redaction.extra_patterns = vec!["(".to_string()])
        .unwrap();
    let session = bench.agent("api", Some("working"));
    bench.look().await;
    bench.status(&session, permission());
    bench.pass(6).await;
    assert_eq!(bench.webhooks.count(), 0);
    assert_eq!(bench.target(&target.target_id).unwrap().last_error, Some(DeliveryError::Failed));
    assert!(bench.journal.all().iter().any(|line| line.contains("redaction")), "{:?}", bench.journal.all());
    // Not dropped: it goes out once the setting is fixed.
    bench.store.update_settings(|settings| settings.redaction.extra_patterns.clear()).unwrap();
    bench.pass(30).await;
    assert_eq!(bench.webhooks.count(), 1);
}

#[tokio::test]
async fn a_redaction_that_cannot_be_prepared_stops_the_webhook_and_neither_the_terminal_nor_the_channel_target()
 {
    // The documents say that a local target does not gain the failure of a
    // redaction that cannot be prepared: it is the webhook's alone.
    let mut bench = Bench::new();
    let webhook = bench.webhook(ADDRESS, &URGENT, None);
    let channel = bench.channel("desk", &URGENT);
    let boss = bench.agent("boss", Some("idle"));
    let terminal = bench.terminal(&boss, &URGENT);
    bench
        .store
        .update_settings(|settings| settings.redaction.extra_patterns = vec!["(".to_string()])
        .unwrap();
    let session = bench.agent("api", Some("working"));
    bench.look().await;
    bench.status(&session, permission());
    bench.pass(6).await;
    assert_eq!(bench.webhooks.count(), 0);
    assert_eq!(bench.target(&webhook.target_id).unwrap().last_error, Some(DeliveryError::Failed));
    assert_eq!(bench.typed(&boss).len(), 1, "the terminal target was typed");
    assert_eq!(bench.channels.handed().len(), 1, "the channel target was handed the line");
    for target in [terminal, channel] {
        let now = bench.target(&target.target_id).unwrap();
        assert_eq!((now.last_error, now.last_ok_at.is_some()), (None, true));
    }
}

// ---- secrets, since, housekeeping ---------------------------------------------------

#[tokio::test]
async fn the_key_and_the_address_appear_in_nothing_the_watcher_writes_or_prints() {
    let mut bench = Bench::new();
    let target = bench.webhook(ADDRESS, &ALL, Some(KEY));
    bench.webhooks.fail(ADDRESS, DeliveryError::Http4xx);
    let session = bench.agent("api", Some("working"));
    bench.look().await;
    let finishing = bench.agent("docs", Some("working"));
    bench.look().await;
    bench.status(&session, permission());
    bench.state(&finishing, "done");
    bench.look().await;
    bench.pass(700).await;
    assert!(bench.webhooks.count() > 5);

    let data = bench.store.data_dir();
    let mut written = String::new();
    for file in ["alerts.jsonl", "history.jsonl", "marks.json"] {
        written.push_str(&std::fs::read_to_string(data.join(file)).unwrap_or_default());
    }
    let printed = format!(
        "{:?} {:?} {:?} {:?} {:?} {:?}",
        bench.journal.all(),
        bench.watcher,
        bench.senders,
        bench.webhooks.requests(),
        bench.target(&target.target_id),
        serde_json::to_string(&bench.store.alert_targets().unwrap()).unwrap(),
    );
    let bodies = format!("{:?}", bench.webhooks.bodies());
    for (place, text) in [("files", &written), ("debug output", &printed), ("bodies", &bodies)] {
        assert!(!text.contains(KEY), "the key is in the {place}: {text}");
        assert!(!text.contains("path-token-9f3k"), "the address is in the {place}: {text}");
    }
    // Only "present": the listing says so and nothing more.
    assert!(printed.contains("has_key"), "{printed}");
    assert!(!bench.journal.all().is_empty(), "there was something to write down");
}

#[tokio::test]
async fn looking_keeps_the_since_times_current() {
    let mut bench = Bench::new();
    let session = bench.agent("api", Some("working"));
    bench.look().await;
    assert_eq!(bench.context.since().since(&session), None, "seen for the first time");
    bench.pass(7).await;
    bench.status(&session, permission());
    bench.look().await;
    assert_eq!(bench.context.since().since(&session), Some(at("2026-03-01T10:00:07Z")));
    bench.pass(30).await;
    assert_eq!(bench.context.since().since(&session), Some(at("2026-03-01T10:00:07Z")));
}

#[tokio::test]
async fn alerts_older_than_the_retention_leave_the_ledger() {
    let mut bench = Bench::new();
    let old = NewAlert {
        at: at("2026-01-01T00:00:00Z"),
        kind: AlertKind::Done,
        wait_kind: None,
        id: "t9".to_string(),
        host: HOST.to_string(),
        name: None,
        title: None,
        msg: None,
        turn: Some(1),
        reminder: false,
        after_restart: false,
    };
    bench.store.append_alert(old.clone()).unwrap();
    bench.store.append_alert(NewAlert { at: at("2026-02-20T00:00:00Z"), ..old.clone() }).unwrap();
    bench.look().await;
    let seqs: Vec<u64> = bench.ledger().iter().map(|alert| alert.seq).collect();
    assert_eq!(seqs, [2], "30 days by default");
    // The setting decides, and it is looked at again every hour.
    bench.store.update_settings(|settings| settings.alerts.retention_days = 5).unwrap();
    bench.clock.advance(Duration::from_secs(3599));
    bench.look().await;
    assert_eq!(bench.ledger().len(), 1);
    bench.clock.advance(Duration::from_secs(1));
    bench.look().await;
    assert!(bench.ledger().is_empty());
    assert_eq!(bench.store.last_alert_seq().unwrap(), 2, "the numbers go on from where they were");
}

#[tokio::test]
async fn a_sender_that_breaks_is_a_failed_delivery_and_not_the_end_of_the_watcher() {
    struct Broken;
    impl tenawa_alerts::WebhookSender for Broken {
        fn post(
            &self,
            _request: tenawa_alerts::WebhookRequest,
        ) -> tenawa_tools::BoxFuture<'_, Result<(), DeliveryError>> {
            Box::pin(async { panic!("the sender broke") })
        }
    }
    let mut bench = Bench::new();
    let target = bench.webhook(ADDRESS, &URGENT, None);
    bench.senders.webhook = Arc::new(Broken);
    bench.restart();
    let session = bench.agent("api", Some("working"));
    bench.look().await;
    bench.status(&session, permission());
    bench.pass(6).await;
    assert_eq!(bench.target(&target.target_id).unwrap().last_error, Some(DeliveryError::Failed));
    assert_eq!(bench.ledger().len(), 1);
}

// ---- the running watcher --------------------------------------------------------------

/// Let the running watcher take its turn (tokio's own time is paused and
/// only moves when a test sleeps).
async fn breathe() {
    tokio::time::sleep(Duration::from_millis(20)).await;
}

/// Move the clock of the rules and tokio's timers together.
async fn both_pass(bench: &Bench, seconds: u64) {
    bench.clock.advance(Duration::from_secs(seconds));
    tokio::time::sleep(Duration::from_secs(seconds)).await;
    breathe().await;
}

fn run(bench: &mut Bench) -> (tokio::sync::oneshot::Sender<()>, tokio::task::JoinHandle<()>) {
    let fresh = Watcher::new(bench.context.clone(), bench.senders.clone(), bench.journal.clone());
    let watcher = std::mem::replace(&mut bench.watcher, fresh);
    let (stop, stopped) = tokio::sync::oneshot::channel::<()>();
    let running = tokio::spawn(watcher.run(WatcherOptions::default(), async move {
        let _ = stopped.await;
    }));
    (stop, running)
}

#[tokio::test(start_paused = true)]
async fn the_running_watcher_follows_the_engine_and_ends_on_the_signal() {
    let mut bench = Bench::new();
    bench.webhook(ADDRESS, &ALL, None);
    let waiting = bench.agent("old", Some("blocked"));
    let session = bench.agent("api", Some("working"));
    let (stop, running) = run(&mut bench);
    breathe().await;
    // 9.4-4: what waited at the start.
    assert_eq!(bench.kinds(), [AlertKind::NeedsYou]);
    assert!(bench.ledger()[0].after_restart);
    assert_eq!(bench.ledger()[0].id, waiting);
    assert_eq!(bench.webhooks.count(), 1);

    // An engine change is acted on by itself.
    bench.status(&session, permission());
    breathe().await;
    assert_eq!(bench.webhooks.seqs(), [vec![1], vec![2]]);
    assert_eq!(bench.context.since().since(&session), Some(bench.clock.now()));

    // A change that cannot matter to an alert is not even looked at.
    let lists = bench.engine.calls_of("terminal.list").len();
    bench.engine.emit("size", Some(&session), json!({"cols": 120, "rows": 40}));
    bench.engine.emit("doc", None, json!({"name": "x", "version": 2}));
    breathe().await;
    assert_eq!(bench.engine.calls_of("terminal.list").len(), lists);
    bench.engine.emit("title", Some(&session), json!({"title": "new"}));
    breathe().await;
    assert_eq!(bench.engine.calls_of("terminal.list").len(), lists + 1);

    // What is due later is done when its time comes.
    bench.state(&session, "working");
    breathe().await;
    bench.state(&session, "done");
    breathe().await;
    assert_eq!(bench.webhooks.count(), 2);
    both_pass(&bench, 19).await;
    assert_eq!(bench.webhooks.count(), 2);
    both_pass(&bench, 1).await;
    assert_eq!(bench.webhooks.seqs(), [vec![1], vec![2], vec![3]]);

    // 9.4-5: lost and regained.
    bench.engine.set_down(true);
    breathe().await;
    bench.state(&session, "working");
    bench.state(&session, "error");
    both_pass(&bench, 40).await;
    assert_eq!(bench.webhooks.count(), 3, "nothing while nobody can look");
    bench.engine.set_down(false);
    breathe().await;
    assert_eq!(bench.kinds().last(), Some(&AlertKind::Error));
    assert_eq!(bench.webhooks.count(), 4);
    assert!(!bench.ledger().last().unwrap().after_restart);

    stop.send(()).unwrap();
    running.await.unwrap();
    // Stopped: nothing is followed any more.
    bench.state(&session, "working");
    bench.status(&session, permission());
    both_pass(&bench, 60).await;
    assert_eq!(bench.webhooks.count(), 4);
}

#[tokio::test(start_paused = true)]
async fn the_running_watcher_retries_on_its_own_and_picks_up_marks_without_an_engine_change() {
    let mut bench = Bench::new();
    bench.webhook(ADDRESS, &URGENT, None);
    bench.webhooks.fail(ADDRESS, DeliveryError::Http5xx);
    let session = bench.agent("api", Some("working"));
    let hidden = bench.agent("secret", Some("blocked"));
    bench.store.set_mark(Mark::Hidden, &hidden).unwrap();
    let (stop, running) = run(&mut bench);
    breathe().await;
    bench.status(&session, permission());
    breathe().await;
    assert_eq!(bench.webhooks.count(), 1);
    both_pass(&bench, 5).await;
    assert_eq!(bench.webhooks.count(), 2);
    both_pass(&bench, 10).await;
    assert_eq!(bench.webhooks.count(), 3);
    bench.webhooks.recover();
    both_pass(&bench, 20).await;
    assert_eq!(bench.webhooks.count(), 4);
    assert_eq!(bench.ledger().len(), 1);

    // A mark changes without the engine saying anything: seen at the next look.
    bench.store.clear_mark(Mark::Hidden, &hidden).unwrap();
    both_pass(&bench, 30).await;
    assert_eq!(bench.ledger().len(), 2);
    assert_eq!(bench.ledger()[1].id, hidden);
    stop.send(()).unwrap();
    running.await.unwrap();
}

#[tokio::test(start_paused = true)]
async fn an_alert_the_ledger_cannot_take_is_neither_dropped_nor_a_reason_to_spin() {
    let mut bench = Bench::new();
    bench.webhook(ADDRESS, &URGENT, None);
    bench.agent("api", Some("blocked"));
    // The ledger cannot be written: a folder stands where the file belongs.
    let ledger = bench.store.data_dir().join("alerts.jsonl");
    std::fs::create_dir(&ledger).unwrap();
    let (stop, running) = run(&mut bench);
    breathe().await;
    let before = bench.engine.calls_of("terminal.list").len();
    both_pass(&bench, 5).await;
    let looks = bench.engine.calls_of("terminal.list").len() - before;
    assert!((5..=12).contains(&looks), "it keeps trying, at a measured pace: {looks} looks in 5 s");
    assert_eq!(bench.webhooks.count(), 0, "nothing is sent without its number");
    let said = bench.journal.all().iter().filter(|line| line.contains("could not be written")).count();
    assert_eq!(said, 1, "{:?}", bench.journal.all());

    std::fs::remove_dir(&ledger).unwrap();
    both_pass(&bench, 1).await;
    assert_eq!(bench.kinds(), [AlertKind::NeedsYou]);
    assert_eq!(bench.webhooks.seqs(), [vec![1]]);
    stop.send(()).unwrap();
    running.await.unwrap();
}

// ---- 9.8 several computers ------------------------------------------------------

use common::FakeTerminals;
use std::sync::Mutex;
use tenawa_alerts::{Outlet, Report, Reported, Senders, SessionFacts, Standing};
use tenawa_session::{Audience, SessionState, WaitKind};

const MEMBER: &str = "mb";

fn member_facts(name: &str, state: SessionState, turn: u64) -> SessionFacts {
    SessionFacts {
        name: Some(name.to_string()),
        title: format!("{name} on mb"),
        wait_kind: (state == SessionState::Blocked).then_some(WaitKind::Question),
        state,
        msg: "which branch?".to_string(),
        turn,
        standing: Standing::Watched,
        muted: false,
        told_by_screen: false,
    }
}

fn picture(sessions: &[(&str, SessionFacts)]) -> Report {
    Report::Picture {
        host: MEMBER.to_string(),
        sessions: sessions
            .iter()
            .map(|(id, facts)| Reported { id: (*id).to_string(), facts: facts.clone(), was: None })
            .collect(),
        ended: Vec::new(),
        ended_shown: Vec::new(),
    }
}

impl Bench {
    /// Take in what the joined computer says and do everything that follows.
    async fn told(&mut self, report: Report) {
        self.watcher.take_in(report);
        self.watcher.settle().await;
    }
}

#[tokio::test]
async fn what_a_joined_computer_says_goes_into_the_one_ledger_with_the_one_line_of_numbers() {
    let mut bench = Bench::new();
    bench.webhook(ADDRESS, &ALL, None);
    let local = bench.agent("api", Some("working"));
    bench.look().await;
    bench.told(picture(&[("t1", member_facts("far", SessionState::Working, 1))])).await;
    assert!(bench.ledger().is_empty());

    bench.status(&local, permission());
    bench.look().await;
    bench.told(picture(&[("t1", member_facts("far", SessionState::Blocked, 1))])).await;
    let ledger = bench.ledger();
    assert_eq!(ledger.iter().map(|alert| alert.seq).collect::<Vec<_>>(), [1, 2], "one line of numbers");
    assert_eq!(
        ledger.iter().map(|alert| (alert.host.as_str(), alert.id.as_str())).collect::<Vec<_>>(),
        [(HOST, local.as_str()), (MEMBER, "t1")]
    );
    assert_eq!((ledger[1].kind, ledger[1].wait_kind.as_deref()), (AlertKind::NeedsYou, Some("question")));
    assert!(!ledger[1].after_restart, "seen happening");
    assert_eq!(bench.webhooks.seqs(), [vec![1], vec![2]], "each sent at once");
}

#[tokio::test]
async fn a_joined_computer_first_heard_from_is_looked_at_as_a_start() {
    let mut bench = Bench::new();
    bench.webhook(ADDRESS, &ALL, None);
    bench.agent("own", Some("working"));
    bench.look().await;
    bench
        .told(picture(&[
            ("t1", member_facts("waits", SessionState::Blocked, 1)),
            ("t2", member_facts("finished", SessionState::Done, 4)),
        ]))
        .await;
    bench.pass(30).await;
    let ledger = bench.ledger();
    assert_eq!(ledger.len(), 1, "a `done` found that way is not news");
    assert!(ledger[0].after_restart && ledger[0].kind == AlertKind::NeedsYou);
    // Its own sessions are never taken from a report: one that claims
    // something about this computer (a session that waits, one that ended)
    // starts and ends nothing here.
    let waits = Reported {
        id: "t77".to_string(),
        facts: member_facts("claimed", SessionState::Blocked, 1),
        was: None,
    };
    let ended = vec![("t78".to_string(), member_facts("claimed-end", SessionState::Working, 1))];
    let ended_shown = Vec::new();
    bench.told(Report::Picture { host: HOST.to_string(), sessions: vec![waits], ended, ended_shown }).await;
    bench.pass(60).await;
    assert_eq!(bench.ledger().len(), 1, "{:?}", bench.ledger());
}

#[tokio::test]
async fn a_joined_computer_out_of_reach_has_not_ended_its_sessions() {
    let mut bench = Bench::new();
    bench.webhook(ADDRESS, &ALL, None);
    bench.look().await;
    bench.told(picture(&[("t1", member_facts("far", SessionState::Working, 1))])).await;
    bench.told(Report::Unreachable { host: MEMBER.to_string() }).await;
    bench.pass(1200).await;
    assert!(bench.ledger().is_empty(), "no `exited` for a computer nobody can reach");

    // Back, and blocked meanwhile: said at once, as something that happened.
    bench.told(picture(&[("t1", member_facts("far", SessionState::Blocked, 1))])).await;
    let ledger = bench.ledger();
    assert_eq!(ledger.len(), 1);
    assert_eq!((ledger[0].kind, ledger[0].after_restart), (AlertKind::NeedsYou, false));
    assert_eq!(bench.webhooks.count(), 1);
}

#[tokio::test]
async fn what_ended_or_was_resolved_while_out_of_reach_is_said_by_the_rules_when_it_is_back() {
    let mut bench = Bench::new();
    bench.webhook(ADDRESS, &ALL, None);
    bench.look().await;
    bench
        .told(picture(&[
            ("t1", member_facts("resolved", SessionState::Working, 1)),
            ("t2", member_facts("ends", SessionState::Idle, 1)),
            ("t3", member_facts("finishes", SessionState::Working, 1)),
        ]))
        .await;
    bench.told(Report::Unreachable { host: MEMBER.to_string() }).await;
    bench.pass(600).await;

    // Meanwhile: t1 was blocked and answered again; t2 worked and ended;
    // t3 finished its turn; t4 came, waited and still waits.
    bench
        .told(Report::Picture {
            host: MEMBER.to_string(),
            sessions: vec![
                Reported {
                    id: "t1".into(),
                    facts: member_facts("resolved", SessionState::Working, 2),
                    was: None,
                },
                Reported {
                    id: "t3".into(),
                    facts: member_facts("finishes", SessionState::Done, 2),
                    was: None,
                },
                Reported { id: "t4".into(), facts: member_facts("waits", SessionState::Error, 1), was: None },
            ],
            ended: vec![("t2".to_string(), member_facts("ends", SessionState::Working, 2))],
            ended_shown: Vec::new(),
        })
        .await;
    let kinds =
        |bench: &Bench| bench.ledger().iter().map(|alert| (alert.id.clone(), alert.kind)).collect::<Vec<_>>();
    assert_eq!(
        kinds(&bench),
        [
            ("t2".to_string(), AlertKind::Exited),
            ("t3".to_string(), AlertKind::Done),
            ("t4".to_string(), AlertKind::Error)
        ],
        "nothing about the wait that was resolved"
    );
    assert_eq!(bench.webhooks.seqs(), [vec![3]], "the error at once");
    bench.pass(20).await;
    assert_eq!(bench.webhooks.seqs(), [vec![3], vec![1, 2]], "the exit and the done as one batch");
}

#[tokio::test]
async fn a_hidden_session_of_a_joined_computer_is_told_without_its_text_and_never_alerted_about() {
    let bench = Bench::new();
    bench.webhook(ADDRESS, &ALL, None);
    let secret = bench.agent("secret-work", Some("blocked"));
    bench.status(&secret, json!({"state": "blocked", "kind": "question", "msg": "the password is hunter2?"}));
    bench.store.set_mark(Mark::Hidden, &secret).unwrap();
    let rows = bench.context.this_computer().sessions(Audience::Inside).await.unwrap().rows;
    let told = SessionFacts::for_another_computer(&rows[0]);
    assert_eq!(
        told,
        SessionFacts {
            name: None,
            title: String::new(),
            state: SessionState::Blocked,
            wait_kind: None,
            msg: String::new(),
            turn: rows[0].turn,
            standing: Standing::Unwatched,
            muted: false,
            told_by_screen: false,
        }
    );
    // A session that is not hidden is told as it is.
    bench.store.clear_mark(Mark::Hidden, &secret).unwrap();
    let rows = bench.context.this_computer().sessions(Audience::Inside).await.unwrap().rows;
    assert_eq!(SessionFacts::for_another_computer(&rows[0]), SessionFacts::from_row(&rows[0]));

    // The main computer makes no alert of what it was told about the hidden one.
    let mut main = Bench::new();
    main.webhook(ADDRESS, &ALL, None);
    main.look().await;
    main.told(picture(&[("t1", told.clone())])).await;
    main.told(picture(&[("t1", SessionFacts { state: SessionState::Error, ..told.clone() })])).await;
    main.told(picture(&[])).await;
    main.pass(30).await;
    assert!(main.ledger().is_empty());
    assert_eq!(main.webhooks.count(), 0);
}

/// An outlet that keeps what it was handed.
#[derive(Default)]
struct Kept {
    pictures: Mutex<Vec<Vec<(String, SessionFacts)>>>,
    /// With each picture: the sessions that ended hidden.
    ended_hidden: Mutex<Vec<BTreeSet<String>>>,
    /// With each picture: the sessions that ended muted.
    ended_muted: Mutex<Vec<BTreeSet<String>>>,
    unknown: Mutex<u32>,
}

impl Outlet for Kept {
    fn picture(
        &self,
        sessions: Vec<(String, SessionFacts)>,
        ended_hidden: BTreeSet<String>,
        ended_muted: BTreeSet<String>,
    ) {
        self.pictures.lock().unwrap().push(sessions);
        self.ended_hidden.lock().unwrap().push(ended_hidden);
        self.ended_muted.lock().unwrap().push(ended_muted);
    }

    fn unknown(&self) {
        *self.unknown.lock().unwrap() += 1;
    }
}

#[tokio::test]
async fn the_watcher_of_a_joined_computer_decides_nothing_and_hands_every_look_on() {
    let mut bench = Bench::new();
    // Even with a target in its own files (left from before it joined).
    bench.webhook(ADDRESS, &ALL, None);
    let waits = bench.agent("waits", Some("blocked"));
    let hidden = bench.agent("hidden", Some("error"));
    bench.store.set_mark(Mark::Hidden, &hidden).unwrap();
    let kept = Arc::new(Kept::default());
    bench.watcher = Watcher::for_member(bench.context.clone(), bench.journal.clone(), kept.clone());

    bench.look().await;
    bench.pass(1000).await;
    assert!(bench.ledger().is_empty(), "no ledger on a joined computer");
    assert_eq!(bench.webhooks.count(), 0, "and nothing is sent from it");

    let pictures = kept.pictures.lock().unwrap().clone();
    let last = pictures.last().unwrap();
    assert_eq!(last.iter().map(|(id, _)| id.as_str()).collect::<Vec<_>>(), [waits.as_str(), hidden.as_str()]);
    assert_eq!((last[0].1.standing, &last[0].1.state), (Standing::Watched, &SessionState::Blocked));
    assert_eq!((last[1].1.standing, last[1].1.name.as_deref()), (Standing::Unwatched, None));

    // Its own marks are still its own to forget.
    bench.engine.finish(&hidden, 0);
    bench.engine.remove(&hidden).await.unwrap();
    assert_eq!(kept.ended_hidden.lock().unwrap().last().unwrap(), &BTreeSet::new());
    bench.look().await;
    assert!(bench.store.marked(Mark::Hidden).unwrap().is_empty());
    // It ended hidden, and that is said with the look in which it is gone:
    // nothing is ever told of the end of such a session.
    let ended_hidden = kept.ended_hidden.lock().unwrap().last().unwrap().clone();
    assert_eq!(ended_hidden, BTreeSet::from([hidden.clone()]));

    // An engine that is down: nobody can tell, and that is what is handed on.
    bench.engine.set_down(true);
    let before = kept.pictures.lock().unwrap().len();
    bench.look().await;
    assert_eq!(kept.pictures.lock().unwrap().len(), before);
    assert_eq!(*kept.unknown.lock().unwrap(), 1);
}

#[tokio::test]
async fn a_terminal_target_on_a_joined_computer_is_typed_into_through_it_and_ends_with_its_session() {
    let mut bench = Bench::new();
    let terminals = Arc::new(FakeTerminals::default());
    bench.senders = Senders {
        webhook: bench.webhooks.clone(),
        terminal: terminals.clone(),
        channel: bench.channels.clone(),
    };
    bench.restart();
    let target = bench.terminal("mb/t7", &URGENT);
    let local = bench.agent("api", Some("working"));
    bench.look().await;
    bench.told(picture(&[("t7", member_facts("boss", SessionState::Idle, 1))])).await;

    bench.status(&local, permission());
    bench.look().await;
    let typed = terminals.typed.lock().unwrap().clone();
    assert_eq!(typed.len(), 1);
    assert_eq!((typed[0].0.as_str(), typed[0].1.as_str()), (MEMBER, "t7"), "typed where the session lives");
    assert!(typed[0].2.contains("api"), "{}", typed[0].2);

    // A look at this computer's own sessions leaves the other computer's target alone.
    bench.pass(60).await;
    assert!(bench.target(&target.target_id).is_some());
    // Out of reach: the session has not ended, the target stays.
    bench.told(Report::Unreachable { host: MEMBER.to_string() }).await;
    bench.pass(60).await;
    assert!(bench.target(&target.target_id).is_some());
    // Missing from one picture (it may have been under way already): it stays.
    bench.told(picture(&[])).await;
    assert!(bench.target(&target.target_id).is_some());
    // Missing again: the session ended, and its target with it.
    bench.told(picture(&[])).await;
    assert!(bench.target(&target.target_id).is_none());
    assert!(bench.journal.all().iter().any(|line| line.contains("removed: its session ended")));
}

#[tokio::test]
async fn a_computer_that_left_takes_its_sessions_and_targets_with_it_without_an_alert() {
    let mut bench = Bench::new();
    bench.webhook(ADDRESS, &ALL, None);
    let target = bench.terminal("mb/t7", &URGENT);
    bench.look().await;
    bench
        .told(picture(&[
            ("t7", member_facts("boss", SessionState::Idle, 1)),
            ("t8", member_facts("busy", SessionState::Working, 1)),
        ]))
        .await;
    bench.told(Report::Forget { host: MEMBER.to_string() }).await;
    bench.pass(30).await;
    assert!(bench.ledger().is_empty(), "leaving is not an exit");
    assert!(bench.target(&target.target_id).is_none());
    // Should it join again, it is a computer heard from for the first time.
    bench.told(picture(&[("t8", member_facts("busy", SessionState::Blocked, 1))])).await;
    assert!(bench.ledger()[0].after_restart);
}

#[tokio::test(start_paused = true)]
async fn the_running_watcher_takes_in_what_joined_computers_say() {
    let mut bench = Bench::new();
    bench.webhook(ADDRESS, &URGENT, None);
    let inlet = bench.watcher.inlet();
    let watcher = std::mem::replace(
        &mut bench.watcher,
        Watcher::new(bench.context.clone(), bench.senders.clone(), bench.journal.clone()),
    );
    let (stop, stopped) = tokio::sync::oneshot::channel::<()>();
    let running = tokio::spawn(watcher.run(WatcherOptions::default(), async move {
        let _ = stopped.await;
    }));
    breathe().await;
    assert!(inlet.report(picture(&[("t1", member_facts("far", SessionState::Working, 1))])).await);
    assert!(inlet.report(picture(&[("t1", member_facts("far", SessionState::Blocked, 1))])).await);
    breathe().await;
    let ledger = bench.ledger();
    assert_eq!(ledger.len(), 1);
    assert_eq!((ledger[0].host.as_str(), ledger[0].kind), (MEMBER, AlertKind::NeedsYou));
    assert_eq!(bench.webhooks.count(), 1, "sent without waiting for the next look");
    stop.send(()).unwrap();
    running.await.unwrap();
    assert!(!inlet.report(picture(&[])).await, "nobody takes reports once the watcher has ended");
}

#[tokio::test]
async fn a_picture_that_is_said_twice_alerts_an_exit_once() {
    let mut bench = Bench::new();
    bench.webhook(ADDRESS, &ALL, None);
    bench.look().await;
    bench.told(picture(&[("t1", member_facts("ends", SessionState::Idle, 1))])).await;
    let again = Report::Picture {
        host: MEMBER.to_string(),
        sessions: Vec::new(),
        ended: vec![("t1".to_string(), member_facts("ends", SessionState::Working, 2))],
        ended_shown: Vec::new(),
    };
    bench.told(again.clone()).await;
    bench.told(again).await;
    bench.pass(30).await;
    assert_eq!(bench.kinds(), [AlertKind::Exited]);
    assert_eq!(bench.webhooks.count(), 1);
}

#[tokio::test(start_paused = true)]
async fn the_reports_that_wait_for_the_watcher_are_bounded() {
    let mut bench = Bench::new();
    let inlet = bench.watcher.inlet();
    // Nobody takes them: this many fit, and whoever hands in one more waits.
    for _ in 0..64 {
        let handed = tokio::time::timeout(Duration::from_secs(1), inlet.report(picture(&[]))).await;
        assert_eq!(handed, Ok(true));
    }
    let one_more = tokio::time::timeout(Duration::from_secs(60), inlet.report(picture(&[]))).await;
    assert!(one_more.is_err(), "the 65th waits for room instead of growing memory");
}

// ---- hidden through the service: known as hidden from that moment -----------------

#[tokio::test]
async fn a_session_that_was_hidden_and_ended_before_any_look_is_not_said_to_have_ended() {
    let mut bench = Bench::new();
    bench.webhook(ADDRESS, &ALL, None);
    let secret = bench.agent("secretproject", Some("working"));
    let open = bench.agent("open", Some("working"));
    bench.look().await;
    let this = bench.context.this_computer().clone();

    // Hidden through the service, ended, and its mark forgotten by another
    // job, all before the watcher looked again.
    bench.store.set_mark(Mark::Hidden, &secret).unwrap();
    this.note_hidden(&secret, true);
    for session in [&secret, &open] {
        bench.engine.finish(session, 1);
        bench.engine.remove(session).await.unwrap();
    }
    bench.store.clear_mark(Mark::Hidden, &secret).unwrap();
    bench.look().await;
    bench.pass(60).await;
    let ledger = bench.ledger();
    assert_eq!(ledger.len(), 1, "{ledger:?}");
    assert_eq!((ledger[0].kind, ledger[0].id.as_str()), (AlertKind::Exited, open.as_str()));
}

#[tokio::test]
async fn what_was_hidden_stays_known_when_the_watcher_could_not_look() {
    let mut bench = Bench::new();
    bench.webhook(ADDRESS, &ALL, None);
    let secret = bench.agent("secretproject", Some("working"));
    bench.look().await;
    let this = bench.context.this_computer().clone();
    bench.store.set_mark(Mark::Hidden, &secret).unwrap();
    this.note_hidden(&secret, true);

    // The engine is down at the next look: nobody can tell anything.
    bench.engine.set_down(true);
    bench.look().await;
    bench.engine.set_down(false);
    // It ends, and its mark is forgotten, before the look after that.
    bench.engine.finish(&secret, 1);
    bench.engine.remove(&secret).await.unwrap();
    bench.store.clear_mark(Mark::Hidden, &secret).unwrap();
    bench.look().await;
    bench.pass(60).await;
    assert!(bench.ledger().is_empty(), "{:?}", bench.ledger());
}

/// A delivery that lands, and a report of a joined computer, end in `act`
/// without a look, and the engine may be down: a session that was hidden
/// through the service since the last look must be known as hidden there
/// all the same. What waits to be said about it is not said: a batch that
/// is due, and a wait whose try waits.
#[tokio::test]
async fn what_waits_about_a_session_hidden_since_the_last_look_is_not_said_when_the_watcher_acts_without_one()
{
    let mut bench = Bench::new();
    bench.webhook(ADDRESS, &ALL, None);
    let secret_done = bench.agent("secret-done", Some("working"));
    let open_done = bench.agent("open-done", Some("working"));
    let secret_wait = bench.agent("secret-wait", Some("working"));
    let open_wait = bench.agent("open-wait", Some("working"));
    bench.look().await;
    bench.webhooks.fail(ADDRESS, DeliveryError::Http5xx);
    for session in [&secret_done, &open_done] {
        bench.state(session, "done");
    }
    for session in [&secret_wait, &open_wait] {
        bench.status(session, permission());
    }
    bench.look().await;
    // The two waits were tried at once and failed: their next try waits. The
    // two `done` are collected, for 20 s.
    let tried = bench.webhooks.count();
    assert_eq!(tried, 2, "{:?}", bench.webhooks.bodies());

    // Both secret ones are hidden through the service; the engine is down,
    // so that no look could tell; and the time of the batch and of the
    // next try is over. Acting is all that happens.
    bench.webhooks.recover();
    let this = bench.context.this_computer().clone();
    for session in [&secret_done, &secret_wait] {
        bench.store.set_mark(Mark::Hidden, session).unwrap();
        this.note_hidden(session, true);
    }
    bench.engine.set_down(true);
    bench.clock.advance(Duration::from_secs(25));
    bench.watcher.settle().await;

    let requests = bench.webhooks.requests();
    let mut said: Vec<&str> = requests[tried..]
        .iter()
        .flat_map(|request| request.body["alerts"].as_array().unwrap())
        .map(|alert| alert["id"].as_str().unwrap())
        .collect();
    said.sort_unstable();
    let mut open = [open_done.as_str(), open_wait.as_str()];
    open.sort_unstable();
    assert_eq!(said, open, "only what is not hidden goes out: {:?}", bench.webhooks.bodies());
    // The look is the one that takes them: acting only looked at them.
    assert_eq!(this.hidden_since_peek(), BTreeSet::from([secret_done.clone(), secret_wait.clone()]));
    // And nothing comes of it later, when the engine is back.
    let sent = bench.webhooks.count();
    bench.engine.set_down(false);
    bench.pass(1000).await;
    let requests = bench.webhooks.requests();
    let later: Vec<&str> = requests[sent..]
        .iter()
        .flat_map(|request| request.body["alerts"].as_array().unwrap())
        .map(|alert| alert["id"].as_str().unwrap())
        .filter(|id| *id == secret_done || *id == secret_wait)
        .collect();
    assert!(later.is_empty(), "{later:?}");
}

/// A clock that runs a hook at every reading, until the hook says it is done:
/// what happens "at that moment" in a test is what the hook does when the
/// code under test asks for the time.
struct HookedClock {
    inner: Arc<ManualClock>,
    hook: Mutex<Option<Box<dyn FnMut() -> bool + Send>>>,
}

impl HookedClock {
    fn new(inner: Arc<ManualClock>) -> HookedClock {
        HookedClock { inner, hook: Mutex::new(None) }
    }

    /// From the next reading on, `hook` runs at every reading until it
    /// returns `true`.
    fn arm(&self, hook: impl FnMut() -> bool + Send + 'static) {
        *self.hook.lock().unwrap() = Some(Box::new(hook));
    }
}

impl Clock for HookedClock {
    fn now(&self) -> DateTime<Utc> {
        // The hook runs outside the lock: it may do anything but must not
        // be stuck on this clock.
        let armed = self.hook.lock().unwrap().take();
        if let Some(mut hook) = armed
            && !hook()
        {
            *self.hook.lock().unwrap() = Some(hook);
        }
        self.inner.now()
    }
}

/// A bench whose watcher reads its time from a [`HookedClock`] over the
/// bench's own clock.
fn hooked(bench: &Bench) -> (Arc<HookedClock>, ToolContext, Watcher) {
    let clock = Arc::new(HookedClock::new(bench.clock.clone()));
    let shared: Arc<dyn Engine> = Arc::new(bench.engine.clone());
    let context = ToolContext::new(shared, bench.store.clone(), AgentSet::builtin(), HOST, clock.clone());
    let watcher = Watcher::new(context.clone(), bench.senders.clone(), bench.journal.clone());
    (clock, context, watcher)
}

/// Let a delivery that was started run.
async fn let_deliveries_run() {
    for _ in 0..20 {
        tokio::task::yield_now().await;
    }
}

/// What reached the webhook after `from` requests: the session of every
/// alert of every request, and how many requests carried no alert at all.
fn webhook_since(bench: &Bench, from: usize) -> (Vec<String>, usize) {
    let requests = bench.webhooks.requests();
    let mut ids = Vec::new();
    let mut empty = 0;
    for request in &requests[from..] {
        let alerts = request.body["alerts"].as_array().cloned().unwrap_or_default();
        empty += usize::from(alerts.is_empty());
        ids.extend(alerts.iter().map(|alert| alert["id"].as_str().unwrap().to_string()));
    }
    (ids, empty)
}

/// One `act` writes an alert to the ledger (the disk) and, in the same
/// round, starts a delivery that `work` gave in the same vector. A session
/// hidden through the service at the moment that delivery starts is not said
/// about, and what is said about another session goes out. (The delivery of
/// a collected `done` is the one that shows it. Here the decider calls back
/// a delivery of the immediate class that is under way when the next round of
/// the same `act` comes, and the task of a started one has not run yet in this
/// single-threaded test, so a `needs_you` that is not taken out looks the
/// same as one that is. In the service the started task may send before the
/// call-back comes: the taking-out is what protects.)
#[tokio::test]
async fn a_delivery_about_a_session_hidden_when_it_starts_is_not_sent_and_the_others_are() {
    let bench = Bench::new();
    bench.webhook(ADDRESS, &ALL, None);
    let hidden = bench.agent("secret-done", Some("working"));
    let open = bench.agent("open-wait", Some("working"));
    let (clock, context, mut watcher) = hooked(&bench);
    watcher.look().await;
    // The secret session is done: its alert is in the ledger, and collected
    // for 20 s with the others of its kind.
    bench.state(&hidden, "done");
    watcher.look().await;
    watcher.settle().await;
    assert_eq!(bench.ledger().len(), 1);
    assert_eq!(bench.webhooks.count(), 0, "a `done` is collected for 20 s");
    // The time of the collected message is over, and the other session turns
    // blocked: this act records its alert and would send the collected message
    // in the same round.
    bench.clock.advance(Duration::from_secs(25));
    bench.status(&open, permission());
    watcher.look().await;

    // The secret session is hidden at the reading of the clock that comes
    // once the ledger holds the second alert: the reading that starts the
    // collected message.
    let fired = Arc::new(AtomicBool::new(false));
    let (store, this, session, done) =
        (bench.store.clone(), context.this_computer().clone(), hidden.clone(), fired.clone());
    clock.arm(move || {
        if store.last_alert_seq().unwrap() < 2 {
            return false;
        }
        store.set_mark(Mark::Hidden, &session).unwrap();
        this.note_hidden(&session, true);
        done.store(true, Ordering::SeqCst);
        true
    });
    watcher.act().await;
    let_deliveries_run().await;
    assert!(fired.load(Ordering::SeqCst), "the session was hidden while the watcher acted");
    watcher.settle().await;
    let_deliveries_run().await;
    bench.clock.advance(Duration::from_secs(60));
    watcher.look().await;
    watcher.settle().await;
    let_deliveries_run().await;

    assert_eq!(bench.ledger().len(), 2, "{:?}", bench.ledger());
    let (said, empty) = webhook_since(&bench, 0);
    assert_eq!(
        said,
        std::slice::from_ref(&open),
        "only the other session is said about: {:?}",
        bench.webhooks.bodies()
    );
    assert_eq!(empty, 0, "a delivery with nothing in it is not made");
}

/// Two sessions are done and their alerts are collected into one message; one
/// of them is hidden at the reading of the clock that starts the delivery:
/// what is about the other one is still delivered, once. (That the hidden
/// one is not said about is the business of the test above.)
#[tokio::test]
async fn the_alert_of_the_open_session_in_a_collected_message_is_delivered_once_when_the_other_is_hidden() {
    let bench = Bench::new();
    bench.webhook(ADDRESS, &ALL, None);
    let hidden = bench.agent("secret-done", Some("working"));
    let open = bench.agent("open-done", Some("working"));
    let waiting = bench.agent("open-wait", Some("working"));
    let (clock, context, mut watcher) = hooked(&bench);
    watcher.look().await;
    for session in [&hidden, &open] {
        bench.state(session, "done");
    }
    watcher.look().await;
    watcher.settle().await;
    assert_eq!(bench.ledger().len(), 2);
    assert_eq!(bench.webhooks.count(), 0, "a `done` is collected for 20 s");
    // The time of the collected message is over, and a third session turns
    // blocked: this act records its alert and would send the message in the
    // same round.
    bench.clock.advance(Duration::from_secs(25));
    bench.status(&waiting, permission());
    watcher.look().await;

    let (store, this, session) = (bench.store.clone(), context.this_computer().clone(), hidden.clone());
    clock.arm(move || {
        if store.last_alert_seq().unwrap() < 3 {
            return false;
        }
        store.set_mark(Mark::Hidden, &session).unwrap();
        this.note_hidden(&session, true);
        true
    });
    watcher.act().await;
    let_deliveries_run().await;
    watcher.settle().await;
    let_deliveries_run().await;

    let (said, _) = webhook_since(&bench, 0);
    let times = said.iter().filter(|id| **id == open).count();
    assert_eq!(times, 1, "{:?}", bench.webhooks.bodies());
}

/// The id of a session is its address on its own computer, and two computers
/// have the same addresses (`t1` is on both): an alert of a joined computer's
/// session carries the id as that computer knows it. A local session that is
/// hidden at the moment a delivery starts takes out only the alerts of this
/// computer, so the visible session of the joined one is still said about.
#[tokio::test]
async fn the_alert_of_a_joined_computers_session_is_delivered_when_a_local_session_with_its_id_is_hidden() {
    let bench = Bench::new();
    bench.webhook(ADDRESS, &URGENT, None);
    let local = bench.agent("api", Some("working"));
    assert_eq!(local, "t1", "the joined computer's session below has the same id");
    let (clock, context, mut watcher) = hooked(&bench);
    watcher.look().await;
    watcher.take_in(picture(&[("t1", member_facts("far", SessionState::Working, 1))]));
    watcher.settle().await;
    watcher.take_in(picture(&[("t1", member_facts("far", SessionState::Blocked, 1))]));

    // The local session `t1` is hidden at the reading of the clock that comes
    // once the ledger holds the alert of the joined computer's `t1`.
    let fired = Arc::new(AtomicBool::new(false));
    let (store, this, session, done) =
        (bench.store.clone(), context.this_computer().clone(), local.clone(), fired.clone());
    clock.arm(move || {
        if store.last_alert_seq().unwrap() == 0 {
            return false;
        }
        store.set_mark(Mark::Hidden, &session).unwrap();
        this.note_hidden(&session, true);
        done.store(true, Ordering::SeqCst);
        true
    });
    watcher.act().await;
    let_deliveries_run().await;
    watcher.settle().await;
    let_deliveries_run().await;
    assert!(fired.load(Ordering::SeqCst), "the local session was hidden while the watcher acted");

    let delivered = bench.webhooks.bodies().iter().any(|body| {
        body["alerts"].as_array().unwrap().iter().any(|alert| alert["host"] == MEMBER && alert["id"] == "t1")
    });
    assert!(delivered, "{:?}", bench.webhooks.bodies());
}

/// Only a look takes the set of sessions hidden through the service since the
/// last look (`act` only looks at it): once the look has fed what it saw, the
/// set is empty.
#[tokio::test]
async fn a_look_takes_the_set_of_sessions_hidden_since_the_last_look() {
    let mut bench = Bench::new();
    let session = bench.agent("api", Some("working"));
    bench.look().await;
    let this = bench.context.this_computer().clone();
    bench.store.set_mark(Mark::Hidden, &session).unwrap();
    this.note_hidden(&session, true);
    assert_eq!(this.hidden_since_peek(), BTreeSet::from([session.clone()]));
    bench.look().await;
    assert!(this.hidden_since_peek().is_empty(), "{:?}", this.hidden_since_peek());
}

/// What `act` is told before it works is what keeps a reminder from being
/// born (and written to the ledger) about a session hidden through the
/// service since the last look: the check right before a delivery starts
/// comes after the ledger was written.
#[tokio::test]
async fn no_reminder_is_born_about_a_session_hidden_since_the_last_look_when_the_watcher_acts_without_one() {
    let mut bench = Bench::new();
    bench.webhook(ADDRESS, &ALL, None);
    let session = bench.agent("secret-wait", Some("working"));
    bench.look().await;
    bench.status(&session, permission());
    bench.look().await;
    assert_eq!((bench.ledger().len(), bench.webhooks.count()), (1, 1));

    // Hidden through the service; the engine is down, so that no look could
    // tell; the time of the reminder (15 minutes after the first delivery) is
    // over. Acting is all that happens.
    let this = bench.context.this_computer().clone();
    bench.store.set_mark(Mark::Hidden, &session).unwrap();
    this.note_hidden(&session, true);
    bench.engine.set_down(true);
    bench.clock.advance(Duration::from_secs(16 * 60));
    bench.watcher.settle().await;

    assert_eq!(bench.ledger().len(), 1, "no reminder about it: {:?}", bench.ledger());
    assert_eq!(bench.webhooks.count(), 1);
}

/// The session hidden when a delivery starts is shown again before the next
/// `act` and the next look: the decider was told it was hidden, so showing it
/// again makes a new alert. (Not told, its delivery would stay in flight for
/// ever and nothing new would be born.)
#[tokio::test]
async fn a_session_hidden_when_its_delivery_starts_and_shown_again_makes_a_new_alert() {
    let bench = Bench::new();
    bench.webhook(ADDRESS, &URGENT, None);
    let session = bench.agent("api", Some("working"));
    let (clock, context, mut watcher) = hooked(&bench);
    watcher.look().await;
    bench.status(&session, permission());
    watcher.look().await;

    let (store, this, id) = (bench.store.clone(), context.this_computer().clone(), session.clone());
    clock.arm(move || {
        if store.last_alert_seq().unwrap() == 0 {
            return false;
        }
        store.set_mark(Mark::Hidden, &id).unwrap();
        this.note_hidden(&id, true);
        true
    });
    watcher.act().await;
    let_deliveries_run().await;
    // Shown again before anything looked.
    bench.store.clear_mark(Mark::Hidden, &session).unwrap();
    context.this_computer().note_hidden(&session, false);
    bench.clock.advance(Duration::from_secs(1));
    watcher.look().await;
    watcher.settle().await;
    let_deliveries_run().await;

    let ledger = bench.ledger();
    assert!(ledger.iter().any(|alert| alert.seq == 2 && alert.id == session), "{ledger:?}");
    let delivered_second = bench.webhooks.bodies().iter().any(|body| {
        body["alerts"]
            .as_array()
            .unwrap()
            .iter()
            .any(|alert| alert["seq"] == 2 && alert["id"] == session.as_str())
    });
    assert!(delivered_second, "{:?}", bench.webhooks.bodies());
}

#[tokio::test]
async fn the_watcher_of_a_joined_computer_says_which_sessions_ended_hidden_also_without_their_marks() {
    let mut bench = Bench::new();
    let secret = bench.agent("secretproject", Some("working"));
    let kept = Arc::new(Kept::default());
    bench.watcher = Watcher::for_member(bench.context.clone(), bench.journal.clone(), kept.clone());
    bench.look().await;
    let this = bench.context.this_computer().clone();
    bench.store.set_mark(Mark::Hidden, &secret).unwrap();
    this.note_hidden(&secret, true);
    bench.engine.finish(&secret, 1);
    bench.engine.remove(&secret).await.unwrap();
    bench.store.clear_mark(Mark::Hidden, &secret).unwrap();
    bench.look().await;
    let ended_hidden = kept.ended_hidden.lock().unwrap().last().unwrap().clone();
    assert_eq!(ended_hidden, BTreeSet::from([secret]));
}

#[tokio::test]
async fn the_watcher_of_a_joined_computer_says_which_sessions_ended_muted() {
    let mut bench = Bench::new();
    let muted = bench.agent("muted", Some("working"));
    let lives = bench.agent("lives", Some("working"));
    let loud = bench.agent("loud", Some("working"));
    let kept = Arc::new(Kept::default());
    bench.watcher = Watcher::for_member(bench.context.clone(), bench.journal.clone(), kept.clone());
    bench.look().await;
    assert_eq!(kept.ended_muted.lock().unwrap().last().unwrap(), &BTreeSet::new());
    // Both are muted after that look; one of them ends, and so does one
    // that is not muted.
    bench.store.set_mark(Mark::Muted, &muted).unwrap();
    bench.store.set_mark(Mark::Muted, &lives).unwrap();
    bench.engine.finish(&muted, 1);
    bench.engine.finish(&loud, 1);
    bench.look().await;
    let ended_muted = kept.ended_muted.lock().unwrap().last().unwrap().clone();
    assert_eq!(ended_muted, BTreeSet::from([muted]), "muted, and not in the list any more");
    assert_eq!(bench.store.marked(Mark::Muted).unwrap(), BTreeSet::from([lives]));
    // Said with the look that found the end, and not again.
    bench.look().await;
    assert_eq!(kept.ended_muted.lock().unwrap().last().unwrap(), &BTreeSet::new());
}

#[tokio::test]
async fn a_session_name_is_typed_into_a_terminal_target_without_its_control_characters() {
    let mut bench = Bench::new();
    let boss = bench.agent("boss", Some("idle"));
    bench.terminal(&boss, &ALL);
    // An escape sequence, an interrupt and a tab in the name of a session.
    let worker = bench.agent("api\u{1b}[2J\u{3}\tx", Some("working"));
    bench.look().await;
    bench.status(&worker, permission());
    bench.look().await;
    assert_eq!(
        bench.typed(&boss),
        [format!(
            "[tenawa alert] needs you (permission) · api [2J x · {HOST}/{worker}: wants to run a command"
        )]
    );
}

// ---- what keeps alerts from going out is a trouble, until it is over ----------------

/// The one line among `lines` that holds `text`.
fn the_one(lines: &[String], text: &str) -> String {
    let with: Vec<&String> = lines.iter().filter(|line| line.contains(text)).collect();
    assert_eq!(with.len(), 1, "one line with `{text}` in {lines:?}");
    with[0].clone()
}

#[tokio::test]
async fn a_ledger_that_cannot_be_written_is_a_trouble_until_it_can_be_written_again() {
    let mut bench = Bench::new();
    bench.webhook(ADDRESS, &URGENT, None);
    bench.agent("api", Some("blocked"));
    // The ledger cannot be written: a folder stands where the file belongs.
    let ledger = bench.store.data_dir().join("alerts.jsonl");
    std::fs::create_dir(&ledger).unwrap();
    bench.pass(5).await;
    let trouble = the_one(&bench.journal.troubles(), "could not be written to the ledger");
    assert!(bench.journal.over().is_empty(), "{:?}", bench.journal.over());

    std::fs::remove_dir(&ledger).unwrap();
    bench.pass(1).await;
    assert_eq!(bench.kinds(), [AlertKind::NeedsYou], "written now");
    assert!(bench.journal.over().is_empty(), "it was still so in the last round");
    bench.pass(1).await;
    assert_eq!(bench.journal.over(), [trouble], "a round without it: over");
    bench.pass(5).await;
    assert_eq!((bench.journal.troubles().len(), bench.journal.over().len()), (1, 1), "said once each");
}

#[tokio::test]
async fn a_redaction_pattern_that_is_not_valid_is_a_trouble_from_the_first_look_until_it_is_fixed() {
    let mut bench = Bench::new();
    bench
        .store
        .update_settings(|settings| settings.redaction.extra_patterns = vec!["(".to_string()])
        .unwrap();
    // No target and no alert: nothing is to be sent, and it is known all the same.
    bench.look().await;
    let trouble = the_one(&bench.journal.troubles(), "redaction pattern");
    bench.pass(10).await;
    assert_eq!(bench.journal.troubles().len(), 1, "one trouble for as long as it lasts");
    assert!(
        bench.journal.over().is_empty(),
        "not over while the pattern is there: {:?}",
        bench.journal.over()
    );

    bench.store.update_settings(|settings| settings.redaction.extra_patterns.clear()).unwrap();
    bench.pass(2).await;
    assert_eq!(bench.journal.over(), [trouble]);
}

#[tokio::test]
async fn targets_that_cannot_be_read_are_a_trouble_until_they_can() {
    let mut bench = Bench::new();
    bench.webhook(ADDRESS, &URGENT, None);
    bench.look().await;
    let file = bench.store.data_dir().join("alert-targets.json");
    let good = std::fs::read(&file).unwrap();
    std::fs::write(&file, "{ not what tenawa wrote").unwrap();
    bench.pass(3).await;
    let trouble = the_one(&bench.journal.troubles(), "alert targets cannot be read");
    assert!(bench.journal.over().is_empty());
    std::fs::write(&file, good).unwrap();
    bench.pass(2).await;
    assert_eq!(bench.journal.over(), [trouble]);
}

#[tokio::test]
async fn marks_that_cannot_be_read_are_a_trouble_and_an_engine_that_is_down_is_not() {
    let mut bench = Bench::new();
    bench.agent("api", Some("working"));
    bench.look().await;
    // The engine is down: said, and no trouble of the alerts (the engine's
    // state is shown where the engine is shown).
    bench.engine.set_down(true);
    bench.pass(3).await;
    assert!(bench.journal.all().iter().any(|line| line.contains("cannot be listed")));
    assert!(bench.journal.troubles().is_empty(), "{:?}", bench.journal.troubles());
    bench.engine.set_down(false);
    bench.pass(3).await;

    let file = bench.store.data_dir().join("marks.json");
    std::fs::write(&file, "{ not what tenawa wrote").unwrap();
    bench.pass(3).await;
    let trouble = the_one(&bench.journal.troubles(), "marks of this computer cannot be read");
    assert!(bench.journal.over().is_empty());
    std::fs::remove_file(&file).unwrap();
    bench.pass(2).await;
    assert_eq!(bench.journal.over(), [trouble]);
}

#[tokio::test]
async fn an_alert_target_of_an_unknown_kind_is_a_trouble_while_it_is_in_the_file_and_the_others_get_their_alerts()
 {
    let mut bench = Bench::new();
    bench.webhook(ADDRESS, &URGENT, None);
    let session = bench.agent("api", Some("working"));
    bench.look().await;
    assert!(bench.journal.troubles().is_empty());
    // A later version wrote an entry of a kind this one does not know.
    let file = bench.store.data_dir().join("alert-targets.json");
    let good = std::fs::read(&file).unwrap();
    let mut with_it: Value = serde_json::from_slice(&good).unwrap();
    with_it["targets"].as_array_mut().unwrap().push(json!({
        "target_id": "t_0000beef", "kind": "pigeon", "value": "loft-3", "kinds": ["needs_you"],
        "added_at": START, "added_by": "cli"
    }));
    std::fs::write(&file, serde_json::to_vec(&with_it).unwrap()).unwrap();
    bench.pass(3).await;
    let trouble = the_one(&bench.journal.troubles(), "a kind this version of tenawa does not know");
    assert!(!trouble.contains("loft-3") && !trouble.contains("pigeon"), "{trouble}");
    assert!(bench.journal.over().is_empty());

    // The target next to it is alerted as ever, and the entry stays where it is.
    bench.status(&session, permission());
    bench.pass(3).await;
    assert_eq!(bench.webhooks.count(), 1);
    assert!(bench.channels.handed().is_empty());
    let kept: Value = serde_json::from_slice(&std::fs::read(&file).unwrap()).unwrap();
    assert_eq!(kept["targets"][1], with_it["targets"][1], "a delivery was written down around it");
    assert_eq!(bench.journal.troubles(), std::slice::from_ref(&trouble), "said once for as long as it lasts");
    assert!(bench.journal.over().is_empty());

    // The entry is gone (a version that knows it removed it): over.
    std::fs::write(&file, good).unwrap();
    bench.pass(2).await;
    assert_eq!(bench.journal.over(), [trouble]);
}

// ---- a channel target ----------------------------------------------------------

#[tokio::test]
async fn a_channel_target_is_handed_the_alerts_it_chose_and_without_one_nothing_is_handed_over() {
    let mut bench = Bench::new();
    bench.webhook(ADDRESS, &ALL, None);
    let boss = bench.agent("boss", Some("idle"));
    bench.terminal(&boss, &ALL);
    let first = bench.agent("api", Some("working"));
    bench.look().await;
    // No channel target: alerts are born and sent, and none is handed to a name.
    bench.status(&first, permission());
    bench.look().await;
    assert_eq!(bench.webhooks.count(), 1);
    assert_eq!(bench.typed(&boss).len(), 1);
    assert!(bench.channels.handed().is_empty());

    // One is added: it gets what is born from now on, in the marked lines
    // a terminal target is typed.
    let target = bench.channel("desk", &URGENT);
    let second = bench.agent("web", Some("working"));
    bench.look().await;
    assert!(bench.channels.handed().is_empty(), "the wait that was there before is not told");
    bench.clock.advance(Duration::from_secs(7));
    bench.status(&second, permission());
    bench.look().await;
    let handed = bench.channels.handed();
    assert_eq!(handed.len(), 1, "{handed:?}");
    assert_eq!(handed[0].0, "desk");
    assert_eq!(
        handed[0].1,
        format!("[tenawa alert] needs you (permission) · web · {HOST}/{second}: wants to run a command")
    );
    let listed = bench.target(&target.target_id).unwrap();
    assert_eq!((listed.last_ok_at, listed.last_error), (Some(bench.clock_now()), None));
    // What it did not choose goes to the others only.
    bench.state(&second, "working");
    bench.look().await;
    bench.state(&second, "done");
    bench.pass(30).await;
    assert_eq!(bench.channels.handed().len(), 1);
    assert!(bench.webhooks.count() >= 3);
    // Its session-like name ends with no session: the target stays.
    bench.engine.finish(&boss, 0);
    bench.pass(3).await;
    let kinds: Vec<TargetKind> =
        bench.store.alert_targets().unwrap().iter().map(|target| target.kind).collect();
    assert_eq!(kinds, [TargetKind::Webhook, TargetKind::Channel], "only the terminal target went");
}

#[tokio::test]
async fn nothing_about_a_session_is_handed_to_a_channel_target_once_the_session_is_hidden() {
    let mut bench = Bench::new();
    let target = bench.channel("desk", &URGENT);
    let session = bench.agent("api", Some("working"));
    let other = bench.agent("web", Some("working"));
    bench.look().await;
    // Nothing waits under the name: the alert is born, tried, and waits to
    // be tried again.
    bench.channels.fail(DeliveryError::Unreachable);
    bench.status(&session, permission());
    bench.look().await;
    assert_eq!(bench.channels.handed().len(), 1);
    assert_eq!(bench.target(&target.target_id).unwrap().last_error, Some(DeliveryError::Unreachable));
    // The session is hidden before the next try, and then something waits.
    bench.clock.advance(Duration::from_secs(2));
    bench.store.set_mark(Mark::Hidden, &session).unwrap();
    bench.channels.recover();
    bench.pass(1200).await;
    assert_eq!(bench.channels.handed().len(), 1, "{:?}", bench.channels.handed());
    assert_eq!(bench.kinds(), [AlertKind::NeedsYou], "the ledger keeps what was born");
    // A session that is not hidden is told as ever.
    bench.status(&other, permission());
    bench.look().await;
    let handed = bench.channels.handed();
    assert_eq!(handed.len(), 2);
    assert!(handed[1].1.contains("web") && !handed[1].1.contains("api"), "{handed:?}");
}

// ---- a session that ended hidden --------------------------------------------------

/// The sessions that ended hidden as the store keeps them: `(id, end)`.
fn ended_hidden(bench: &Bench) -> Vec<(String, String)> {
    let ended = bench.store.ended_hidden().unwrap();
    ended.into_iter().map(|ended| (ended.session, tenawa_tools::rfc3339(ended.ended_at))).collect()
}

#[tokio::test]
async fn the_hidden_mark_of_a_session_that_ended_becomes_an_entry_of_the_sessions_that_ended_hidden() {
    let mut bench = Bench::new();
    let hidden = bench.agent("secret-work", Some("working"));
    let muted = bench.agent("quiet", Some("working"));
    // (Kept under the other spelling a mark may have.)
    let marked = format!("{HOST}/{hidden}");
    bench.store.set_mark(Mark::Hidden, &marked).unwrap();
    bench.store.set_mark(Mark::Muted, &muted).unwrap();
    bench.look().await;
    assert!(ended_hidden(&bench).is_empty(), "a hidden session that runs is no entry");

    bench.engine.finish(&hidden, 0);
    bench.engine.finish(&muted, 0);
    bench.clock.advance(Duration::from_secs(90));
    bench.look().await;
    assert!(bench.store.marked(Mark::Hidden).unwrap().is_empty(), "the mark itself goes");
    assert!(bench.store.marked(Mark::Muted).unwrap().is_empty());
    // The hidden one, with the moment it was found ended; the muted one left nothing.
    assert_eq!(ended_hidden(&bench), [(marked.clone(), "2026-03-01T10:01:30Z".to_string())]);

    // The watcher of a joined computer forgets its own marks the same way.
    let other = bench.agent("secret-two", Some("working"));
    bench.store.set_mark(Mark::Hidden, &other).unwrap();
    bench.watcher =
        Watcher::for_member(bench.context.clone(), bench.journal.clone(), Arc::new(Kept::default()));
    bench.look().await;
    bench.engine.finish(&other, 0);
    bench.clock.advance(Duration::from_secs(30));
    bench.look().await;
    assert!(bench.store.marked(Mark::Hidden).unwrap().is_empty());
    assert_eq!(
        ended_hidden(&bench),
        [(marked, "2026-03-01T10:01:30Z".to_string()), (other, "2026-03-01T10:02:00Z".to_string())]
    );
}

/// The in-memory engine, taking its time: ten seconds pass on the clock
/// while it says which sessions there are.
struct TakesItsTimeToList {
    fake: FakeEngine,
    clock: Arc<ManualClock>,
}

impl Engine for TakesItsTimeToList {
    fn call<'a>(
        &'a self,
        method: &'a str,
        params: Value,
        timeout: Option<Duration>,
    ) -> BoxFuture<'a, Result<Value, EngineError>> {
        Box::pin(async move {
            let answer = self.fake.call(method, params, timeout).await;
            if method == "terminal.list" {
                self.clock.advance(Duration::from_secs(10));
            }
            answer
        })
    }

    fn subscribe(&self, options: SubscribeOptions) -> ChangeStream {
        self.fake.subscribe(options)
    }

    fn attach(&self, request: AttachRequest) -> BoxFuture<'_, Result<Attachment, EngineError>> {
        self.fake.attach(request)
    }
}

/// What is recorded about a session while a look is under way (a call
/// aimed at it, say) must not be later than the end that is written down:
/// the moment is the one after the engine answered, not the one the look
/// began at.
#[tokio::test]
async fn the_end_that_is_written_down_is_the_moment_the_engine_had_answered() {
    let bench = Bench::new();
    let hidden = bench.agent("secret-work", Some("working"));
    bench.store.set_mark(Mark::Hidden, &hidden).unwrap();
    bench.engine.finish(&hidden, 0);
    let slow: Arc<dyn Engine> =
        Arc::new(TakesItsTimeToList { fake: bench.engine.clone(), clock: bench.clock.clone() });
    let context = ToolContext::new(slow, bench.store.clone(), AgentSet::builtin(), HOST, bench.clock.clone());
    let mut watcher = Watcher::new(context, bench.senders.clone(), bench.journal.clone());
    // The look begins at 10:00:00; the engine has answered at 10:00:10.
    watcher.look().await;
    assert_eq!(ended_hidden(&bench), [(hidden, "2026-03-01T10:00:10Z".to_string())]);
}

#[tokio::test]
async fn the_watcher_of_a_joined_computer_sends_nothing_and_so_has_no_trouble_with_redaction() {
    let mut bench = Bench::new();
    bench
        .store
        .update_settings(|settings| settings.redaction.extra_patterns = vec!["(".to_string()])
        .unwrap();
    let kept = Arc::new(Kept::default());
    bench.watcher = Watcher::for_member(bench.context.clone(), bench.journal.clone(), kept.clone());
    bench.pass(3).await;
    assert!(bench.journal.troubles().is_empty(), "{:?}", bench.journal.troubles());
}

/// An alert "answer needed" about a visible session is never delayed or
/// dropped: not either when the file of the sessions that ended hidden
/// cannot be read. (The hidden mark of a session that ends then stays,
/// because nobody can write down that it ended hidden.)
#[tokio::test]
async fn a_damaged_file_of_the_sessions_that_ended_hidden_delays_no_alert_about_a_visible_session() {
    let mut bench = Bench::new();
    bench.webhook(ADDRESS, &URGENT, Some(KEY));
    let visible = bench.agent("api", Some("working"));
    let hidden = bench.agent("secret-work", Some("working"));
    bench.store.set_mark(Mark::Hidden, &hidden).unwrap();
    bench.look().await;
    std::fs::write(bench.store.data_dir().join("ended-hidden.json"), "{ not what tenawa wrote").unwrap();

    bench.engine.finish(&hidden, 0);
    bench.status(&visible, permission());
    bench.look().await;
    let ledger = bench.ledger();
    assert_eq!(ledger.len(), 1, "the alert about the visible session is born");
    assert_eq!((ledger[0].kind, ledger[0].id.as_str()), (AlertKind::NeedsYou, visible.as_str()));
    assert_eq!(bench.webhooks.seqs(), [vec![1]], "and sent at once");
    assert_eq!(
        bench.store.marked(Mark::Hidden).unwrap(),
        BTreeSet::from([hidden]),
        "the mark stays where no entry can be written"
    );
}

/// A session that runs under the address of one that ended hidden is
/// another session (the engine's state was wiped): it is alerted about
/// like any other, at once, and the entry about the session that ended
/// hidden does not cover the alert.
#[tokio::test]
async fn a_later_session_under_the_address_of_one_that_ended_hidden_is_alerted_about_at_once() {
    let mut bench = Bench::new();
    bench.webhook(ADDRESS, &URGENT, Some(KEY));
    let hidden = bench.agent("secret-work", Some("working"));
    bench.store.set_mark(Mark::Hidden, &hidden).unwrap();
    bench.look().await;
    bench.engine.finish(&hidden, 0);
    bench.clock.advance(Duration::from_secs(60));
    bench.look().await;
    assert_eq!(bench.store.ended_hidden().unwrap().len(), 1);
    assert!(bench.ledger().is_empty());

    bench.clock.advance(Duration::from_secs(60));
    bench.engine.remove(&hidden).await.unwrap();
    let later = bench.engine.add_terminal(json!({
        "address": hidden, "name": "later", "cwd": "/work/later", "title": "later title",
        "foreground": {"name": "claude", "argv": ["claude"], "cwd": "/work/later", "pid": 7}
    }));
    assert_eq!(later, hidden);
    bench.status(&later, permission());
    bench.look().await;
    let ledger = bench.ledger();
    assert_eq!(ledger.len(), 1, "the alert about the later session is born");
    assert_eq!((ledger[0].kind, ledger[0].id.as_str()), (AlertKind::NeedsYou, later.as_str()));
    assert_eq!(bench.webhooks.seqs(), [vec![1]], "and sent at once");
    // The look wrote down that the address is another session's from now on.
    let entry = bench.store.ended_hidden().unwrap().remove(0);
    assert_eq!(entry.taken_at, Some(ledger[0].at));
    assert!(!entry.covers(ledger[0].at), "an outside caller reads the alert");
}
