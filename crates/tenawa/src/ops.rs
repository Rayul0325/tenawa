//! The operations this crate brings to the inside channel.
//!
//! - `call`: run one tool through the service's dispatcher, as the inside
//!   caller the request names (`cli` or `stdio`).
//! - `hide` / `unhide`: put the hidden mark on a session, or take it off.
//!   These are **not tools**: no outside entrance can reach them, only the
//!   inside channel. The mark is written to tenawa's own mark file, never
//!   to the engine, on the computer the session lives on: for a session of
//!   another computer it is passed to that computer over the line. Each one
//!   that is done writes one line to the service log: the session's id and
//!   computer, hidden or shown, and the inside caller that asked (`caller`,
//!   `cli` when the request names none). Never the session's name or text.
//! - `status`: what the service knows about itself, the line between the
//!   computers included.
//! - `leave`: on a joined computer, tell the main computer and forget it.
//!
//! One more, `stop`, is brought only by the service of Windows that was started
//! with `tenawa serve --detach` ([`stop_ops`]): it has no window to be closed.
//!
//! The two operations of the bridge of a channel (`channel_next`,
//! `channel_ack`) are in [`crate::meeting`]; they are no tools either.

use crate::assemble::Link;
use crate::channel::{Op, inside_caller};
use crate::health::Health;
use crate::upkeep::Log;
use serde_json::{Value, json};
use std::sync::Arc;
use tenawa_core::{ErrorCode, ToolError, ToolResult};
use tenawa_session::{Audience, local_address};
use tenawa_store::{Store, StoreError};
use tenawa_tools::{Caller, Dispatcher, Finished, SessionsView, ToolContext, rfc3339};
use tokio::sync::mpsc::UnboundedSender;

pub use crate::channel::OP_CALL;
/// The operation that hides a session.
pub const OP_HIDE: &str = "hide";
/// The operation that shows a hidden session again.
pub const OP_UNHIDE: &str = "unhide";
/// The operation that says how the service is doing.
pub const OP_STATUS: &str = "status";
/// The operation that takes a joined computer away from its main computer.
pub const OP_LEAVE: &str = "leave";

/// The operation that ends the service. Only a service that was started detached has it.
pub const OP_STOP: &str = "stop";

/// What the stop operation puts in the service's stop event; the log says it was received.
pub const STOP_REQUEST: &str = "a stop request";

/// The stop operation, for a service that was started `detached`; none for any other (a service in a
/// window is ended in that window).
///
/// It is an operation of the inside channel and no tool: no entrance from outside and no MCP server can
/// ask for it. All it does is raise the service's own stop event, as closing a window would; it has no
/// way to the engine.
pub fn stop_ops(detached: bool, stop: UnboundedSender<&'static str>) -> Vec<Op> {
    if !detached {
        return Vec::new();
    }
    vec![Op::new(OP_STOP, move |_params| {
        // The body answers the calls that are open, this one too, before it ends.
        let raised = stop
            .send(STOP_REQUEST)
            .map(|()| json!({"stopping": true}))
            .map_err(|_| ToolError::new(ErrorCode::Internal, "The service could not be told to stop."));
        async move { raised }
    })]
}

/// The operations of this crate, over the service's one dispatcher and its
/// side of the line between computers.
pub fn builtin_ops(
    dispatcher: &Dispatcher,
    health: &Arc<Health>,
    pid: u32,
    link: &Link,
    log: &Log,
) -> Vec<Op> {
    operations(dispatcher, health, pid, link, log, false)
}

/// The operations of the service that serves only its own computer: the four of
/// the inside channel it needs, and no `leave`. Its `status` says this computer is alone (the
/// line it is given is an empty main computer, which it does not call a main computer).
pub fn local_ops(dispatcher: &Dispatcher, health: &Arc<Health>, pid: u32, link: &Link, log: &Log) -> Vec<Op> {
    operations(dispatcher, health, pid, link, log, true)
}

