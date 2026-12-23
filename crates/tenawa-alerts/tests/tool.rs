#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
//! The tool `alert_targets` on the single call path every tool takes.

mod common;

use common::{ADDRESS, Bench, HOST, KEY, START, app, at, cli, viewer};
use serde_json::{Value, json};
use std::collections::BTreeSet;
use tenawa_core::{ErrorCode, ToolError, ToolResult};
use tenawa_engine::EngineExt;
use tenawa_store::{AlertKind, DeliveryError, HistoryQuery, Language, Mark, NewTarget, Secret, TargetKind};
use tenawa_tools::{Caller, Dispatcher, builtin_tools};

struct Desk {
    bench: Bench,
    dispatcher: Dispatcher,
}

impl Desk {
    fn new() -> Desk {
        let bench = Bench::new();
        let tools = builtin_tools(tenawa_alerts::tools(bench.senders.clone())).unwrap();
        let dispatcher = Dispatcher::new(bench.context.clone(), tools);
        Desk { bench, dispatcher }
    }

    async fn call(&self, caller: &Caller, input: Value) -> ToolResult {
        self.dispatcher.call(caller, "alert_targets", input).await
    }

    async fn ok(&self, caller: &Caller, input: Value) -> Value {
        self.call(caller, input).await.unwrap()
    }

    async fn refused(&self, caller: &Caller, input: Value) -> ToolError {
        self.call(caller, input).await.unwrap_err()
    }

    async fn add_webhook(&self, caller: &Caller) -> String {
        let added = self.ok(caller, json!({"action": "add", "kind": "webhook", "value": ADDRESS})).await;
        added["target"]["target_id"].as_str().unwrap().to_string()
    }

    async fn listed(&self, caller: &Caller) -> Vec<Value> {
        self.ok(caller, json!({"action": "list"})).await["targets"].as_array().unwrap().clone()
    }
}

#[tokio::test]
async fn listing_needs_view_and_everything_else_needs_full() {
    let desk = Desk::new();
    let target_id = desk.add_webhook(&cli()).await;
    assert_eq!(desk.listed(&viewer()).await.len(), 1);
    for input in [
        json!({"action": "add", "kind": "webhook", "value": "https://other.example.org/x"}),
        json!({"action": "remove", "target_id": target_id}),
        json!({"action": "test", "target_id": target_id}),
    ] {
        let error = desk.refused(&viewer(), input).await;
        assert_eq!(error.code, ErrorCode::ForbiddenLevel);
    }
    assert_eq!(desk.listed(&cli()).await.len(), 1, "nothing was changed by the refused calls");
    assert_eq!(desk.bench.webhooks.count(), 0);
    // A full connection and an inside caller may.
    assert_eq!(desk.ok(&app(), json!({"action": "test", "target_id": target_id})).await["ok"], true);
    assert_eq!(desk.ok(&app(), json!({"action": "remove", "target_id": target_id})).await["removed"], true);
}

#[tokio::test]
async fn a_new_target_without_kinds_gets_needs_you_and_error_and_is_told_how_to_change_that() {
    let desk = Desk::new();
    let added = desk.ok(&app(), json!({"action": "add", "kind": "webhook", "value": ADDRESS})).await;
    assert_eq!(added["created"], true);
    assert_eq!(added["target"]["kinds"], json!(["needs_you", "error"]));
    let note = added["note"].as_str().unwrap();
    assert!(note.contains("needs_you, error"), "{note}");
    assert!(note.contains("`kinds`") && note.contains("done") && note.contains("exited"), "{note}");
    let mut keys: Vec<&str> = added.as_object().unwrap().keys().map(String::as_str).collect();
    keys.sort_unstable();
    assert_eq!(keys, ["created", "note", "target"]);

    // The default follows the setting, and the note the language.
    desk.bench
        .store
        .update_settings(|settings| {
            settings.alerts.default_kinds = BTreeSet::from([AlertKind::Done]);
            settings.language = Some(Language::Ko);
        })
        .unwrap();
    let added = desk
        .ok(&app(), json!({"action": "add", "kind": "webhook", "value": "https://other.example.org/x"}))
        .await;
    assert_eq!(added["target"]["kinds"], json!(["done"]));
    assert!(added["note"].as_str().unwrap().contains("받는 종류: done"), "{}", added["note"]);

    // Chosen kinds are taken as given.
    let added = desk
        .ok(
            &app(),
            json!({"action": "add", "kind": "webhook", "value": "https://third.example.org/x",
                "kinds": ["exited", "needs_you"]}),
        )
        .await;
    assert_eq!(added["target"]["kinds"], json!(["needs_you", "exited"]));
}

#[tokio::test]
async fn adding_the_same_kind_and_value_again_changes_only_kinds_and_key() {
    let desk = Desk::new();
    let first = desk.ok(&cli(), json!({"action": "add", "kind": "webhook", "value": ADDRESS})).await;
    let target_id = first["target"]["target_id"].as_str().unwrap().to_string();
    assert_eq!(first["target"]["has_key"], false);

    desk.bench.clock.advance(std::time::Duration::from_secs(60));
    let again = desk
        .ok(
            &app(),
            json!({"action": "add", "kind": "webhook", "value": ADDRESS, "kinds": ["done"], "key": KEY}),
        )
        .await;
    assert_eq!(again["created"], false);
    let target = &again["target"];
    assert_eq!(target["target_id"], json!(target_id));
    assert_eq!(target["kinds"], json!(["done"]));
    assert_eq!(target["has_key"], true);
    assert_eq!(target["added_by"], "cli", "who added it first stays");
    assert_eq!(target["added_at"], START);
    assert_eq!(desk.listed(&cli()).await.len(), 1);
    assert_eq!(desk.bench.store.alert_target_key(&target_id).unwrap().unwrap().expose(), KEY);

    // Again without kinds and key: both stay as they are.
    let third = desk.ok(&app(), json!({"action": "add", "kind": "webhook", "value": ADDRESS})).await;
    assert_eq!(third["created"], false);
    assert_eq!(third["target"]["kinds"], json!(["done"]));
    assert_eq!(third["target"]["has_key"], true);
    assert_eq!(desk.bench.store.alert_target_key(&target_id).unwrap().unwrap().expose(), KEY);
}

