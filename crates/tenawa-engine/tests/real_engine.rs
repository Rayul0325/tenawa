#![cfg(unix)]
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
//! The socket client against a real engine in an isolated space.

mod common;

use common::{client, eventually, labels, program};
use serde_json::json;
use std::collections::BTreeMap;
use std::time::Duration;
use tenawa_engine::{
    AttachEnd, AttachEvent, AttachRequest, Attachment, Change, ChangeStream, Engine, EngineConfig,
    EngineError, EngineExt, EngineStart, ListQuery, SendOptions, SnapshotCause, StartOutcome,
    SubscribeOptions, ensure_running,
};
use tenawa_testkit::EngineSpace;
use tenawa_testkit::agent::{Report, TestAgent, scripted_argv};

const PATIENCE: Duration = Duration::from_secs(15);

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn round_trip_start_list_read_send_end() {
    let space = EngineSpace::start().unwrap();
    let engine = client(&space);

    let hello = engine.hello().await.unwrap();
    assert!(tenawa_core::engine::version_supported(&hello.version));
    assert!(hello.methods.iter().any(|method| method == "terminal.attach"));
    assert_eq!(hello.raw()["version"], json!(hello.version));

    // Start.
    let mut request = program(&space, ["/bin/sh", "-c", "echo ready; exec cat"]);
    request.name = Some("echoer".to_string());
    request.labels = labels(&[("tenawa.origin", "opened")]);
    request.size = Some((100, 30));
    let started = engine.run(&request).await.unwrap();
    assert!(started.is_live());
    assert_eq!(started.name.as_deref(), Some("echoer"));
    assert_eq!((started.cols, started.rows), (100, 30));
    assert_eq!(started.parent, None);
    let address = started.address.clone();

    // List and get: the same facts, with the engine's raw JSON beside them.
    let listed = engine.list(&ListQuery::default()).await.unwrap();
    assert_eq!(
        listed.iter().map(|terminal| terminal.address.as_str()).collect::<Vec<_>>(),
        [address.as_str()]
    );
    assert_eq!(listed[0].labels, labels(&[("tenawa.origin", "opened")]));
    assert_eq!(listed[0].raw()["address"], json!(address));
    let by_label = ListQuery { all: false, labels: labels(&[("tenawa.origin", "captured")]) };
    assert!(engine.list(&by_label).await.unwrap().is_empty());
    let got = engine.get("echoer").await.unwrap();
    assert_eq!(got.address, address);
    assert_eq!(got.cwd, space.home().display().to_string());

    // Read, send, read again.
    let screen = eventually(PATIENCE, "the program's first output", || async {
        let screen = engine.read(&address, 0).await.unwrap();
        screen.text.contains("ready").then_some(screen)
    })
    .await;
    assert_eq!(screen.how, "screen");
    let sent = engine.send(&address, "hello engine", &SendOptions::default()).await.unwrap();
    assert_eq!(sent.status, None, "a plain program reports no status");
    eventually(PATIENCE, "the sent text on the screen", || async {
        engine.read(&address, 0).await.unwrap().text.contains("hello engine").then_some(())
    })
    .await;
    let pressed = engine.keys(&address, &["x".to_string(), "enter".to_string()]).await.unwrap();
    assert_eq!(pressed.turn, 0);

    // Labels: set one, remove one.
    let relabeled =
        engine.label(&address, &labels(&[("tenawa.origin", ""), ("tenawa.kept", "true")])).await.unwrap();
    assert_eq!(relabeled.labels, labels(&[("tenawa.kept", "true")]));

    // A live terminal cannot be removed; the engine's own word says why.
    let refused = engine.remove(&address).await.unwrap_err();
    assert_eq!(refused.kind(), Some("live"));

    // End.
    let ended = engine.kill(&address).await.unwrap();
    assert!(ended.is_finished());
    assert_eq!(ended.reason.as_deref(), Some("killed"));
    let after = engine.send(&address, "anyone there?", &SendOptions::default()).await.unwrap_err();
    assert!(after.is_finished(), "a finished terminal is distinguishable: {after:?}");
    assert!(engine.list(&ListQuery::default()).await.unwrap().is_empty());
    let all = engine.list(&ListQuery { all: true, labels: BTreeMap::new() }).await.unwrap();
    assert_eq!(all.len(), 1);
    assert!(all[0].is_finished());

    // Remove.
    assert_eq!(engine.remove(&address).await.unwrap().removed, address);
    assert!(engine.get(&address).await.unwrap_err().is_not_found());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn generic_call_wait_interrupt_and_the_function_list() {
    let space = EngineSpace::start().unwrap();
    let engine = client(&space);

    // Any engine function by name, raw arguments in, raw result out.
    let status = engine.call("server.status", json!({}), None).await.unwrap();
    assert_eq!(status["live"], json!(0));
    let unknown = engine.call("no.such.function", json!({}), None).await.unwrap_err();
    assert_eq!(unknown.kind(), Some("unknown_method"));

    let functions = engine.functions().await.unwrap();
    let send = functions.iter().find(|function| function.function == "terminal.send").unwrap();
    assert!(send.about.starts_with("Paste text"));
    assert!(send.args.iter().any(|arg| arg.name == "text" && arg.required));
    assert!(send.args.iter().any(|arg| arg.name == "force" && !arg.required));
    let hello = engine.hello().await.unwrap();
    for method in &hello.methods {
        assert!(functions.iter().any(|function| &function.function == method), "{method} is described");
    }

    let terminal = engine.run(&program(&space, ["/bin/sh", "-c", "sleep 30"])).await.unwrap();
    let waited = engine
        .wait(
            &terminal.address,
            &tenawa_engine::WaitOptions { limit: Some(Duration::from_millis(200)), output: None },
        )
        .await
        .unwrap();
    assert!(!waited.ended);
    assert_eq!(waited.reason, "timeout");
    let interrupted = engine.interrupt(&terminal.address, Some(Duration::from_secs(5))).await.unwrap();
    assert_eq!(interrupted.key, "ctrl+c");
    assert_eq!(interrupted.outcome, "exited");
    let kept = engine.keep(&terminal.address, true).await.unwrap_err();
    assert!(kept.kind().is_some(), "keep on a finished terminal is refused by the engine: {kept:?}");
}

async fn output_until(attachment: &mut Attachment, needle: &str) -> String {
    let mut seen = Vec::new();
    let wait = async {
        loop {
            match attachment.next().await {
                AttachEvent::Output(bytes) => {
                    seen.extend_from_slice(&bytes);
                    if String::from_utf8_lossy(&seen).contains(needle) {
                        return;
                    }
                }
                AttachEvent::Resize { .. } => {}
                AttachEvent::End(end) => panic!("stream ended ({end:?}) before `{needle}`"),
            }
        }
    };
    if tokio::time::timeout(PATIENCE, wait).await.is_err() {
        panic!("no `{needle}` in the output: {:?}", String::from_utf8_lossy(&seen));
    }
    String::from_utf8_lossy(&seen).into_owned()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn attach_stream_round_trip() {
    let space = EngineSpace::start().unwrap();
    let engine = client(&space);
    let terminal = engine.run(&program(&space, ["/bin/sh"])).await.unwrap();

    let mut attachment = engine.attach(AttachRequest::new(&terminal.address, 90, 30)).await.unwrap();
    assert_eq!(attachment.terminal().address, terminal.address);
    assert!(attachment.raw()["channel"].is_u64());

    // Output arrives and input goes in: the program sees the attach size.
    // (The quotes keep the marker out of the echoed command line.)
    attachment.write(b"stty size; echo first-''done\n").await.unwrap();
    let output = output_until(&mut attachment, "first-done\r\n").await;
    assert!(output.contains("30 90"), "the program sees 30 rows by 90 columns: {output:?}");

    // A resize is forwarded to the program.
    attachment.resize(100, 40).await.unwrap();
    attachment.write(b"stty size; echo second-''done\n").await.unwrap();
    let output = output_until(&mut attachment, "second-done\r\n").await;
    assert!(output.contains("40 100"), "the program sees the new size: {output:?}");
    assert_eq!(engine.get(&terminal.address).await.unwrap().cols, 100);

    // The exit code comes back at the end.
    attachment.write(b"exit 7\n").await.unwrap();
    let end = tokio::time::timeout(PATIENCE, attachment.wait()).await.unwrap();
    assert_eq!(end.exit_code(), Some(7));
    assert!(matches!(&end, AttachEnd::Closed { reason: Some(reason), .. } if reason == "exited"), "{end:?}");

    // Attaching to the finished terminal is refused, distinguishably.
    let refused = engine.attach(AttachRequest::new(&terminal.address, 90, 30)).await.unwrap_err();
    assert!(refused.is_finished(), "{refused:?}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn attach_detach_leaves_the_program_running() {
    let space = EngineSpace::start().unwrap();
    let engine = client(&space);
    let terminal = engine.run(&program(&space, ["/bin/sh"])).await.unwrap();
    let mut attachment = engine.attach(AttachRequest::new(&terminal.address, 80, 24)).await.unwrap();
    attachment.detach().await.unwrap();
    let end = tokio::time::timeout(PATIENCE, attachment.wait()).await.unwrap();
    assert_eq!(end, AttachEnd::Detached);
    assert!(engine.get(&terminal.address).await.unwrap().is_live());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn attach_output_keeps_flowing_past_the_engine_credit_window() {
    let space = EngineSpace::start().unwrap();
    let engine = client(&space);
    let terminal = engine.run(&program(&space, ["/bin/sh"])).await.unwrap();
    let mut attachment = engine.attach(AttachRequest::new(&terminal.address, 80, 24)).await.unwrap();
    // 600 000 bytes: more than twice the 256 KiB the engine sends unacknowledged.
    attachment.write(b"head -c 600000 /dev/zero | tr '\\0' 'x'; echo; echo all-''of-it\n").await.unwrap();
    let output = output_until(&mut attachment, "all-of-it\r\n").await;
    assert!(output.matches('x').count() >= 600_000, "got {} bytes", output.len());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn engine_absent_is_engine_down() {
    let space = EngineSpace::new().unwrap();
    let engine = client(&space);
    let error = engine.list(&ListQuery::default()).await.unwrap_err();
    assert!(error.is_down(), "{error:?}");
    let attach = engine.attach(AttachRequest::new("t1", 80, 24)).await.unwrap_err();
    assert!(attach.is_down());
    assert!(!space.engine_running(), "looking for the engine must never start it");
}

async fn next_change(stream: &mut ChangeStream) -> Change {
    tokio::time::timeout(PATIENCE, stream.next()).await.expect("a change in time").expect("an open stream")
}

async fn next_event(stream: &mut ChangeStream, kind: &str) -> tenawa_engine::EngineEvent {
    loop {
        match next_change(stream).await {
            Change::Event(event) if event.kind == kind => return event,
            Change::Event(_) => {}
            other => panic!("expected a `{kind}` event, got {other:?}"),
        }
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn reconnects_and_subscribes_again_after_a_drop() {
    let mut space = EngineSpace::start().unwrap();
    let engine = client(&space);
    let options = SubscribeOptions { retry_every: Duration::from_millis(50), ..SubscribeOptions::default() };
    let mut changes = engine.subscribe(options);

    let first = next_change(&mut changes).await;
    assert!(
        matches!(&first, Change::Snapshot { cause: SnapshotCause::Initial, terminals, .. } if terminals.is_empty())
    );
    assert!(!first.may_have_missed());

    let terminal = engine.run(&program(&space, ["/bin/sh", "-c", "exec cat"])).await.unwrap();
    let created = next_event(&mut changes, "created").await;
    assert_eq!(created.terminal.as_deref(), Some(terminal.address.as_str()));
    assert_eq!(created.data["address"], json!(terminal.address));

    // The engine goes away: the consumer is told, and calls say engine_down.
    space.stop_engine().unwrap();
    let dropped = loop {
        match next_change(&mut changes).await {
            Change::Event(_) => {}
            other => break other,
        }
    };
    assert!(matches!(&dropped, Change::Disconnected { error } if error.is_down()), "{dropped:?}");
    assert!(dropped.may_have_missed());
    assert!(engine.get(&terminal.address).await.unwrap_err().is_down());

    // It comes back: the stream subscribes again by itself and says that
    // changes may have been missed.
    space.start_engine().unwrap();
    let again = loop {
        match next_change(&mut changes).await {
            Change::Disconnected { .. } => {}
            other => break other,
        }
    };
    assert!(matches!(&again, Change::Snapshot { cause: SnapshotCause::Reconnected, .. }), "{again:?}");
    assert!(again.may_have_missed());

    let second = engine.run(&program(&space, ["/bin/sh", "-c", "exec cat"])).await.unwrap();
    let created = next_event(&mut changes, "created").await;
    assert_eq!(created.terminal.as_deref(), Some(second.address.as_str()));
}

fn start_config(space: &EngineSpace, start: EngineStart) -> EngineConfig {
    EngineConfig {
        socket: space.socket_path(),
        program: space.hc_path(),
        login_shell: "/bin/sh".into(),
        env: space.env(),
        start,
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn external_never_starts_a_stopped_engine() {
    let space = EngineSpace::new().unwrap();
    let outcome = ensure_running(&start_config(&space, EngineStart::External), PATIENCE).await;
    assert!(matches!(&outcome, Err(error) if error.is_down()), "{outcome:?}");
    assert!(!space.engine_running());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn self_starts_a_stopped_engine_with_the_login_shell_environment() {
    let space = EngineSpace::new().unwrap();
    // What only a login shell reads: the profile in the (scratch) home.
    std::fs::write(space.home().join(".profile"), "export TENAWA_TEST_FROM_LOGIN=from-the-profile\n")
        .unwrap();
    let config = start_config(&space, EngineStart::Own);

    assert_eq!(ensure_running(&config, PATIENCE).await.unwrap(), StartOutcome::Started);
    assert!(space.engine_running());
    assert_eq!(ensure_running(&config, PATIENCE).await.unwrap(), StartOutcome::AlreadyRunning);
    // With the engine up, `external` is satisfied too.
    let external = start_config(&space, EngineStart::External);
    assert_eq!(ensure_running(&external, PATIENCE).await.unwrap(), StartOutcome::AlreadyRunning);

    // The engine got the login environment, and nothing from this process:
    // only `config.env` and what the login shell added.
    let engine = client(&space);
    let script = "echo \"login=[$TENAWA_TEST_FROM_LOGIN] cargo=[$CARGO_PKG_NAME]\"; exec cat";
    assert!(std::env::var("CARGO_PKG_NAME").is_ok(), "the test process itself has this variable");
    let terminal = engine.run(&program(&space, ["/bin/sh", "-c", script])).await.unwrap();
    let text = eventually(PATIENCE, "the environment report", || async {
        let text = engine.read(&terminal.address, 0).await.unwrap().text.clone();
        text.contains("login=").then_some(text)
    })
    .await;
    assert!(text.contains("login=[from-the-profile]"), "{text}");
    assert!(text.contains("cargo=[]"), "{text}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_login_shell_that_does_not_find_hc_starts_the_engine_from_the_install_folder() {
    let space = EngineSpace::new().unwrap();
    // The login shell's PATH has no `hc`; the install folder of the (scratch)
    // home has one: a link to the space's shim, the way the engine's installer
    // links `hc` to its program.
    let mut config = start_config(&space, EngineStart::Own);
    config.program = tenawa_core::engine::PROGRAM.into();
    config.env.insert("PATH".to_string(), "/usr/bin:/bin".to_string());
    let probe = std::process::Command::new("/bin/sh")
        .args(["-l", "-c", "command -v hc"])
        .env_clear()
        .envs(&config.env)
        .output()
        .unwrap();
    if probe.status.success() {
        let _ = std::io::Write::write_all(
            &mut std::io::stderr(),
            b"SKIPPED: a login shell finds a real hc of this computer on its own\n",
        );
        return;
    }
    let folder = tenawa_core::engine::install_dir(&space.home());
    std::fs::create_dir_all(&folder).unwrap();
    std::os::unix::fs::symlink(space.hc_path(), folder.join("hc")).unwrap();

    let outcome = ensure_running(&config, PATIENCE).await.unwrap();
    assert_eq!(outcome, StartOutcome::StartedFrom(folder.join("hc")));
    assert!(space.engine_running());
    assert_eq!(ensure_running(&config, PATIENCE).await.unwrap(), StartOutcome::AlreadyRunning);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_failed_start_is_engine_down_at_once() {
    let space = EngineSpace::new().unwrap();
    let mut config = start_config(&space, EngineStart::Own);
    config.program = space.root().join("no-such-engine");
    // The limit is an hour, yet a start command that failed is not waited for.
    let outcome = tokio::time::timeout(PATIENCE, ensure_running(&config, Duration::from_secs(3600)))
        .await
        .expect("a failed start comes back at once");
    let Err(EngineError::Down { reason }) = &outcome else { panic!("not down: {outcome:?}") };
    assert!(reason.contains("did not start"), "{reason}");
}

fn executable(space: &EngineSpace, name: &str, script: &str) -> std::path::PathBuf {
    use std::os::unix::fs::PermissionsExt;
    let path = space.root().join(name);
    std::fs::write(&path, script).unwrap();
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
    path
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_start_that_brings_no_engine_gives_up_at_the_limit() {
    let space = EngineSpace::new().unwrap();

    // The start command says it worked, but no engine ever answers. (The
    // limit leaves a busy computer ample time to run the login shell.)
    let mut config = start_config(&space, EngineStart::Own);
    config.program = executable(&space, "pretends", "#!/bin/sh\nexit 0\n");
    let limit = Duration::from_secs(4);
    let outcome = tokio::time::timeout(PATIENCE, ensure_running(&config, limit)).await.expect("gives up");
    assert!(
        matches!(&outcome, Err(EngineError::Down { reason }) if reason.contains("never answered")),
        "{outcome:?}"
    );

    // The start command itself never returns.
    config.program = executable(&space, "hangs", "#!/bin/sh\nexec sleep 600\n");
    let limit = Duration::from_millis(300);
    let outcome = tokio::time::timeout(PATIENCE, ensure_running(&config, limit)).await.expect("gives up");
    assert!(
        matches!(&outcome, Err(EngineError::Down { reason }) if reason.contains("took longer")),
        "{outcome:?}"
    );
}

/// The terminal's facts once `ready` holds for them.
async fn facts_when(
    engine: &tenawa_engine::SocketEngine,
    address: &str,
    what: &str,
    ready: impl Fn(&tenawa_engine::Terminal) -> bool,
) -> tenawa_engine::Terminal {
    eventually(PATIENCE, what, || async {
        let terminal = engine.get(address).await.unwrap();
        ready(&terminal).then_some(terminal)
    })
    .await
}

fn status_word(terminal: &tenawa_engine::Terminal) -> Option<&str> {
    terminal.status.as_ref().map(|status| status.state.as_str())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_test_agent_drives_status_and_turn() {
    let space = EngineSpace::start().unwrap();
    let engine = client(&space);
    let agent = TestAgent::in_space(&space).unwrap();
    let terminal = engine.run(&program(&space, agent.argv())).await.unwrap();
    let address = terminal.address.as_str();
    assert_eq!(terminal.status, None);
    assert!(!terminal.reported);
    let mut changes = engine.subscribe(SubscribeOptions::default());
    assert!(matches!(next_change(&mut changes).await, Change::Snapshot { .. }));

    // working: a status, and no turn yet.
    agent.report(&Report::working().progress(40).msg("building it").app("test-agent")).unwrap();
    let working = facts_when(&engine, address, "working", |t| status_word(t) == Some("working")).await;
    let status = working.status.as_ref().unwrap();
    assert_eq!(status.progress, Some(40));
    assert_eq!(status.msg.as_deref(), Some("building it"));
    assert_eq!(status.app.as_deref(), Some("test-agent"));
    assert!(working.reported);
    assert!(working.status_ms.is_some());
    assert_eq!(working.turn, 0);
    let event = next_event(&mut changes, "status").await;
    assert_eq!(event.terminal.as_deref(), Some(address));
    assert_eq!(event.data["status"]["state"], json!("working"));

    // blocked on a permission: the status left `working`, so the turn went up.
    agent.report(&Report::blocked("permission")).unwrap();
    let blocked = facts_when(&engine, address, "blocked", |t| status_word(t) == Some("blocked")).await;
    assert_eq!(blocked.status.as_ref().unwrap().kind.as_deref(), Some("permission"));
    assert_eq!(blocked.turn, 1);
    let turn = next_event(&mut changes, "turn").await;
    assert_eq!(turn.data, json!({"state": "blocked", "turn": 1}));
    // The engine refuses to type into a blocked program unless forced.
    let refused = engine.send(address, "y", &SendOptions::default()).await.unwrap_err();
    assert_eq!(refused.kind(), Some("blocked"));
    let only_if = SendOptions { only_if: Some("idle".to_string()), force: true, timeout: None };
    assert_eq!(engine.send(address, "y", &only_if).await.unwrap_err().kind(), Some("status_mismatch"));

    // working -> error, working -> done: one turn each; idle after done: none.
    for (report, word, turn) in [
        (Report::working(), "working", 1),
        (Report::error().msg("boom"), "error", 2),
        (Report::working(), "working", 2),
        (Report::done(), "done", 3),
        (Report::idle(), "idle", 3),
    ] {
        agent.report(&report).unwrap();
        let now = facts_when(&engine, address, word, |t| status_word(t) == Some(word)).await;
        assert_eq!(now.turn, turn, "turn after {word}");
    }

    // It prints on demand and ends on demand, with the code asked for.
    agent.print("a line from the agent").unwrap();
    eventually(PATIENCE, "the printed line", || async {
        engine.read(address, 0).await.unwrap().text.contains("a line from the agent").then_some(())
    })
    .await;
    agent.exit(3).unwrap();
    let ended = facts_when(&engine, address, "the exit", |t| t.is_finished()).await;
    assert_eq!(ended.exit_code, Some(3));
    assert_eq!(ended.reason.as_deref(), Some("exited"));
    assert_eq!(ended.status, None, "the status is cleared when the program ends");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_scripted_agent_reports_its_sequence_and_stays_alive() {
    let space = EngineSpace::start().unwrap();
    let engine = client(&space);
    let argv = scripted_argv(&[Report::working(), Report::blocked("question").msg("Which one?")]);
    let terminal = engine.run(&program(&space, argv)).await.unwrap();
    let blocked =
        facts_when(&engine, &terminal.address, "blocked", |t| status_word(t) == Some("blocked")).await;
    let status = blocked.status.as_ref().unwrap();
    assert_eq!(status.kind.as_deref(), Some("question"));
    assert_eq!(status.msg.as_deref(), Some("Which one?"));
    assert_eq!(blocked.turn, 1);
    assert!(blocked.is_live());
}

/// The engine goes on naming a terminal as the `parent` of the ones it
/// started after it holds no record of that terminal any more. (tenawa
/// keeps the address of a session that ended hidden from outside callers
/// for that reason, also when the session's own record is gone.)
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_child_names_its_parent_also_after_the_parents_record_is_removed() {
    let space = EngineSpace::start().unwrap();
    let engine = client(&space);
    let all = ListQuery { all: true, labels: BTreeMap::new() };
    let parent = engine.run(&program(&space, ["/bin/sh", "-c", "exec cat"])).await.unwrap();
    let child_of = |outlives: bool| {
        let mut request = program(&space, ["/bin/sh", "-c", "exec cat"]);
        request.no_parent = false;
        request.extra.insert("parent".to_string(), json!(parent.address));
        if outlives {
            request.extra.insert("outlive_parent".to_string(), json!(true));
        }
        request
    };
    let stays = engine.run(&child_of(true)).await.unwrap();
    let goes = engine.run(&child_of(false)).await.unwrap();
    assert_eq!(
        (stays.parent.as_deref(), goes.parent.as_deref()),
        (Some(parent.address.as_str()), Some(parent.address.as_str()))
    );

    // The parent ends: a child ends with it unless it was started to outlive it.
    assert!(engine.kill(&parent.address).await.unwrap().is_finished());
    eventually(PATIENCE, "the child that ends with its parent", || async {
        engine.get(&goes.address).await.unwrap().is_finished().then_some(())
    })
    .await;
    assert!(engine.get(&stays.address).await.unwrap().is_live());

    // The parent's record is removed: both children still name its address.
    assert_eq!(engine.remove(&parent.address).await.unwrap().removed, parent.address);
    assert!(engine.get(&parent.address).await.unwrap_err().is_not_found());
    let listed = engine.list(&all).await.unwrap();
    let named: Vec<(&str, &str, Option<&str>)> = listed
        .iter()
        .map(|terminal| (terminal.address.as_str(), terminal.state.as_str(), terminal.parent.as_deref()))
        .collect();
    let parent = Some(parent.address.as_str());
    assert_eq!(
        named,
        [(stays.address.as_str(), "live", parent), (goes.address.as_str(), "finished", parent)]
    );
}

/// An ordinary stop and start of the engine: the finished records are
/// still there afterwards (what ran is finished now), and the addresses go
/// on counting. An address is used a second time only after the engine's
/// state was wiped.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_stop_and_start_keeps_the_finished_records_and_goes_on_counting_addresses() {
    let mut space = EngineSpace::start().unwrap();
    let engine = client(&space);
    let all = ListQuery { all: true, labels: BTreeMap::new() };
    let first = engine.run(&program(&space, ["/bin/sh", "-c", "exec cat"])).await.unwrap();
    assert!(engine.kill(&first.address).await.unwrap().is_finished());
    let second = engine.run(&program(&space, ["/bin/sh", "-c", "exec cat"])).await.unwrap();

    space.stop_engine().unwrap();
    space.start_engine().unwrap();
    let listed = engine.list(&all).await.unwrap();
    let kept: Vec<(&str, &str, Option<&str>, Option<u64>)> = listed
        .iter()
        .map(|terminal| {
            (
                terminal.address.as_str(),
                terminal.state.as_str(),
                terminal.reason.as_deref(),
                terminal.created_ms,
            )
        })
        .collect();
    assert_eq!(
        kept,
        [
            (first.address.as_str(), "finished", Some("killed"), first.created_ms),
            (second.address.as_str(), "finished", Some("server_stop"), second.created_ms),
        ]
    );

    let third = engine.run(&program(&space, ["/bin/sh", "-c", "exec cat"])).await.unwrap();
    assert_eq!([first.address.as_str(), second.address.as_str(), third.address.as_str()], ["t1", "t2", "t3"]);
    assert!(third.created_ms > second.created_ms);
}