fn operations(
    dispatcher: &Dispatcher,
    health: &Arc<Health>,
    pid: u32,
    link: &Link,
    log: &Log,
    alone: bool,
) -> Vec<Op> {
    let call = {
        let dispatcher = dispatcher.clone();
        Op::new(OP_CALL, move |params| {
            let dispatcher = dispatcher.clone();
            async move { call(&dispatcher, &params).await }
        })
    };
    let mark = |name: &'static str, hidden: bool| {
        let (dispatcher, link, log) = (dispatcher.clone(), link.clone(), log.clone());
        Op::new(name, move |params| {
            let (dispatcher, link, log) = (dispatcher.clone(), link.clone(), log.clone());
            async move {
                let caller = match params.get("caller").and_then(Value::as_str) {
                    Some(word) => inside_caller(word)?,
                    None => Caller::cli(),
                };
                let done = set_hidden(dispatcher.context(), &link, text(&params, "id")?, hidden).await?;
                log.line(&mark_line(&done, caller.kind().as_str()));
                Ok(done)
            }
        })
    };
    let status = {
        let (dispatcher, health, link) = (dispatcher.clone(), health.clone(), link.clone());
        Op::new(OP_STATUS, move |_params| {
            let result = status(&dispatcher, &health, pid, &link);
            async move { Ok(result) }
        })
    };
    let leave = {
        let (dispatcher, link) = (dispatcher.clone(), link.clone());
        Op::new(OP_LEAVE, move |_params| {
            let (dispatcher, link) = (dispatcher.clone(), link.clone());
            async move { leave(dispatcher.context().store(), &link).await }
        })
    };
    let mut ops = vec![call, mark(OP_HIDE, true), mark(OP_UNHIDE, false), status];
    if !alone {
        ops.push(leave);
    }
    ops
}

/// Run the tool a `call` request names.
async fn call(dispatcher: &Dispatcher, params: &Value) -> ToolResult {
    let caller = inside_caller(text(params, "caller")?)?;
    let tool = text(params, "tool")?;
    let input = params.get("input").cloned().unwrap_or(Value::Null);
    dispatcher.call(&caller, tool, input).await
}

/// Put the hidden mark on the session `id` names (an address,
/// `<host>/<address>` or a name), or take it off. The session must be a
/// running one; a finished one needs no mark, its marks are forgotten.
///
/// A session of this computer is marked here. A session of another
/// computer is marked there: the request is passed over the line, and the
/// mark is written to that computer's own store.
///
/// The answer is `{id, host, name, hidden, changed}`.
pub async fn set_hidden(context: &ToolContext, link: &Link, id: &str, hidden: bool) -> ToolResult {
    let here = tenawa_link::set_hidden(context.this_computer(), id, hidden).await;
    let not_here = match here {
        Err(error) if error.code == ErrorCode::NotFound => error,
        decided => return decided,
    };
    // Not a session of this computer: one of another computer, then.
    let computers = context.computers();
    let view = SessionsView::new(computers.sessions(Audience::Inside, None).await, computers.hosts());
    let row = match view.find(id, Finished::NotFound) {
        Ok(row) if row.host != context.host() => row,
        // This computer's own after all (its name was typed in another
        // letter case).
        Ok(row) => return tenawa_link::set_hidden(context.this_computer(), &row.id, hidden).await,
        // A computer that cannot be asked may hold it: said as that.
        Err(error) if matches!(error.code, ErrorCode::HostUnavailable | ErrorCode::MainUnreachable) => {
            return Err(error);
        }
        Err(error) if error.code == ErrorCode::Ambiguous => return Err(error),
        Err(_) => return Err(not_here),
    };
    let address = local_address(&row.host, &row.id);
    let mut answer = match link {
        Link::Main(hub) | Link::Alone(hub) => hub.mark_on(&row.host, address, hidden).await?,
        Link::Member(member) => member.mark_elsewhere(&row.host, address, hidden).await?,
    };
    // As this computer names that session.
    answer["id"] = json!(row.id);
    Ok(answer)
}