/// A webhook address that is not encrypted, on another computer.
const PLAIN: &str = "http://hooks.example.com/in/path-token-7c2e";

#[tokio::test]
async fn a_key_never_travels_unencrypted_to_another_computer() {
    let desk = Desk::new();
    let add = |value: &str, key: Option<&str>| {
        let mut input = json!({"action": "add", "kind": "webhook", "value": value});
        if let Some(key) = key {
            input["key"] = json!(key);
        }
        input
    };
    // A key for a plain address of another computer: refused, nothing kept.
    let error = desk.refused(&cli(), add(PLAIN, Some(KEY))).await;
    assert_eq!(error.code, ErrorCode::InvalidInput);
    assert!(error.message.contains("unencrypted") && error.message.contains("https://"), "{}", error.message);
    assert!(!error.message.contains("path-token") && !error.message.contains(KEY), "{}", error.message);
    assert!(desk.listed(&cli()).await.is_empty());

    // Without a key the plain address is taken, and no key is put on it later.
    let added = desk.ok(&cli(), add(PLAIN, None)).await;
    let target_id = added["target"]["target_id"].as_str().unwrap().to_string();
    let error = desk.refused(&app(), add(PLAIN, Some(KEY))).await;
    assert_eq!(error.code, ErrorCode::InvalidInput);
    assert_eq!(desk.listed(&cli()).await[0]["has_key"], false);
    assert!(desk.bench.store.alert_target_key(&target_id).unwrap().is_none());

    // On this computer, and to an encrypted address, a key may go.
    for value in [
        "http://localhost:8080/hook",
        "http://127.0.0.1/hook",
        "http://127.8.9.10:9/hook",
        "http://[::1]:9000/hook",
        ADDRESS,
    ] {
        let added = desk.ok(&cli(), add(value, Some(KEY))).await;
        assert_eq!(added["target"]["has_key"], true, "{value}");
    }
}

#[tokio::test]
async fn a_key_stored_for_a_plain_address_before_keeps_working_and_is_listed_as_plain() {
    let desk = Desk::new();
    // Written by an earlier version: the file is taken as it is.
    let new = NewTarget {
        kind: TargetKind::Webhook,
        value: PLAIN.to_string(),
        kinds: BTreeSet::from([AlertKind::NeedsYou]),
        key: Some(Secret::new(KEY)),
        added_by: "cli".to_string(),
    };
    let (target, _) = desk.bench.store.add_alert_target(new, at(START)).unwrap();
    let listed = desk.listed(&viewer()).await;
    assert_eq!(
        (&listed[0]["value_shown"], &listed[0]["has_key"]),
        (&json!("http://hooks.example.com…7c2e"), &json!(true))
    );

    // It still gets its messages, with its key.
    let result = desk.ok(&app(), json!({"action": "test", "target_id": target.target_id})).await;
    assert_eq!(result["ok"], true);
    assert_eq!(desk.bench.webhooks.requests()[0].key.as_ref().map(|key| key.expose()), Some(KEY));
    // Choosing its kinds again leaves its key as it is.
    desk.ok(&cli(), json!({"action": "add", "kind": "webhook", "value": PLAIN, "kinds": ["done"]})).await;
    assert_eq!(desk.bench.store.alert_target_key(&target.target_id).unwrap().unwrap().expose(), KEY);
}

#[tokio::test]
async fn a_listed_target_has_exactly_the_listed_fields() {
    let desk = Desk::new();
    let boss = desk.bench.agent("boss", Some("idle"));
    desk.ok(&app(), json!({"action": "add", "kind": "webhook", "value": ADDRESS, "key": KEY})).await;
    desk.ok(&cli(), json!({"action": "add", "kind": "terminal", "value": "boss", "kinds": ["needs_you"]}))
        .await;
    let listed = desk.listed(&viewer()).await;
    assert_eq!(listed.len(), 2);
    let mut fields: Vec<&str> = listed[0].as_object().unwrap().keys().map(String::as_str).collect();
    fields.sort_unstable();
    assert_eq!(
        fields,
        [
            "added_at",
            "added_by",
            "has_key",
            "kind",
            "kinds",
            "last_error",
            "last_ok_at",
            "target_id",
            "value_shown"
        ]
    );
    assert_eq!(listed[0]["kind"], "webhook");
    assert_eq!(listed[0]["value_shown"], "hooks.example.com…9f3k");
    assert_eq!(listed[0]["has_key"], true);
    assert_eq!(listed[0]["added_by"], "app");
    assert_eq!(listed[0]["added_at"], START);
    assert_eq!((&listed[0]["last_ok_at"], &listed[0]["last_error"]), (&Value::Null, &Value::Null));
    // A terminal target is the session's id, whatever it was called by.
    assert_eq!(listed[1]["kind"], "terminal");
    assert_eq!(listed[1]["value_shown"], json!(boss));
    assert_eq!(listed[1]["has_key"], false);
    assert_eq!(listed[1]["added_by"], "cli");
    assert_eq!(listed[1]["kinds"], json!(["needs_you"]));
}

#[tokio::test]
async fn remove_says_whether_there_was_something_to_remove() {
    let desk = Desk::new();
    let target_id = desk.add_webhook(&cli()).await;
    assert_eq!(
        desk.ok(&app(), json!({"action": "remove", "target_id": target_id})).await,
        json!({"removed": true})
    );
    assert_eq!(
        desk.ok(&app(), json!({"action": "remove", "target_id": target_id})).await,
        json!({"removed": false})
    );
    assert_eq!(
        desk.ok(&app(), json!({"action": "remove", "target_id": "t_nothing"})).await,
        json!({"removed": false})
    );
    assert!(desk.listed(&cli()).await.is_empty());
    assert!(desk.bench.store.alert_target_key(&target_id).unwrap().is_none());
}

#[tokio::test]
async fn test_sends_one_marked_message_now_and_says_how_it_went() {
    let desk = Desk::new();
    let added =
        desk.ok(&cli(), json!({"action": "add", "kind": "webhook", "value": ADDRESS, "key": KEY})).await;
    let target_id = added["target"]["target_id"].as_str().unwrap().to_string();
    let result = desk.ok(&app(), json!({"action": "test", "target_id": target_id})).await;
    assert_eq!(result, json!({"target_id": target_id, "ok": true}));

    let requests = desk.bench.webhooks.requests();
    assert_eq!(requests.len(), 1);
    assert_eq!(requests[0].url, ADDRESS);
    assert_eq!(requests[0].key.as_ref().map(|key| key.expose()), Some(KEY));
    let body = &requests[0].body;
    assert_eq!(body["alerts"], json!([]));
    assert!(body["text"].as_str().unwrap().starts_with("[tenawa test]"), "{body}");
    assert_eq!((&body["source"], &body["sent_at"]), (&json!("tenawa"), &json!(START)));
    // It is no alert.
    assert!(desk.bench.ledger().is_empty());
    assert_eq!(desk.bench.target(&target_id).unwrap().last_ok_at, Some(at(START)));

    // A failure is reported with its listed word and written down.
    desk.bench.webhooks.fail(ADDRESS, DeliveryError::Http5xx);
    let result = desk.ok(&app(), json!({"action": "test", "target_id": target_id})).await;
    assert_eq!(result, json!({"target_id": target_id, "ok": false, "error": "http_5xx"}));
    assert_eq!(desk.listed(&viewer()).await[0]["last_error"], "http_5xx");
    assert!(desk.bench.ledger().is_empty());

    let error = desk.refused(&app(), json!({"action": "test", "target_id": "t_nothing"})).await;
    assert_eq!(error.code, ErrorCode::NotFound);
}

#[tokio::test]
async fn a_test_message_is_typed_into_a_terminal_target_only_when_that_is_safe() {
    let desk = Desk::new();
    let boss = desk.bench.agent("boss", Some("idle"));
    let added = desk.ok(&cli(), json!({"action": "add", "kind": "terminal", "value": boss})).await;
    let target_id = added["target"]["target_id"].as_str().unwrap().to_string();
    assert_eq!(desk.ok(&cli(), json!({"action": "test", "target_id": target_id})).await["ok"], true);
    let typed = desk.bench.typed(&boss);
    assert_eq!(typed.len(), 1);
    assert!(typed[0].starts_with("[tenawa test]"), "{typed:?}");

    desk.bench.status(&boss, json!({"state": "blocked", "kind": "question"}));
    let result = desk.ok(&cli(), json!({"action": "test", "target_id": target_id})).await;
    assert_eq!(result, json!({"target_id": target_id, "ok": false, "error": "blocked"}));
    desk.bench.engine.set_status(&boss, None);
    let result = desk.ok(&cli(), json!({"action": "test", "target_id": target_id})).await;
    assert_eq!(result["error"], "refused");
    desk.bench.engine.finish(&boss, 0);
    let result = desk.ok(&cli(), json!({"action": "test", "target_id": target_id})).await;
    assert_eq!(result["error"], "gone");
    assert_eq!(desk.bench.typed(&boss).len(), 1, "nothing more was typed");
    // The history says which session a test was aimed at: also one that
    // has finished, for as long as the engine holds its record.
    let line = desk.bench.store.history(&HistoryQuery::newest(1)).unwrap().remove(0);
    assert_eq!((line.host.as_deref(), line.session.as_deref()), (Some(HOST), Some(boss.as_str())));
    // The record goes, and the watcher has not removed the target yet:
    // nothing stands under the address, and the line names no session.
    desk.bench.engine.remove(&boss).await.unwrap();
    let result = desk.ok(&cli(), json!({"action": "test", "target_id": target_id})).await;
    assert_eq!(result["ok"], false, "{result}");
    let line = desk.bench.store.history(&HistoryQuery::newest(1)).unwrap().remove(0);
    assert_eq!((line.host.as_deref(), line.session), (Some(HOST), None));
}

#[tokio::test]
async fn a_terminal_target_is_a_running_session_of_this_computer() {
    let desk = Desk::new();
    let boss = desk.bench.agent("boss", Some("idle"));
    let by_name = desk.ok(&app(), json!({"action": "add", "kind": "terminal", "value": "boss"})).await;
    assert_eq!(by_name["created"], true);
    assert_eq!(by_name["target"]["value_shown"], json!(boss));
    // The same session by its id, or by its qualified id, is the same target.
    for value in [boss.clone(), format!("{HOST}/{boss}")] {
        let again = desk.ok(&app(), json!({"action": "add", "kind": "terminal", "value": value})).await;
        assert_eq!(again["created"], false);
    }
    assert_eq!(desk.bench.store.alert_targets().unwrap()[0].value, boss);

    let error = desk.refused(&app(), json!({"action": "add", "kind": "terminal", "value": "nobody"})).await;
    assert_eq!(error.code, ErrorCode::NotFound);
    let gone = desk.bench.agent("gone", Some("idle"));
    desk.bench.engine.finish(&gone, 0);
    let error = desk.refused(&app(), json!({"action": "add", "kind": "terminal", "value": gone})).await;
    assert_eq!(error.code, ErrorCode::NotFound);
    let error =
        desk.refused(&app(), json!({"action": "add", "kind": "terminal", "value": boss, "key": KEY})).await;
    assert_eq!(error.code, ErrorCode::InvalidInput);
    assert_eq!(desk.listed(&cli()).await.len(), 1);
}