/// The service log's line about a hide or unhide that was done: which
/// session of which computer, hidden or shown, and who asked. Nothing the
/// session shows or is called.
fn mark_line(done: &Value, caller: &str) -> String {
    let (id, host) = (done["id"].as_str().unwrap_or_default(), done["host"].as_str().unwrap_or_default());
    let what = match (done["hidden"] == true, done["changed"] == true) {
        (true, true) => "is hidden now",
        (true, false) => "was hidden already",
        (false, true) => "is shown again",
        (false, false) => "was not hidden",
    };
    format!("session {id} of computer {host} {what} (asked by the inside caller `{caller}`)")
}

/// What the service knows about itself:
/// `{pid, version, host, since, last_error, unrecorded_calls,
/// last_outside_request, link}`.
///
/// `last_outside_request` is when a request last came in by the outside
/// address's host name since the service started (RFC 3339), or `null`:
/// only a time, kept in memory.
///
/// `link` is this computer's place among the computers: on the main
/// computer `{role: "main", computers: [{host, connected}]}` (the joined
/// computers), on a joined one `{role: "member", reached, refused,
/// main_host, problem}`, and on a computer that serves only itself (the
/// service of this computer only) `{role: "alone"}`.
fn status(dispatcher: &Dispatcher, health: &Health, pid: u32, link: &Link) -> Value {
    let link = match link {
        // A computer that serves only itself is alone, not a main computer without computers.
        Link::Alone(_) => json!({"role": "alone"}),
        Link::Main(hub) => {
            let computers: Vec<Value> = hub
                .status()
                .into_iter()
                .map(|member| json!({"host": member.host, "connected": member.connected}))
                .collect();
            json!({"role": "main", "computers": computers})
        }
        Link::Member(member) => {
            let state = member.state();
            json!({"role": "member", "reached": state.reachable, "refused": state.refused,
                "main_host": state.main_host, "problem": state.problem})
        }
    };
    json!({
        "pid": pid,
        "version": env!("CARGO_PKG_VERSION"),
        "host": dispatcher.context().host(),
        "since": rfc3339(health.started()),
        "last_error": health.last_error_json(),
        "unrecorded_calls": dispatcher.unrecorded_calls(),
        "last_outside_request": health.last_outside_request_json(),
        "link": link,
    })
}

/// Take this computer away from its main computer: tell the main computer
/// (which removes this computer's connection there), then forget the key
/// and the main address. The key is forgotten also when the main computer
/// could not be told; its connection there then has to be revoked there.
///
/// The answer is `{left: true, told_main}`.
async fn leave(store: &Store, link: &Link) -> ToolResult {
    let Link::Member(member) = link else {
        return Err(ToolError::new(
            ErrorCode::Unsupported,
            "This computer is not joined to a main computer: there is nothing to leave.",
        ));
    };
    let told_main = member.leave().await.is_ok();
    forget_main(store).map_err(store_failure)?;
    Ok(json!({"left": true, "told_main": told_main}))
}

/// Forget the main computer: the join key, the role, the main address and
/// the extra certificate authorities. The computer's name stays.
pub fn forget_main(store: &Store) -> Result<(), StoreError> {
    store.delete_join_key()?;
    store.update_settings(|settings| {
        settings.role = None;
        settings.main_address = None;
        settings.main_ca_file = None;
    })?;
    Ok(())
}

/// The text a request gives for `key`.
fn text<'a>(params: &'a Value, key: &str) -> ToolResult<&'a str> {
    params
        .get(key)
        .and_then(Value::as_str)
        .filter(|text| !text.is_empty())
        .ok_or_else(|| ToolError::new(ErrorCode::InvalidInput, format!("`{key}` is required.")))
}