#[tokio::test]
async fn a_hidden_session_as_a_terminal_target_does_not_exist_for_outside_callers() {
    let desk = Desk::new();
    let hidden = desk.bench.agent("secret-boss", Some("idle"));
    desk.bench.store.set_mark(Mark::Hidden, &hidden).unwrap();
    // An outside caller cannot register it: it is not there.
    let error = desk.refused(&app(), json!({"action": "add", "kind": "terminal", "value": hidden})).await;
    assert_eq!(error.code, ErrorCode::NotFound);
    // The owner can, from inside.
    let added = desk.ok(&cli(), json!({"action": "add", "kind": "terminal", "value": hidden})).await;
    let target_id = added["target"]["target_id"].as_str().unwrap().to_string();
    let webhook_id = desk.add_webhook(&cli()).await;

    assert_eq!(desk.listed(&cli()).await.len(), 2);
    let outside = desk.listed(&viewer()).await;
    assert_eq!(outside.len(), 1);
    assert_eq!(outside[0]["target_id"], json!(webhook_id));
    assert!(!json!(outside).to_string().contains(&hidden));
    let error = desk.refused(&app(), json!({"action": "test", "target_id": target_id})).await;
    assert_eq!(error.code, ErrorCode::NotFound);
    assert!(desk.bench.typed(&hidden).is_empty());
    assert_eq!(
        desk.ok(&app(), json!({"action": "remove", "target_id": target_id})).await,
        json!({"removed": false})
    );
    assert_eq!(desk.listed(&cli()).await.len(), 2, "still there for the owner");
    assert_eq!(desk.ok(&cli(), json!({"action": "test", "target_id": target_id})).await["ok"], true);
}

/// Between the end of a session and the look in which the watcher removes
/// its target, the target is still in the file. When the session ended
/// hidden its mark may be gone by then (another round forgot it).
#[tokio::test]
async fn the_terminal_target_of_a_session_that_ended_hidden_does_not_exist_for_outside_callers_either() {
    let desk = Desk::new();
    let add = |value: &str| json!({"action": "add", "kind": "terminal", "value": value});
    let hidden = desk.bench.agent("secret-boss", Some("idle"));
    let added = desk.ok(&cli(), add(&hidden)).await;
    let target_id = added["target"]["target_id"].as_str().unwrap().to_string();
    let webhook_id = desk.add_webhook(&cli()).await;
    assert_eq!(desk.listed(&viewer()).await.len(), 2, "before it is hidden");
    desk.bench.store.set_mark(Mark::Hidden, &hidden).unwrap();
    assert_eq!(desk.listed(&viewer()).await.len(), 1, "while it is hidden");

    // It ends hidden a minute later, and its mark is forgotten.
    desk.bench.clock.advance(std::time::Duration::from_secs(60));
    desk.bench.engine.finish(&hidden, 0);
    desk.bench.store.forget_ended_mark(Mark::Hidden, &hidden, desk.bench.clock_now()).unwrap();
    let outside = desk.listed(&viewer()).await;
    assert_eq!(outside.len(), 1);
    assert_eq!(outside[0]["target_id"], json!(webhook_id));
    assert!(!json!(outside).to_string().contains(&format!("\"{hidden}\"")));
    let error = desk.refused(&app(), json!({"action": "test", "target_id": target_id})).await;
    assert_eq!(error.code, ErrorCode::NotFound);
    assert_eq!(
        desk.ok(&app(), json!({"action": "remove", "target_id": target_id})).await,
        json!({"removed": false})
    );
    assert_eq!(desk.listed(&cli()).await.len(), 2, "still there for the owner");

    // The engine's state is wiped and another session, which is not hidden,
    // is made under the address before the watcher has removed the target.
    // The target is judged by when it was added, not by when it is asked
    // for: it is still the one of the session that ended hidden.
    desk.bench.clock.advance(std::time::Duration::from_secs(1));
    desk.bench.engine.remove(&hidden).await.unwrap();
    let later = desk.bench.engine.add_terminal(json!({"address": hidden, "name": "boss"}));
    desk.bench.engine.set_status(&later, Some(json!({"state": "idle"})));
    assert!(desk.bench.store.note_address_taken(&hidden, desk.bench.clock_now()).unwrap());
    desk.bench.clock.advance(std::time::Duration::from_secs(1));
    let outside = desk.listed(&viewer()).await;
    assert_eq!(outside.len(), 1, "{outside:?}");
    assert_eq!(outside[0]["target_id"], json!(webhook_id));
    let error = desk.refused(&app(), json!({"action": "test", "target_id": target_id})).await;
    assert_eq!(error.code, ErrorCode::NotFound);

    // The watcher removes the target of the ended session, and the later
    // session is made a target: a target like any other.
    desk.bench.store.remove_alert_target(&target_id).unwrap();
    desk.ok(&cli(), add(&later)).await;
    let outside = desk.listed(&viewer()).await;
    assert_eq!(outside.len(), 2);
    assert_eq!(outside[1]["value_shown"], json!(hidden));
}

#[tokio::test]
async fn input_that_does_not_fit_is_refused_by_name() {
    let desk = Desk::new();
    let target_id = desk.add_webhook(&cli()).await;
    let cases = [
        (json!({}), "`action`"),
        (json!({"action": "explode"}), "`action`"),
        (json!({"action": "add", "value": ADDRESS}), "`kind`"),
        (json!({"action": "add", "kind": "pigeon", "value": ADDRESS}), "`kind`"),
        (json!({"action": "add", "kind": "webhook"}), "`value`"),
        (json!({"action": "add", "kind": "webhook", "value": "ftp://files.example.com/x"}), "`value`"),
        (json!({"action": "add", "kind": "webhook", "value": "not an address"}), "`value`"),
        (json!({"action": "add", "kind": "webhook", "value": ADDRESS, "kinds": ["loud"]}), "`kinds`"),
        (json!({"action": "add", "kind": "webhook", "value": ADDRESS, "kinds": []}), "`kinds`"),
        (json!({"action": "add", "kind": "webhook", "value": ADDRESS, "key": ""}), "`key`"),
        (json!({"action": "remove"}), "`target_id`"),
        (json!({"action": "test"}), "`target_id`"),
        (json!({"action": "list", "colour": "red"}), "`colour`"),
    ];
    for (input, named) in cases {
        let error = desk.refused(&cli(), input.clone()).await;
        assert_eq!(error.code, ErrorCode::InvalidInput, "{input}");
        assert!(error.message.contains(named), "{input}: {}", error.message);
    }
    let listed = desk.listed(&cli()).await;
    assert_eq!(listed.len(), 1, "nothing was added or changed");
    assert_eq!(listed[0]["target_id"], json!(target_id));
    assert_eq!(listed[0]["kinds"], json!(["needs_you", "error"]));
    assert_eq!(desk.bench.store.alert_targets().unwrap()[0].kind, TargetKind::Webhook);
}

#[tokio::test]
async fn the_key_and_the_full_address_never_come_back_out() {
    let desk = Desk::new();
    let mut said: Vec<String> = Vec::new();
    let mut keep = |result: ToolResult| {
        said.push(match result {
            Ok(value) => value.to_string(),
            Err(error) => format!("{} {error:?} {error}", error.to_json()),
        });
    };
    for caller in [cli(), app()] {
        let add =
            json!({"action": "add", "kind": "webhook", "value": ADDRESS, "key": KEY, "kinds": ["done"]});
        let added = desk.call(&caller, add).await;
        let target_id = added.as_ref().unwrap()["target"]["target_id"].as_str().unwrap().to_string();
        keep(added);
        keep(desk.call(&caller, json!({"action": "list"})).await);
        keep(desk.call(&caller, json!({"action": "test", "target_id": target_id})).await);
        desk.bench.webhooks.fail(ADDRESS, DeliveryError::Http4xx);
        keep(desk.call(&caller, json!({"action": "test", "target_id": target_id})).await);
        desk.bench.webhooks.recover();
        // Calls that fail while they carry the key or the address.
        for bad in [
            json!({"action": "add", "kind": "terminal", "value": "nobody", "key": KEY}),
            json!({"action": "add", "kind": "webhook", "value": ADDRESS, "key": KEY, "kinds": ["loud"]}),
            json!({"action": "add", "kind": "webhook", "value": format!("ftp{ADDRESS}"), "key": KEY}),
            json!({"action": "add", "kind": "webhook", "value": ADDRESS, "key": KEY, "extra": 1}),
            json!({"action": "explode", "value": ADDRESS, "key": KEY}),
            json!({"action": "add", "kind": "webhook", "value": ADDRESS, "key": [KEY]}),
        ] {
            let result = desk.call(&caller, bad).await;
            assert!(result.is_err());
            keep(result);
        }
        keep(desk.call(&caller, json!({"action": "remove", "target_id": target_id})).await);
    }
    assert!(
        desk.refused(&viewer(), json!({"action": "add", "kind": "webhook", "value": ADDRESS, "key": KEY}))
            .await
            .code
            == ErrorCode::ForbiddenLevel
    );

    let history = std::fs::read_to_string(desk.bench.store.data_dir().join("history.jsonl")).unwrap();
    assert!(history.lines().count() >= 20, "every call is in the history");
    said.push(history);
    said.push(format!("{:?} {:?}", desk.dispatcher, desk.bench.webhooks.requests()));
    said.push(format!("{:?}", desk.bench.webhooks.bodies()));
    for text in &said {
        assert!(!text.contains(KEY), "the key came back out: {text}");
        assert!(!text.contains("path-token-9f3k"), "the full address came back out: {text}");
    }
    assert!(said.iter().any(|text| text.contains("\"has_key\":true")), "only that there is one");
}

/// This computer plus one session of another computer, `mb`.
struct TwoComputers {
    this: std::sync::Arc<tenawa_tools::ThisComputer>,
    /// When set: this computer is joined, and what it handed to the main
    /// computer is kept here.
    handed: Option<std::sync::Mutex<Vec<Value>>>,
}

impl tenawa_tools::Computers for TwoComputers {
    fn this_host(&self) -> &str {
        self.this.host()
    }

    fn hosts(&self) -> Vec<String> {
        vec![self.this.host().to_string(), "mb".to_string()]
    }