fn store_failure(error: StoreError) -> ToolError {
    ToolError::new(ErrorCode::Internal, format!("tenawa could not use its own files: {error}."))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::channel::Ops;
    use std::path::PathBuf;
    use tenawa_agents::AgentSet;
    use tenawa_core::Level;
    use tenawa_core::names::Dirs;
    use tenawa_engine::fake::FakeEngine;
    use tenawa_store::chrono::{DateTime, Utc};
    use tenawa_store::{Mark, Store};
    use tenawa_tools::{Caller, ManualClock, builtin_tools};

    struct Bench {
        root: PathBuf,
        engine: Arc<FakeEngine>,
        store: Store,
        dispatcher: Dispatcher,
        ops: Ops,
        logged: Logged,
    }

    /// What the service wrote to its log, kept for the test to read.
    #[derive(Clone, Default)]
    struct Logged(Arc<std::sync::Mutex<Vec<u8>>>);

    impl std::io::Write for Logged {
        fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
            self.0.lock().unwrap().extend_from_slice(bytes);
            Ok(bytes.len())
        }

        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    impl Logged {
        fn lines(&self) -> Vec<String> {
            String::from_utf8(self.0.lock().unwrap().clone()).unwrap().lines().map(str::to_string).collect()
        }
    }

    impl Drop for Bench {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.root);
        }
    }

    fn bench(name: &str) -> Bench {
        let root = std::env::temp_dir().join(format!("tenawa-ops-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let store = Store::open(&Dirs { config: root.join("config"), data: root.join("data") }).unwrap();
        let engine = Arc::new(FakeEngine::new());
        let start = DateTime::parse_from_rfc3339("2026-03-01T10:00:00Z").unwrap().with_timezone(&Utc);
        let clock = Arc::new(ManualClock::new(start));
        let context =
            ToolContext::new(engine.clone(), store.clone(), AgentSet::builtin(), "box", clock.clone());
        let dispatcher = Dispatcher::new(context, builtin_tools([]).unwrap());
        let link = Link::Main(tenawa_link::Hub::new(
            dispatcher.context().this_computer().clone(),
            tenawa_link::Timing::default(),
        ));
        let logged = Logged::default();
        let log = Log::to(logged.clone(), clock.clone());
        let ops = Ops::new(builtin_ops(&dispatcher, &Arc::new(Health::new(clock)), 4242, &link, &log));
        Bench { root, engine, store, dispatcher, ops, logged }
    }

    impl Bench {
        async fn ask(&self, op: &str, params: Value) -> Value {
            let line = json!({"op": op, "params": params}).to_string();
            serde_json::from_str(&self.ops.answer(&line).await).unwrap()
        }

        /// The ids `caller` sees in `overview`.
        async fn seen_by(&self, caller: &Caller) -> Vec<String> {
            let overview = self.dispatcher.call(caller, "overview", json!({"scope": "all"})).await.unwrap();
            let rows = overview["sessions"].as_array().unwrap();
            rows.iter().map(|row| row["id"].as_str().unwrap().to_string()).collect()
        }
    }

    #[tokio::test]
    async fn the_table_is_call_hide_unhide_status_and_leave() {
        assert_eq!(bench("table").ops.names(), ["call", "hide", "leave", "status", "unhide"]);
    }

    #[tokio::test]
    async fn a_computer_that_is_not_joined_has_nothing_to_leave() {
        let bench = bench("leave");
        let answer = bench.ask("leave", json!({})).await;
        assert_eq!(answer["error"]["error"], "unsupported", "{answer}");
    }

    #[test]
    fn forgetting_the_main_computer_keeps_the_name_and_nothing_else_of_the_join() {
        let bench = bench("forget");
        bench.store.save_join_key(&tenawa_store::Secret::new("tnw_join")).unwrap();
        bench
            .store
            .update_settings(|settings| {
                settings.role = Some(tenawa_store::Role::Member);
                settings.host = Some("mb".to_string());
                settings.main_address = Some("https://main.example".to_string());
                settings.main_ca_file = Some(PathBuf::from("/etc/own-ca.pem"));
            })
            .unwrap();
        forget_main(&bench.store).unwrap();
        let settings = bench.store.settings().unwrap();
        assert_eq!((settings.role, settings.main_address, settings.main_ca_file), (None, None, None));
        assert_eq!(settings.host.as_deref(), Some("mb"));
        assert_eq!(bench.store.join_key().unwrap(), None);
    }

    #[tokio::test]
    async fn hiding_is_no_tool_and_only_the_inside_channel_does_it() {
        for name in [OP_HIDE, OP_UNHIDE] {
            assert!(tenawa_core::tools::tool(name).is_none(), "`{name}` must not be a tool");
        }
        let bench = bench("no-tool");
        let address = bench.engine.add_terminal(json!({"name": "secret"}));
        // Asked for as a tool, by whichever caller: there is no such tool.
        for caller in [Caller::cli(), Caller::connection("app", Level::Full)] {
            let refused = bench.dispatcher.call(&caller, "hide", json!({"id": address})).await.unwrap_err();
            assert_eq!(refused.code, ErrorCode::InvalidInput);
        }
        let through_call =
            bench.ask("call", json!({"caller": "cli", "tool": "hide", "input": {"id": address}})).await;
        assert_eq!(through_call["error"]["error"], "invalid_input");
        assert!(bench.store.marked(Mark::Hidden).unwrap().is_empty());
    }

    #[tokio::test]
    async fn a_hidden_session_is_gone_for_a_connection_and_still_there_for_the_command_line() {
        let bench = bench("hide");
        let shown = bench.engine.add_terminal(json!({"name": "shown"}));
        let secret = bench.engine.add_terminal(json!({"name": "secret"}));
        let outside = Caller::connection("app", Level::Full);
        assert_eq!(bench.seen_by(&outside).await, [shown.clone(), secret.clone()]);

        // By name, as a person would say it.
        let hidden = bench.ask("hide", json!({"id": "secret"})).await;
        assert_eq!(
            hidden,
            json!({"ok": true, "result":
                {"id": secret, "host": "box", "name": "secret", "hidden": true, "changed": true}})
        );
        assert_eq!(bench.seen_by(&outside).await, std::slice::from_ref(&shown));
        assert_eq!(bench.seen_by(&Caller::cli()).await, [shown.clone(), secret.clone()]);
        let overview = bench.dispatcher.call(&Caller::stdio(), "overview", json!({"scope": "all"})).await;
        assert_eq!(overview.unwrap()["sessions"][1]["hidden"], true);
        // Hiding again changes nothing.
        assert_eq!(bench.ask("hide", json!({"id": secret})).await["result"]["changed"], false);

        let unhidden = bench.ask("unhide", json!({"id": format!("box/{secret}")})).await;
        assert_eq!(unhidden["result"]["changed"], true);
        assert_eq!(bench.seen_by(&outside).await, [shown, secret]);
    }

    #[tokio::test]
    async fn hiding_and_showing_again_leave_one_line_each_in_the_service_log() {
        let bench = bench("logged");
        let secret = bench.engine.add_terminal(json!({"name": "payroll", "title": "salaries"}));
        bench.engine.set_screen(&secret, "the screen of the session");

        assert_eq!(bench.ask("hide", json!({"id": "payroll", "caller": "cli"})).await["ok"], true);
        assert_eq!(bench.ask("hide", json!({"id": secret})).await["ok"], true);
        assert_eq!(bench.ask("unhide", json!({"id": secret, "caller": "stdio"})).await["ok"], true);
        assert_eq!(
            bench.logged.lines(),
            [
                format!(
                    "2026-03-01T10:00:00Z tenawa: session {secret} of computer box is hidden now (asked by the inside caller `cli`)"
                ),
                format!(
                    "2026-03-01T10:00:00Z tenawa: session {secret} of computer box was hidden already (asked by the inside caller `cli`)"
                ),
                format!(
                    "2026-03-01T10:00:00Z tenawa: session {secret} of computer box is shown again (asked by the inside caller `stdio`)"
                ),
            ]
        );
        // Neither what the session is called nor anything it shows.
        let all = bench.logged.lines().join("\n");
        for text in ["payroll", "salaries", "screen"] {
            assert!(!all.contains(text), "`{text}` is in the log: {all}");
        }

        // A caller that is no inside caller is refused, and nothing is written or changed.
        let refused = bench.ask("hide", json!({"id": secret, "caller": "connection"})).await;
        assert_eq!(refused["error"]["error"], "invalid_input", "{refused}");
        // Nor does a call that does nothing.
        assert_eq!(bench.ask("hide", json!({"id": "t999"})).await["error"]["error"], "not_found");
        assert_eq!(bench.logged.lines().len(), 3);
        assert!(bench.store.marked(Mark::Hidden).unwrap().is_empty());
    }

    #[tokio::test]
    async fn unhide_finds_a_mark_under_either_spelling() {
        let bench = bench("spelling");
        let address = bench.engine.add_terminal(json!({}));
        bench.store.set_mark(Mark::Hidden, &format!("box/{address}")).unwrap();
        assert_eq!(bench.ask("unhide", json!({"id": address})).await["result"]["changed"], true);
        assert!(bench.store.marked(Mark::Hidden).unwrap().is_empty());
    }

    #[tokio::test]
    async fn only_a_running_session_of_this_computer_can_be_hidden() {
        let bench = bench("unknown");
        let finished = bench.engine.add_terminal(json!({}));
        bench.engine.finish(&finished, 0);
        for id in ["t999", "elsewhere/t1", finished.as_str()] {
            let answer = bench.ask("hide", json!({"id": id})).await;
            assert_eq!(answer["error"]["error"], "not_found", "{id}");
        }
        assert_eq!(bench.ask("hide", json!({})).await["error"]["error"], "invalid_input");
        assert!(bench.store.marked(Mark::Hidden).unwrap().is_empty());

        bench.engine.set_down(true);
        assert_eq!(bench.ask("hide", json!({"id": "t1"})).await["error"]["error"], "engine_down");
    }

    #[tokio::test]
    async fn a_call_runs_as_an_inside_caller_and_never_as_a_connection() {
        let bench = bench("call");
        bench.engine.add_terminal(json!({}));
        for caller in ["cli", "stdio"] {
            let answer = bench
                .ask("call", json!({"caller": caller, "tool": "overview", "input": {"scope": "all"}}))
                .await;
            assert_eq!(answer["ok"], true, "{answer}");
            // Inside callers see the `hidden` field of a row.
            assert_eq!(answer["result"]["sessions"][0]["hidden"], false);
        }
        for caller in [json!("connection"), json!("app"), Value::Null] {
            let answer = bench.ask("call", json!({"caller": caller, "tool": "overview"})).await;
            assert_eq!(answer["error"]["error"], "invalid_input", "{caller}");
        }
        // Both inside calls are in the history, under their own caller.
        let history = bench.dispatcher.call(&Caller::cli(), "history", json!({})).await.unwrap();
        let kinds: Vec<&str> = history["entries"]
            .as_array()
            .unwrap()
            .iter()
            .map(|line| line["caller_kind"].as_str().unwrap())
            .collect();
        assert!(kinds.contains(&"cli") && kinds.contains(&"stdio"), "{history}");
        assert!(!kinds.contains(&"connection"), "{history}");
    }

    #[tokio::test]
    async fn status_says_who_the_service_is() {
        let bench = bench("status");
        let answer = bench.ask("status", json!({})).await;
        assert_eq!(
            answer["result"],
            json!({"pid": 4242, "version": env!("CARGO_PKG_VERSION"), "host": "box",
                "since": "2026-03-01T10:00:00Z", "last_error": null, "unrecorded_calls": 0,
                "last_outside_request": null, "link": {"role": "main", "computers": []}})
        );
    }
}