    fn sessions<'a>(
        &'a self,
        audience: tenawa_session::Audience,
        _host: Option<&'a str>,
    ) -> tenawa_tools::BoxFuture<'a, Vec<tenawa_tools::ComputerSessions>> {
        Box::pin(async move {
            let far = tenawa_session::TerminalInput {
                address: "t1".to_string(),
                name: Some("far-boss".to_string()),
                status: Some(tenawa_session::StatusInput { state: "idle".to_string(), ..Default::default() }),
                ..Default::default()
            };
            let marks = tenawa_session::HostContext { host: "mb".to_string(), ..Default::default() };
            let no_agents = |_: &str, _: &[String]| -> Option<String> { None };
            // Another computer's rows carry `<host>/<address>`.
            let mut far = tenawa_session::build_sessions(&marks, &[far], &no_agents, audience);
            for row in &mut far.rows {
                row.id = row.qualified_id();
            }
            vec![
                tenawa_tools::ComputerSessions {
                    host: self.this.host().to_string(),
                    sessions: self.this.sessions(audience).await,
                },
                tenawa_tools::ComputerSessions { host: "mb".to_string(), sessions: Ok(far) },
            ]
        })
    }

    fn hidden(&self) -> tenawa_tools::BoxFuture<'_, ToolResult<tenawa_tools::HiddenSessions>> {
        Box::pin(async { Ok(tenawa_tools::HiddenSessions::new()) })
    }

    fn is_joined(&self) -> bool {
        self.handed.is_some()
    }

    fn on_main<'a>(
        &'a self,
        _caller: &'a Caller,
        _tool: &'a str,
        input: Value,
    ) -> Option<tenawa_tools::BoxFuture<'a, ToolResult>> {
        let handed = self.handed.as_ref()?;
        handed.lock().unwrap().push(input);
        Some(Box::pin(async { Ok(json!({"answered_by": "main"})) }))
    }

    fn run<'a>(
        &'a self,
        _host: &'a str,
        _caller: &'a Caller,
        _tool: &'a str,
        _input: Value,
    ) -> tenawa_tools::BoxFuture<'a, ToolResult> {
        Box::pin(async { Err(ToolError::new(ErrorCode::HostUnavailable, "mb is not really there.")) })
    }
}

/// A dispatcher over this computer and `mb`; joined to a main computer when `joined`.
fn two_computers(bench: &Bench, joined: bool) -> (Dispatcher, std::sync::Arc<TwoComputers>) {
    let computers = std::sync::Arc::new(TwoComputers {
        this: bench.context.this_computer().clone(),
        handed: joined.then(|| std::sync::Mutex::new(Vec::new())),
    });
    let context = bench.context.clone().with_computers(computers.clone());
    let tools = builtin_tools(tenawa_alerts::tools(bench.senders.clone())).unwrap();
    (Dispatcher::new(context, tools), computers)
}

#[tokio::test]
async fn a_session_of_a_joined_computer_can_be_a_terminal_target() {
    let bench = Bench::new();
    let (dispatcher, _) = two_computers(&bench, false);
    for value in ["far-boss", "mb/t1"] {
        dispatcher
            .call(&cli(), "alert_targets", json!({"action": "add", "kind": "terminal", "value": value}))
            .await
            .unwrap();
    }
    // Kept under the id that names its computer: one target, whichever way it was named.
    let targets = bench.store.alert_targets().unwrap();
    assert_eq!(targets.len(), 1);
    assert_eq!(targets[0].value, "mb/t1");

    // A test message goes to that computer (which the sender of this bench cannot reach).
    let tested = dispatcher
        .call(&cli(), "alert_targets", json!({"action": "test", "target_id": targets[0].target_id}))
        .await
        .unwrap();
    assert_eq!((&tested["ok"], &tested["error"]), (&json!(false), &json!("unreachable")));
    let line = bench.store.history(&HistoryQuery::newest(1)).unwrap();
    assert_eq!((line[0].host.as_deref(), line[0].session.as_deref()), (Some("mb"), Some("t1")));
    assert!(bench.engine.calls_of("terminal.send").is_empty(), "nothing was typed on this computer");
}

#[tokio::test]
async fn on_a_joined_computer_the_main_computer_keeps_the_targets() {
    let bench = Bench::new();
    let own = bench.agent("boss", Some("idle"));
    let (dispatcher, computers) = two_computers(&bench, true);
    let handed = || computers.handed.as_ref().unwrap().lock().unwrap().clone();

    let listed = dispatcher.call(&cli(), "alert_targets", json!({"action": "list"})).await.unwrap();
    assert_eq!(listed, json!({"answered_by": "main"}));
    dispatcher
        .call(&cli(), "alert_targets", json!({"action": "add", "kind": "webhook", "value": ADDRESS}))
        .await
        .unwrap();
    // A session is named as this computer's caller knows it, and handed on
    // under the id that means the same session on the main computer.
    for (value, meant) in [("boss", format!("{HOST}/{own}")), ("far-boss", "mb/t1".to_string())] {
        dispatcher
            .call(&cli(), "alert_targets", json!({"action": "add", "kind": "terminal", "value": value}))
            .await
            .unwrap();
        assert_eq!(handed().last().unwrap()["value"], json!(meant), "{value}");
    }
    assert_eq!(handed().len(), 4);
    assert_eq!(handed()[0], json!({"action": "list"}));
    assert_eq!(handed()[1], json!({"action": "add", "kind": "webhook", "value": ADDRESS}));
    assert!(bench.store.alert_targets().unwrap().is_empty(), "nothing is kept on the joined computer");
}

// ---- a channel target -------------------------------------------------------

fn add_channel(name: &str) -> Value {
    json!({"action": "add", "kind": "channel", "value": name})
}

#[tokio::test]
async fn a_channel_target_is_added_under_a_name_and_listed_with_it() {
    let desk = Desk::new();
    // A full connection may: it is a target like the others.
    let added = desk.ok(&app(), add_channel("desk")).await;
    assert_eq!(added["created"], true);
    let target = &added["target"];
    assert_eq!((&target["kind"], &target["value_shown"]), (&json!("channel"), &json!("desk")));
    assert_eq!((&target["has_key"], &target["added_by"]), (&json!(false), &json!("app")));
    assert_eq!(target["kinds"], json!(["needs_you", "error"]));
    assert_eq!((&target["last_ok_at"], &target["last_error"]), (&Value::Null, &Value::Null));
    // The note names what this kind can choose, and nothing else.
    let note = added["note"].as_str().unwrap();
    assert!(note.contains("gets: needs_you, error") && note.contains("any of: needs_you, error)"), "{note}");
    assert!(!note.contains("done") && !note.contains("exited"), "{note}");

    // A name is no secret: every caller that may list sees it in full.
    for caller in [viewer(), app(), cli()] {
        let listed = desk.listed(&caller).await;
        assert_eq!(listed.len(), 1);
        assert_eq!(listed[0], *target);
    }
    // The same name again is the same target; its kinds can be narrowed.
    let mut again = add_channel("desk");
    again["kinds"] = json!(["error"]);
    let again = desk.ok(&cli(), again).await;
    assert_eq!((&again["created"], &again["target"]["kinds"]), (&json!(false), &json!(["error"])));
    assert_eq!(again["target"]["target_id"], target["target_id"]);
    let third = desk.ok(&cli(), add_channel("desk")).await;
    assert_eq!(third["target"]["kinds"], json!(["error"]), "without `kinds` the chosen ones stay");
    // Other names are other targets, in every shape a name can have.
    for name in ["d", "desk-2", "desk_2", "9", "Desk", "0123456789abcdefABCDEF0123456789"] {
        assert_eq!(desk.ok(&cli(), add_channel(name)).await["created"], true, "{name}");
    }
    // A session of that name is none of its business: no engine is asked.
    desk.bench.engine.set_down(true);
    assert_eq!(desk.ok(&cli(), add_channel("boss")).await["created"], true);
    assert_eq!(desk.listed(&cli()).await.len(), 8);
}

#[tokio::test]
async fn a_new_channel_target_gets_needs_you_and_error_whatever_the_settings_say() {
    let desk = Desk::new();
    desk.bench
        .store
        .update_settings(|settings| {
            settings.alerts.default_kinds = BTreeSet::from([AlertKind::Done]);
            settings.language = Some(Language::Ko);
        })
        .unwrap();
    let added = desk.ok(&app(), add_channel("desk")).await;
    assert_eq!(added["target"]["kinds"], json!(["needs_you", "error"]));
    let note = added["note"].as_str().unwrap();
    assert!(note.contains("받는 종류: needs_you, error"), "{note}");
    assert!(note.contains("고를 수 있는 종류: needs_you, error)"), "{note}");
    // The setting is still what every other kind gets.
    let added = desk.ok(&app(), json!({"action": "add", "kind": "webhook", "value": ADDRESS})).await;
    assert_eq!(added["target"]["kinds"], json!(["done"]));
    assert!(added["note"].as_str().unwrap().contains("needs_you, error, done, exited)"), "{}", added["note"]);
}

#[tokio::test]
async fn a_channel_target_cannot_choose_done_or_exited() {
    let desk = Desk::new();
    let with = |kinds: Value| {
        let mut input = add_channel("desk");
        input["kinds"] = kinds;
        input
    };
    for kinds in [
        json!(["done"]),
        json!(["exited"]),
        json!(["needs_you", "done"]),
        json!(["error", "exited"]),
        json!(["needs_you", "error", "done", "exited"]),
    ] {
        let error = desk.refused(&app(), with(kinds.clone())).await;
        assert_eq!(error.code, ErrorCode::InvalidInput, "{kinds}");
        assert!(error.message.contains("`kinds`") && error.message.contains("needs_you, error"), "{error}");
        assert!(desk.listed(&cli()).await.is_empty(), "nothing was stored for {kinds}");
    }
    // Not for a target that is already there either: its kinds stay.
    let target = desk.ok(&cli(), with(json!(["needs_you"]))).await;
    let error = desk.refused(&cli(), with(json!(["needs_you", "done"]))).await;
    assert_eq!(error.code, ErrorCode::InvalidInput);
    let listed = desk.listed(&cli()).await;
    assert_eq!(listed, [target["target"].clone()]);
    // What it can choose, it can choose in any mix.
    for kinds in [json!(["error"]), json!(["needs_you", "error"])] {
        assert_eq!(desk.ok(&cli(), with(kinds.clone())).await["target"]["kinds"], kinds);
    }
}

#[tokio::test]
async fn a_channel_target_is_refused_a_value_that_looks_like_a_key() {
    let desk = Desk::new();
    // Each of them has the shape of a name.
    let keys = ["sk-live-4c1d9e7a55", "tnw_0123abcd4567", "ghp_abc123def456", "glpat-x1y2z3", "my-sk-abc123"];
    let mut said = Vec::new();
    for key in keys {
        for caller in [cli(), app()] {
            let error = desk.refused(&caller, add_channel(key)).await;
            assert_eq!(error.code, ErrorCode::InvalidInput, "{key}");
            assert!(error.message.contains("`value`") && error.message.contains("key"), "{error}");
            said.push(format!("{} {error:?} {error}", error.to_json()));
        }
    }
    assert!(desk.listed(&cli()).await.is_empty(), "nothing was stored");
    said.push(std::fs::read_to_string(desk.bench.store.data_dir().join("history.jsonl")).unwrap());
    for text in &said {
        for key in keys {
            assert!(!text.contains(key), "the value came back out: {text}");
        }
    }
    // A name that merely holds such letters is a name.
    for name in ["task-1", "desk", "sketch", "tnw"] {
        assert_eq!(desk.ok(&cli(), add_channel(name)).await["created"], true, "{name}");
    }
}

#[tokio::test]
async fn a_channel_target_is_refused_a_value_that_is_no_name() {
    let desk = Desk::new();
    let long = "a".repeat(33);
    let cases = [
        // Not these characters.
        "my desk",
        "desk.local",
        "mb/desk",
        "desk:1",
        "데스크",
        "https://hooks.example.com/services/T000/path-token-9f3k",
        "/run/user/501/desk.sock",
        // Not this beginning.
        "-desk",
        "_desk",
        // Not this long.
        long.as_str(),
    ];
    for value in cases {
        let error = desk.refused(&app(), add_channel(value)).await;
        assert_eq!(error.code, ErrorCode::InvalidInput, "{value}");
        assert!(error.message.contains("`value`") && error.message.contains("name"), "{value}: {error}");
        assert!(!error.message.contains(value), "the value is not repeated: {error}");
    }
    assert!(desk.listed(&cli()).await.is_empty(), "nothing was stored");
}

#[tokio::test]
async fn a_channel_target_has_no_key() {
    let desk = Desk::new();
    let mut input = add_channel("desk");
    input["key"] = json!(KEY);
    for caller in [cli(), app()] {
        let error = desk.refused(&caller, input.clone()).await;
        assert_eq!(error.code, ErrorCode::InvalidInput);
        assert!(error.message.contains("`key`") && !error.message.contains(KEY), "{error}");
    }
    assert!(desk.listed(&cli()).await.is_empty());
    let file = desk.bench.store.data_dir().join("alert-targets.json");
    assert!(!file.exists(), "nothing was written, the key least of all");
}

#[tokio::test]
async fn a_test_message_to_a_channel_target_is_handed_to_its_name_and_says_how_it_went() {
    let desk = Desk::new();
    let boss = desk.bench.agent("desk", Some("idle"));
    desk.bench.webhook(ADDRESS, &common::ALL, None);
    let target_id =
        desk.ok(&cli(), add_channel("desk")).await["target"]["target_id"].as_str().unwrap().to_string();

    // A full connection may send it.
    let result = desk.ok(&app(), json!({"action": "test", "target_id": target_id})).await;
    assert_eq!(result, json!({"target_id": target_id, "ok": true}));
    let handed = desk.bench.channels.handed();
    assert_eq!(handed.len(), 1);
    assert_eq!(handed[0].0, "desk");
    assert!(handed[0].1.starts_with("[tenawa test]") && handed[0].1.lines().count() == 1, "{handed:?}");
    assert_eq!(desk.bench.target(&target_id).unwrap().last_ok_at, Some(at(START)));
    // It is no alert, it goes nowhere else, and it is aimed at no session:
    // not at the one that happens to be called like the channel either.
    assert!(desk.bench.ledger().is_empty());
    assert_eq!(desk.bench.webhooks.count(), 0);
    assert!(desk.bench.typed(&boss).is_empty());
    let line = desk.bench.store.history(&HistoryQuery::newest(1)).unwrap().remove(0);
    assert_eq!((line.host, line.session), (None, None));

    // Nothing waits under the name: said with the listed word, written down.
    desk.bench.channels.fail(DeliveryError::Unreachable);
    let result = desk.ok(&app(), json!({"action": "test", "target_id": target_id})).await;
    assert_eq!(result, json!({"target_id": target_id, "ok": false, "error": "unreachable"}));
    let listed = desk.listed(&viewer()).await;
    assert_eq!((&listed[1]["last_error"], &listed[1]["last_ok_at"]), (&json!("unreachable"), &json!(START)));
    assert_eq!(desk.bench.channels.handed().len(), 2);
    assert!(desk.bench.ledger().is_empty());
}

/// Where only the table of Windows passes (`Dispatcher::new_local`), an alert target of kind `channel` cannot
/// be added: there is no meeting for a bridge to wait at, it is refused in words that say so, and nothing is
/// kept. A webhook and a session of this computer can be added, sent a test message and removed, by a `full`
/// caller and not by a `view` one.
#[tokio::test]
async fn under_the_windows_table_a_channel_target_is_refused_and_the_other_kinds_are_not() {
    let bench = Bench::new();
    let tools = builtin_tools(tenawa_alerts::tools(bench.senders.clone())).unwrap();
    let dispatcher = Dispatcher::new_local(bench.context.clone(), tools);
    let call = async |caller: Caller, input: Value| dispatcher.call(&caller, "alert_targets", input).await;
    let id = bench.agent("director", Some("idle"));
    let channel = json!({"action": "add", "kind": "channel", "value": "work"});
    for caller in [cli(), app()] {
        let error = call(caller, channel.clone()).await.unwrap_err();
        assert_eq!(error.code, ErrorCode::Unsupported, "{}", error.message);
        assert!(error.message.contains("Windows") && error.message.contains("meeting"), "{}", error.message);
    }
    assert!(bench.store.alert_targets().unwrap().is_empty(), "something was kept");
    for (kind, value) in [("webhook", ADDRESS), ("terminal", id.as_str())] {
        let add = json!({"action": "add", "kind": kind, "value": value});
        let error = call(viewer(), add.clone()).await.unwrap_err();
        assert_eq!(error.code, ErrorCode::ForbiddenLevel, "{kind}");
        let added = call(app(), add).await.unwrap();
        assert_eq!(added["created"], true, "{kind}: {added}");
        let target = added["target"]["target_id"].as_str().unwrap().to_string();
        let tried = call(app(), json!({"action": "test", "target_id": target})).await.unwrap();
        assert_eq!(tried["ok"], true, "{kind}: {tried}");
        let removed = call(app(), json!({"action": "remove", "target_id": target})).await.unwrap();
        assert_eq!(removed["removed"], true, "{kind}");
    }
}
