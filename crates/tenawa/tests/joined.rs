#![cfg(unix)]
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
//! Several computers, with the real program: two services (a main computer
//! and one that joins it) in two isolated engine spaces on this one
//! computer, joined through a test-only encrypted front that stands in
//! for the tunnel of the main computer's outside address.
//!
//! The joining side is told to trust the front's test certificate the
//! proper way (`--ca-file`); nothing switches certificate checking off.

mod common;
mod fleet;
mod remote_support;

use common::{PATIENCE, TENAWA, cli, cli_json, engine, program, tenawa};
use fleet::{Fleet, LINE_PATIENCE, MAIN, MEMBER, can_run, in_time};
use portable_pty::{Child as WindowChild, CommandBuilder, MasterPty};
use remote_support::{Http, Mcp, assert_nowhere, entrance, inside, read, tenawa_folders};
use serde_json::{Value, json};
use std::io::{Read as _, Write};
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::process::{Child, Stdio};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tenawa_engine::EngineExt;
use tenawa_store::chrono::DateTime;
use tenawa_testkit::EngineSpace;
use tenawa_testkit::agent::{Report, TestAgent};

/// A command of the command line as a child process that is given time.
struct Calling {
    child: Child,
    started: Instant,
}

impl Calling {
    fn start(space: &EngineSpace, words: &[&str]) -> Calling {
        let child = tenawa(space)
            .args(words)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        Calling { child, started: Instant::now() }
    }

    fn is_under_way(&mut self) -> bool {
        self.child.try_wait().unwrap().is_none()
    }

    /// Wait for it to end: its exit code, what it printed, how long it took.
    fn end(mut self, what: &str) -> (i32, String, Duration) {
        let status = in_time(what, || self.child.try_wait().unwrap());
        let took = self.started.elapsed();
        let mut said = String::new();
        for stream in [
            self.child.stdout.take().map(|stream| Box::new(stream) as Box<dyn std::io::Read>),
            self.child.stderr.take().map(|stream| Box::new(stream) as Box<dyn std::io::Read>),
        ] {
            let _ = stream.unwrap().read_to_string(&mut said);
        }
        (status.code().unwrap_or(-1), said, took)
    }
}

impl Drop for Calling {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// Start a test agent named `name` in the space; its handle and its address.
async fn agent(space: &EngineSpace, name: &str, report: &Report) -> (TestAgent, String) {
    let agent = TestAgent::in_space(space).unwrap();
    let argv = agent.argv();
    let argv: Vec<&str> = argv.iter().map(String::as_str).collect();
    let address = engine(space).run(&program(space, name, &argv)).await.unwrap().address.clone();
    agent.report(report).unwrap();
    let wanted = report.body();
    let client = engine(space);
    let started = Instant::now();
    loop {
        let reported = client.get(&address).await.ok().and_then(|terminal| terminal.status.clone());
        if reported.is_some() {
            break;
        }
        assert!(started.elapsed() < LINE_PATIENCE, "the test agent never reported {wanted}");
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    (agent, address)
}

fn ids(rows: &Value) -> Vec<String> {
    rows.as_array().unwrap().iter().map(|row| row["id"].as_str().unwrap().to_string()).collect()
}

fn hosts(result: &Value) -> Vec<(String, bool)> {
    let lines = result["hosts"].as_array().unwrap();
    lines
        .iter()
        .map(|line| (line["host"].as_str().unwrap().to_string(), line["connected"].as_bool().unwrap()))
        .collect()
}

/// Run a tool on a computer's command line: `Ok(result)` or `Err(error object)`.
fn tool(space: &EngineSpace, words: &[&str]) -> Result<Value, Value> {
    let (code, answer) = cli_json(space, words);
    if code == 0 { Ok(answer) } else { Err(answer) }
}

fn mode_of(path: &Path) -> u32 {
    std::fs::metadata(path).unwrap().permissions().mode() & 0o777
}

/// The alerts of the main computer's ledger, as `(seq, host, id, kind)`.
fn alerts(space: &EngineSpace) -> Vec<(u64, String, String, String)> {
    let news = tool(space, &["whats_new"]).unwrap();
    let alerts = news["alerts"].as_array().unwrap();
    alerts
        .iter()
        .map(|alert| {
            let text = |key: &str| alert[key].as_str().unwrap().to_string();
            (alert["seq"].as_u64().unwrap(), text("host"), text("id"), text("kind"))
        })
        .collect()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_computer_joins_and_both_computers_work_as_one() {
    if !can_run("a_computer_joins_and_both_computers_work_as_one") {
        return;
    }
    let fleet = Fleet::new("");
    let (main, member) = (&fleet.main, &fleet.member);

    // ---- the join, approved by its confirmation number -------------------------
    let mut joining = fleet.joining(MEMBER);
    let number = joining.number();
    // Nothing exists before a person decides: no connection, no key, no role.
    assert!(cli_json(main, &["connections", "--json"]).1.as_array().unwrap().is_empty());
    assert!(!member.data_dir().join("join-key").exists());
    // The same list as logins, and the screen says which kind it is and who asks.
    let pending = cli_json(main, &["pending", "--json"]).1;
    let request = &pending["requests"][0];
    assert_eq!((&request["kind"], &request["host"]), (&json!("join"), &json!(MEMBER)), "{pending}");
    assert_eq!((&request["number"], &request["needs_level"]), (&json!(number), &json!(false)));
    // Approved as a join (no keyboard is there to be asked), and without a
    // level: none is asked for.
    let (code, out, err) = cli(main, &["approve", &number, "--join"]);
    assert_eq!(code, 0, "{out}{err}");
    assert!(out.contains("Join request: another computer asks to join this one"), "{out}");
    assert!(out.contains("Computer  mb"), "{out}");
    assert!(out.contains("Approved: the computer \"mb\" is joined"), "{out}");
    assert!(!out.contains("Level for this connection") && !err.contains("Level"), "{out}{err}");
    let (code, said) = joining.end();
    assert_eq!(code, 0, "{said}");
    assert!(said.contains("Joined: this computer is `mb` under the main computer `studio`"), "{said}");
    // While it waited, the command said until when: the moment the main
    // computer gives, as a local time with its offset (whichever local time
    // the computer that runs this test keeps).
    let until = said
        .lines()
        .find_map(|line| line.strip_prefix("Waiting for the approval (until ")?.strip_suffix(") ..."))
        .unwrap_or_else(|| panic!("until when it waits is not said: {said}"));
    let shown = DateTime::parse_from_str(until, "%Y-%m-%d %H:%M:%S %:z")
        .unwrap_or_else(|error| panic!("`{until}` is no local time with its offset: {error}"));
    let expires = DateTime::parse_from_rfc3339(request["expires_at"].as_str().unwrap()).unwrap();
    assert_eq!(shown.timestamp(), expires.timestamp(), "{until} is another moment than {expires}");

    // The same number a second time: already handled.
    let (code, again) = cli_json(main, &["approve", &number, "--json"]);
    assert_eq!(
        (code, &again["status"], &again["outcome"]),
        (1, &json!("already_handled"), &json!("approved"))
    );

    // What each computer keeps: the main one a `member` connection without
    // a level, the joined one its key (owner-only), its name, the address, the role.
    let connections = cli_json(main, &["connections", "--json"]).1;
    assert_eq!(connections.as_array().unwrap().len(), 1, "{connections}");
    assert_eq!(
        (&connections[0]["kind"], &connections[0]["name"], &connections[0]["level"]),
        (&json!("member"), &json!(MEMBER), &Value::Null)
    );
    let key_file = member.data_dir().join("join-key");
    assert_eq!(mode_of(&key_file), 0o600);
    let key = read(&key_file);
    assert!(key.starts_with("tnw_"), "the key as it was given");
    let settings = read(&member.config_dir().join("settings.toml"));
    assert!(settings.contains("role = \"member\"") && settings.contains("host = \"mb\""), "{settings}");
    assert!(settings.contains(&format!("main_address = \"{}\"", fleet.front.address())), "{settings}");
    // The running service picked it up without a restart.
    let pid = fleet.member_service.pid().to_string();
    fleet.wait_joined();
    fleet.member_service.wait_for_log(format!("(pid {pid}) as `mb` (joined to a main computer)"));

    // ---- one list, on either side -----------------------------------------------
    let (_here_agent, here) = agent(main, "api", &Report::idle()).await;
    let (there_agent, there) = agent(member, "web", &Report::working()).await;
    let there_id = format!("{MEMBER}/{there}");
    let here_id = format!("{MAIN}/{here}");
    let viewer = fleet.connection("viewer", "view");
    let app = fleet.connection("app", "full");

    let (failed, overview) = viewer.call("overview", json!({"scope": "all"}));
    assert!(!failed, "{overview}");
    assert_eq!(hosts(&overview), [(MAIN.to_string(), true), (MEMBER.to_string(), true)]);
    assert_eq!(ids(&overview["sessions"]), [here.clone(), there_id.clone()], "{overview}");
    let inside_view = tool(member, &["overview", "--scope", "all"]).unwrap();
    assert_eq!(hosts(&inside_view), [(MEMBER.to_string(), true), (MAIN.to_string(), true)]);
    assert_eq!(ids(&inside_view["sessions"]), [there.clone(), here_id.clone()], "{inside_view}");

    // ---- a call to a session of the other computer, in both directions ---------
    let secret = format!("sk-{}", "a1B2c3D4".repeat(5));
    there_agent.print(&format!("export KEY={secret}")).unwrap();
    let looked = in_time("the joined computer's screen to show the line", || {
        let look = tool(main, &["look", "--id", &there_id]).ok()?;
        look["screen"].as_str()?.contains(&secret).then_some(look)
    });
    assert_eq!(
        (&looked["id"], &looked["host"], &looked["name"]),
        (&json!(there_id), &json!(MEMBER), &json!("web"))
    );
    let said = tool(main, &["say", "--id", "web", "--text", "from the main computer"]).unwrap();
    assert_eq!((&said["ok"], &said["id"]), (&json!(true), &json!(there_id)));
    let looked = tool(member, &["look", "--id", &here_id]).unwrap();
    assert_eq!((&looked["host"], &looked["name"]), (&json!(MAIN), &json!("api")));
    tool(member, &["say", "--id", "api", "--text", "from the joined computer"]).unwrap();
    in_time("both sessions to show what was typed", || {
        let there_screen = tool(member, &["look", "--id", &there]).ok()?;
        let here_screen = tool(main, &["look", "--id", &here]).ok()?;
        (there_screen["screen"].as_str()?.contains("from the main computer")
            && here_screen["screen"].as_str()?.contains("from the joined computer"))
        .then_some(())
    });
    // Each computer wrote what it ran, under the caller it really came from.
    let member_history = tool(member, &["history", "--tool", "say"]).unwrap();
    assert_eq!(member_history["entries"][1]["caller"], "studio:cli", "{member_history}");
    let main_history = tool(main, &["history", "--tool", "say"]).unwrap();
    assert_eq!(main_history["entries"][0]["caller"], "mb:cli", "{main_history}");

    // ---- an outside connection: level, redaction, hidden sessions ---------------
    let (failed, refused) = viewer.call("say", json!({"id": there_id, "text": "x"}));
    assert!(failed && refused["error"] == "forbidden_level", "{refused}");
    let (failed, look) = viewer.call("look", json!({"id": there_id}));
    assert!(!failed, "{look}");
    assert!(!look.to_string().contains(&secret), "a secret of the joined computer left unredacted: {look}");
    assert!(look["screen"].as_str().unwrap().contains("[redacted]"), "{look}");
    let (failed, said) = app.call("say", json!({"id": there_id, "text": "from the app"}));
    assert!(!failed && said["ok"] == true, "{said}");

    // Hidden on the joined computer, from the main computer's command line:
    // the mark is written where the session lives.
    let (code, out, err) = cli(main, &["hide", &there_id]);
    assert_eq!(code, 0, "{out}{err}");
    assert!(
        read(&member.data_dir().join("marks.json")).contains(&there),
        "the mark is the joined computer's"
    );
    assert!(!read(&main.data_dir().join("marks.json")).contains(&there));
    for connection in [&viewer, &app] {
        let (_, overview) = connection.call("overview", json!({"scope": "all"}));
        assert_eq!(ids(&overview["sessions"]), std::slice::from_ref(&here), "{overview}");
        let (failed, missing) = connection.call("look", json!({"id": there_id}));
        assert!(failed && missing["error"] == "not_found", "{missing}");
    }
    let (failed, refused) = app.call("say", json!({"id": "web", "text": "x"}));
    assert!(failed && refused["error"] == "not_found", "{refused}");
    // Inside callers still see it, marked; and it is shown again from the other side.
    let inside_view = tool(main, &["overview", "--scope", "all"]).unwrap();
    assert_eq!(inside_view["sessions"][1]["hidden"], true, "{inside_view}");
    assert_eq!(cli(member, &["unhide", &there]).0, 0);
    let (_, overview) = viewer.call("overview", json!({"scope": "all"}));
    assert_eq!(ids(&overview["sessions"]), [here.clone(), there_id.clone()]);
    // And the other way: a session of the main computer, hidden from the joined one.
    assert_eq!(cli(member, &["hide", &here_id]).0, 0);
    assert!(read(&main.data_dir().join("marks.json")).contains(&here));
    assert_eq!(cli(member, &["unhide", "api"]).0, 0);
    // A computer's name means that computer in any letter case: the other
    // computer's, and this computer's own.
    let marks = |space: &EngineSpace| read(&space.data_dir().join("marks.json"));
    let (code, out, err) = cli(main, &["hide", &format!("MB/{there}")]);
    assert_eq!(code, 0, "{out}{err}");
    assert!(marks(member).contains(&there) && !marks(main).contains(&there));
    assert_eq!(cli(main, &["unhide", &format!("Mb/{there}")]).0, 0);
    assert!(!marks(member).contains(&there));
    let (code, out, err) = cli(main, &["hide", &format!("STUDIO/{here}")]);
    assert_eq!(code, 0, "{out}{err}");
    assert!(marks(main).contains(&here) && !marks(member).contains(&here));
    assert_eq!(cli(main, &["unhide", &format!("Studio/{here}")]).0, 0);
    assert!(!marks(main).contains(&here));
    assert_eq!(tool(main, &["look", "--id", &format!("MB/{there}")]).unwrap()["id"], there_id);
    assert_eq!(tool(member, &["look", "--id", &format!("Studio/{here}")]).unwrap()["id"], here_id);

    // ---- alerts: the main computer keeps them all, in one line of numbers -------
    let (boss_agent, boss) = agent(main, "boss", &Report::idle()).await;
    let added = tool(
        member,
        &["alert_targets", "--action", "add", "--kind", "terminal", "--value", &format!("{MAIN}/{boss}")],
    )
    .unwrap();
    assert_eq!(added["created"], true, "asked on the joined computer, kept by the main one: {added}");
    assert!(!member.data_dir().join("alert-targets.json").exists());
    there_agent.report(&Report::blocked("question").msg("Which branch?")).unwrap();
    let ledger = in_time("the joined computer's wait to reach the main computer's ledger", || {
        let ledger = alerts(main);
        (!ledger.is_empty()).then_some(ledger)
    });
    assert_eq!(ledger, [(1, MEMBER.to_string(), there.clone(), "needs_you".to_string())]);
    in_time("the alert to be typed into the main computer's target", || {
        let screen = tool(main, &["look", "--id", &boss]).ok()?;
        screen["screen"].as_str()?.contains("[tenawa alert] needs you (question) · web").then_some(())
    });
    // The main computer's own session is next in the same line of numbers,
    // and the joined computer reads the same ledger.
    boss_agent.report(&Report::error().msg("boom")).unwrap();
    let ledger = in_time("the second alert", || {
        let ledger = alerts(member);
        (ledger.len() == 2).then_some(ledger)
    });
    assert_eq!(ledger[1], (2, MAIN.to_string(), boss.clone(), "error".to_string()));
    assert!(!member.data_dir().join("alerts.jsonl").exists(), "no ledger on the joined computer");

    // ---- status on both sides -----------------------------------------------------
    let (_, text, _) = cli(member, &["status"]);
    assert!(text.contains("Role:"), "{text}");
    assert!(text.contains(&format!("{} (reached)", fleet.front.address())), "{text}");
    let (_, text, _) = cli(main, &["status"]);
    assert!(text.contains("Joined computers:") && text.contains("mb (connected)"), "{text}");

    // ---- the key is nowhere but in the joined computer's own key file ----------
    let output = format!("{}\n{said}", fleet.logs());
    assert_nowhere(&[("the join key", key.trim())], &tenawa_folders(main), &output);
    assert_nowhere(&[("the join key", key.trim())], &[member.config_dir()], &output);

    // ---- leave --------------------------------------------------------------------
    let (code, out, err) = cli(member, &["leave"]);
    assert_eq!(code, 0, "{out}{err}");
    assert!(out.contains("Left:") && err.is_empty(), "the main computer was told: {out}{err}");
    assert!(!key_file.exists(), "the key is forgotten");
    let settings = read(&member.config_dir().join("settings.toml"));
    assert!(!settings.contains("role") && !settings.contains("main_address"), "{settings}");
    in_time("the main computer to have no joined computer", || {
        cli_json(main, &["connections", "--json"])
            .1
            .as_array()
            .unwrap()
            .iter()
            .all(|c| c["kind"] != "member")
            .then_some(())
    });
    let overview = in_time("the main computer's list to hold its own sessions only", || {
        let overview = tool(main, &["overview", "--scope", "all"]).ok()?;
        (overview["hosts"].as_array()?.len() == 1).then_some(overview)
    });
    assert!(ids(&overview["sessions"]).iter().all(|id| !id.contains('/')), "{overview}");
    // The computer that left is a computer of its own again.
    in_time("the computer that left to serve alone", || {
        let overview = tool(member, &["overview", "--scope", "all"]).ok()?;
        (overview["hosts"].as_array()?.len() == 1 && ids(&overview["sessions"]) == [there.clone()])
            .then_some(())
    });
    // The key it had opens nothing any more.
    let late = Http::to(entrance(main)).request(
        "POST",
        "/link",
        &[("authorization", &format!("Bearer {}", key.trim())), ("content-type", "application/json")],
        br#"{"kind":"hello"}"#,
    );
    assert_eq!(late.status, 401, "{}", late.text());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn while_one_side_is_out_of_reach_each_computer_keeps_what_is_its_own() {
    if !can_run("while_one_side_is_out_of_reach_each_computer_keeps_what_is_its_own") {
        return;
    }
    let fleet = Fleet::new("");
    let (main, member) = (&fleet.main, &fleet.member);
    fleet.join();
    let (_api, here) = agent(main, "api", &Report::idle()).await;
    let (resolved_agent, resolved) = agent(member, "resolved", &Report::working()).await;
    let (waits_agent, waits) = agent(member, "waits", &Report::working()).await;
    let waits_id = format!("{MEMBER}/{waits}");
    let (_boss, boss) = agent(main, "boss", &Report::idle()).await;
    tool(main, &["alert_targets", "--action", "add", "--kind", "terminal", "--value", &boss]).unwrap();
    in_time("both computers' sessions in one list", || {
        let overview = tool(main, &["overview", "--scope", "all"]).ok()?;
        (ids(&overview["sessions"]).len() == 4).then_some(())
    });

    // ---- the line goes down --------------------------------------------------------
    fleet.front.cut(true);
    let cut_at = Instant::now();
    in_time("the main computer to notice", || fleet.connected(false).then_some(()));
    assert!(
        cut_at.elapsed() < Duration::from_secs(20),
        "noticed in seconds, not minutes: {:?}",
        cut_at.elapsed()
    );

    // On the main computer: not connected, its sessions out of the list, calls refused.
    let overview = tool(main, &["overview", "--scope", "all"]).unwrap();
    assert_eq!(hosts(&overview), [(MAIN.to_string(), true), (MEMBER.to_string(), false)]);
    assert!(overview["hosts"][1]["message"].as_str().unwrap().contains("cannot be reached"), "{overview}");
    assert_eq!(ids(&overview["sessions"]), [here.clone(), boss.clone()], "{overview}");
    for words in [
        &["look", "--id", waits_id.as_str()][..],
        &["say", "--id", waits_id.as_str(), "--text", "x"],
        &["overview", "--host", MEMBER],
    ] {
        assert_eq!(tool(main, words).unwrap_err()["error"], "host_unavailable", "{words:?}");
    }

    // On the joined computer: its own sessions work, everything else is `main_unreachable`.
    in_time("the joined computer to notice", || {
        (cli_json(member, &["status", "--json"]).1["main"]["reached"] == false).then_some(())
    });
    let overview = tool(member, &["overview", "--scope", "all"]).unwrap();
    assert_eq!(hosts(&overview), [(MEMBER.to_string(), true), (MAIN.to_string(), false)]);
    assert_eq!(ids(&overview["sessions"]), [resolved.clone(), waits.clone()]);
    tool(member, &["say", "--id", "waits", "--text", "still here"]).unwrap();
    assert_eq!(tool(member, &["look", "--id", &waits]).unwrap()["name"], "waits");
    for words in [
        &["look", "--id", &format!("{MAIN}/{here}")][..],
        &["say", "--id", "api", "--text", "x"],
        &["overview", "--host", MAIN],
        &["whats_new"],
        &["alert_targets", "--action", "list"],
    ] {
        assert_eq!(tool(member, words).unwrap_err()["error"], "main_unreachable", "{words:?}");
    }
    let (_, text, _) = cli(member, &["status"]);
    assert!(text.contains("(not reached)"), "{text}");

    // ---- meanwhile: one waits and is answered again, one starts to wait and still does
    resolved_agent.report(&Report::blocked("permission").msg("Allow?")).unwrap();
    waits_agent.report(&Report::blocked("question").msg("Which one?")).unwrap();
    std::thread::sleep(Duration::from_secs(2));
    resolved_agent.report(&Report::working()).unwrap();
    std::thread::sleep(Duration::from_secs(1));
    // Out of reach is not ended: the main computer made no alert of it.
    assert!(alerts(main).is_empty(), "{:?}", alerts(main));

    // ---- the line comes back --------------------------------------------------------
    fleet.front.cut(false);
    let ledger = in_time("what still waits to be alerted once the line is back", || {
        let ledger = alerts(main);
        (!ledger.is_empty()).then_some(ledger)
    });
    assert_eq!(ledger, [(1, MEMBER.to_string(), waits.clone(), "needs_you".to_string())]);
    in_time("the alert to reach the main computer's target", || {
        let screen = tool(main, &["look", "--id", &boss]).ok()?;
        screen["screen"].as_str()?.contains("needs you (question) · waits").then_some(())
    });
    in_time("the main computer to see the joined one again", || fleet.connected(true).then_some(()));
    // What was resolved meanwhile is never mentioned, also not later.
    std::thread::sleep(Duration::from_secs(3));
    let ledger = alerts(main);
    assert!(ledger.iter().all(|(_, _, id, _)| *id != resolved), "{ledger:?}");
    assert_eq!(ledger.len(), 1, "{ledger:?}");
    assert_eq!(tool(main, &["look", "--id", &waits_id]).unwrap()["name"], "waits");
}

/// A join is the widest grant there is: the joined computer is an inside
/// caller of every computer. `approve <number> --level view` must not make
/// one: the level is not dropped on the way, the service refuses it, and the
/// request waits on.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_level_given_for_a_join_request_is_refused_and_joins_nothing() {
    if !can_run("a_level_given_for_a_join_request_is_refused_and_joins_nothing") {
        return;
    }
    let fleet = Fleet::new("");
    let (main, member) = (&fleet.main, &fleet.member);
    let nothing_joined = || {
        cli_json(main, &["connections", "--json"]).1.as_array().unwrap().is_empty()
            && !member.data_dir().join("join-key").exists()
    };
    let mut joining = fleet.joining(MEMBER);
    let number = joining.number();

    for level in ["view", "full"] {
        let (code, out, err) = cli(main, &["approve", &number, "--level", level]);
        assert_eq!(code, 1, "--level {level}: {out}{err}");
        assert!(!out.contains("Approved"), "--level {level}: {out}");
        assert!(err.contains("invalid_input") && err.contains("has no level"), "--level {level}: {err}");
        assert!(nothing_joined(), "--level {level}");
    }
    // The same with `--json`: no answer on standard output, the reason on standard error.
    let (code, out, err) = cli(main, &["approve", &number, "--level", "view", "--json"]);
    assert_eq!((code, out.as_str()), (1, ""), "{err}");
    assert!(err.contains("invalid_input") && err.contains("has no level"), "{err}");
    assert!(nothing_joined());

    // Saying that it is a join does not make a level fit either.
    let (code, out, err) = cli(main, &["approve", &number, "--join", "--level", "view", "--json"]);
    assert_eq!((code, out.as_str()), (1, ""), "{err}");
    assert!(err.contains("invalid_input") && err.contains("has no level"), "{err}");
    assert!(nothing_joined());

    // The request still waits, and without a level it is what it always was.
    let (code, approved) = cli_json(main, &["approve", &number, "--join", "--json"]);
    assert_eq!((code, &approved["status"]), (0, &json!("approved")), "{approved}");
    assert_eq!(
        (&approved["connection"]["kind"], &approved["connection"]["level"]),
        (&json!("member"), &Value::Null),
        "{approved}"
    );
    let (code, said) = joining.end();
    assert_eq!(code, 0, "{said}");
    fleet.wait_joined();
}

/// What the refusal of a join that was not said to be one says, for the
/// request `number` of the computer `mb`.
fn not_said_to_be_a_join(number: &str) -> String {
    format!(
        "invalid_input: Request {number} is a request to join, and nothing was approved. Once it has joined, the computer \"{MEMBER}\" sees and steers every session on every computer of yours, hidden ones included, with nothing redacted. To approve it, say that it is a join: `tenawa approve {number} --join`."
    )
}

/// A joined computer sees and steers every session, hidden ones included,
/// with nothing redacted: nobody joins one by approving "a request". Where
/// nobody can be asked (no terminal, or `--json`), a join is approved only
/// by an approval that says it is one.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_join_is_approved_only_by_an_approval_that_says_it_is_a_join() {
    if !can_run("a_join_is_approved_only_by_an_approval_that_says_it_is_a_join") {
        return;
    }
    let fleet = Fleet::new("");
    let (main, member) = (&fleet.main, &fleet.member);
    let mut joining = fleet.joining(MEMBER);
    let number = joining.number();
    let nothing_joined = || {
        cli_json(main, &["connections", "--json"]).1.as_array().unwrap().is_empty()
            && !member.data_dir().join("join-key").exists()
    };
    let still_waits = || {
        let pending = cli_json(main, &["pending", "--json"]).1;
        let requests = pending["requests"].as_array().unwrap();
        requests.len() == 1 && requests[0]["number"] == json!(number) && requests[0]["kind"] == "join"
    };

    // Without a terminal and without `--join`: what is asked is shown, and
    // the refusal says what this is, what it grants and how to approve it.
    let (code, out, err) = cli(main, &["approve", &number]);
    assert_eq!(code, 1, "{out}{err}");
    assert!(out.contains("Join request: another computer asks to join this one"), "{out}");
    assert!(!out.contains("Approved"), "{out}");
    assert_eq!(err.trim_end(), format!("tenawa: {}", not_said_to_be_a_join(&number)));
    assert!(nothing_joined() && still_waits());

    // The same with `--json`: nothing on standard output.
    let (code, out, err) = cli(main, &["approve", &number, "--json"]);
    assert_eq!((code, out.as_str()), (1, ""), "{err}");
    assert_eq!(err.trim_end(), format!("tenawa: {}", not_said_to_be_a_join(&number)));
    assert!(nothing_joined() && still_waits());

    // It is the service that refuses, so whoever else calls the operation
    // on the inside channel gets no further: the reason travels with it.
    let shown = inside(main, "approve", json!({"number": number, "preview": true}));
    let request = shown["result"]["request"]["id"].clone();
    assert!(request.is_string(), "{shown}");
    let refused = inside(main, "approve", json!({"number": number, "request": request}));
    assert_eq!(
        (&refused["error"]["error"], &refused["error"]["reason"], &refused["error"]["host"]),
        (&json!("invalid_input"), &json!("join_not_confirmed"), &json!(MEMBER)),
        "{refused}"
    );
    assert!(nothing_joined() && still_waits());

    // Said to be a join: joined.
    let (code, out, err) = cli(main, &["approve", &number, "--join"]);
    assert_eq!(code, 0, "{out}{err}");
    assert!(out.contains("Approved: the computer \"mb\" is joined"), "{out}");
    let (code, said) = joining.end();
    assert_eq!(code, 0, "{said}");
    fleet.wait_joined();
    let connections = cli_json(main, &["connections", "--json"]).1;
    assert_eq!(connections[0]["kind"], "member", "{connections}");
}

/// `tenawa <words>` on a terminal of its own (a pseudo-terminal): somebody
/// is there who can be asked.
struct AtTerminal {
    child: Box<dyn WindowChild + Send + Sync>,
    keyboard: Box<dyn Write + Send>,
    drawn: Arc<Mutex<Vec<u8>>>,
    /// The thread that takes what is written; it ends with the program.
    taking: std::thread::JoinHandle<()>,
    _terminal: Box<dyn MasterPty + Send>,
}

impl AtTerminal {
    fn start(space: &EngineSpace, words: &[&str]) -> AtTerminal {
        let pair = tenawa_testkit::window::open_window(30, 100).unwrap();
        let mut command = CommandBuilder::new(TENAWA);
        command.args(words);
        command.env_clear();
        for (key, value) in space.env() {
            command.env(key, value);
        }
        command.cwd(space.home());
        let child = pair.slave.spawn_command(command).unwrap();
        drop(pair.slave);
        // The terminal takes what is written all the time (a program waits
        // for a terminal that does not); the thread ends with the program.
        let drawn = Arc::new(Mutex::new(Vec::new()));
        let mut screen = pair.master.try_clone_reader().unwrap();
        let taken = drawn.clone();
        let taking = std::thread::spawn(move || {
            let mut buffer = [0u8; 4096];
            while let Ok(count @ 1..) = screen.read(&mut buffer) {
                taken.lock().unwrap().extend_from_slice(&buffer[..count]);
            }
        });
        let keyboard = pair.master.take_writer().unwrap();
        AtTerminal { child, keyboard, drawn, taking, _terminal: pair.master }
    }

    /// Everything written to the terminal so far.
    fn text(&self) -> String {
        String::from_utf8_lossy(&self.drawn.lock().unwrap()).into_owned()
    }

    fn wait_text(&self, text: &str) {
        let started = Instant::now();
        while !self.text().contains(text) {
            assert!(started.elapsed() < PATIENCE, "`{text}` never came:\n{}", self.text());
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    fn type_line(&mut self, line: &str) {
        self.keyboard.write_all(format!("{line}\r").as_bytes()).unwrap();
    }

    /// Wait for the program to end: its exit code and everything it wrote.
    fn end(mut self) -> (u32, String) {
        let started = Instant::now();
        let code = loop {
            if let Some(status) = self.child.try_wait().unwrap() {
                break status.exit_code();
            }
            assert!(started.elapsed() < PATIENCE, "the program never left the terminal:\n{}", self.text());
            std::thread::sleep(Duration::from_millis(10));
        };
        // What it wrote last is taken a moment after it left: wait until
        // the terminal has nothing more to give (or, on a system where that
        // is never said, a little while).
        let left = Instant::now();
        while !self.taking.is_finished() && left.elapsed() < Duration::from_secs(2) {
            std::thread::sleep(Duration::from_millis(10));
        }
        (code, self.text())
    }
}

/// On a terminal `tenawa approve <number>` asks about a join: it says which
/// computer asks and what a join grants, and only the word `yes` approves.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn at_a_terminal_a_join_is_asked_about_and_only_a_yes_approves_it() {
    if !can_run("at_a_terminal_a_join_is_asked_about_and_only_a_yes_approves_it") {
        return;
    }
    let fleet = Fleet::new("");
    let (main, member) = (&fleet.main, &fleet.member);
    let mut joining = fleet.joining(MEMBER);
    let number = joining.number();
    let nothing_joined = || {
        cli_json(main, &["connections", "--json"]).1.as_array().unwrap().is_empty()
            && !member.data_dir().join("join-key").exists()
    };
    let still_waits = || cli_json(main, &["pending", "--json"]).1["requests"].as_array().unwrap().len() == 1;
    let question = "Type yes to approve this join; anything else approves nothing: ";
    let grants = format!(
        "Once it has joined, the computer \"{MEMBER}\" sees and steers every session on every computer of yours, hidden ones included, with nothing redacted."
    );

    // Any answer but yes, and no answer: nothing is approved, the request waits on.
    for answer in ["y", "", "no"] {
        let mut asked = AtTerminal::start(main, &["approve", &number]);
        asked.wait_text(question);
        let shown = asked.text();
        assert!(shown.contains("Join request: another computer asks to join this one"), "{shown}");
        let (granted, asked_at) = (shown.find(&grants), shown.find(question));
        assert!(
            granted.is_some() && granted < asked_at,
            "what it grants is said before the question: {shown}"
        );
        asked.type_line(answer);
        let (code, said) = asked.end();
        assert_eq!(code, 1, "answer {answer:?}: {said}");
        assert!(
            said.contains(&format!(
                "the join was not confirmed, so nothing was approved (request {number} still waits; `tenawa approve {number} --join` approves it without a question)"
            )),
            "answer {answer:?}: {said}"
        );
        assert!(!said.contains("Approved"), "{said}");
        assert!(nothing_joined() && still_waits(), "answer {answer:?}");
    }

    // With `--json` nobody is asked, on a terminal too: it needs `--join`.
    let (code, said) = AtTerminal::start(main, &["approve", &number, "--json"]).end();
    assert_eq!(code, 1, "{said}");
    assert!(!said.contains("Type yes"), "{said}");
    assert!(said.contains(&not_said_to_be_a_join(&number)), "{said}");
    assert!(nothing_joined() && still_waits());

    // Yes: joined.
    let mut asked = AtTerminal::start(main, &["approve", &number]);
    asked.wait_text(question);
    asked.type_line("yes");
    let (code, said) = asked.end();
    assert_eq!(code, 0, "{said}");
    assert!(said.contains("Approved: the computer \"mb\" is joined"), "{said}");
    let (code, said) = joining.end();
    assert_eq!(code, 0, "{said}");
    fleet.wait_joined();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn what_must_not_join_is_refused_and_a_key_that_is_gone_opens_nothing() {
    if !can_run("what_must_not_join_is_refused_and_a_key_that_is_gone_opens_nothing") {
        return;
    }
    // Requests run out after a few seconds here.
    let fleet = Fleet::new("\n[login]\nrequest_ttl_s = 4\n");
    let (main, member) = (&fleet.main, &fleet.member);
    let address = fleet.front.address();
    let no_member = || cli_json(main, &["connections", "--json"]).1.as_array().unwrap().is_empty();

    // An address that is not encrypted: refused before anything is sent.
    let plain = format!("http://{}", entrance(main));
    let (code, out, err) = cli(member, &["join", &plain, "--host", MEMBER]);
    assert_eq!((code, out.as_str()), (1, ""), "{err}");
    assert!(err.contains("invalid_input") && err.contains("https://"), "{err}");
    assert!(cli_json(main, &["pending", "--json"]).1["requests"].as_array().unwrap().is_empty());

    // A certificate this computer has no reason to trust: refused, nothing asked.
    for trust in [&[][..], &["--ca-file", &fleet.front.other_ca_file().display().to_string()]] {
        let mut words = vec!["join", address.as_str(), "--host", MEMBER];
        words.extend_from_slice(trust);
        let (code, out, err) = cli(member, &words);
        assert_eq!((code, out.as_str()), (1, ""), "{err}");
        assert!(err.contains("certificate is not trusted"), "{trust:?}: {err}");
    }
    assert!(cli_json(main, &["pending", "--json"]).1["requests"].as_array().unwrap().is_empty());

    // The main computer's own name is taken.
    let (code, _, err) = cli(member, &["join", &address, "--host", MAIN, "--ca-file", &fleet.ca()]);
    assert_eq!(code, 1);
    assert!(err.contains("invalid_input") && err.contains("is there already"), "{err}");

    // Denied.
    let mut joining = fleet.joining(MEMBER);
    let number = joining.number();
    let (code, denied) = cli_json(main, &["deny", &number, "--json"]);
    assert_eq!((code, &denied["status"]), (0, &json!("denied")), "{denied}");
    let (code, said) = joining.end();
    assert_eq!(code, 1, "{said}");
    assert!(said.contains("denied"), "{said}");
    let (code, late) = cli_json(main, &["approve", &number, "--json"]);
    assert_eq!((code, &late["status"], &late["outcome"]), (1, &json!("already_handled"), &json!("denied")));
    assert!(no_member() && !member.data_dir().join("join-key").exists());

    // Nobody decides: the number runs out, like a login request.
    let mut joining = fleet.joining(MEMBER);
    let number = joining.number();
    let (code, said) = joining.end();
    assert_eq!(code, 1, "{said}");
    assert!(said.contains("ran out"), "{said}");
    let (code, _, err) = cli(main, &["approve", &number]);
    assert_eq!(code, 1);
    assert!(err.contains("not_found"), "{err}");
    assert!(no_member());
    assert!(!read(&member.config_dir().join("settings.toml")).contains("member"));

    // Joined at last.
    fleet.join();
    let key_file = member.data_dir().join("join-key");
    let key = read(&key_file);

    // The same name a second time: refused when asked.
    let third = EngineSpace::new().unwrap();
    let (code, _, err) = cli(&third, &["join", &address, "--host", MEMBER, "--ca-file", &fleet.ca()]);
    assert_eq!(code, 1);
    assert!(err.contains("invalid_input") && err.contains("is there already"), "{err}");
    // A computer that is joined does not join again, and approves nobody.
    let (code, _, err) = cli(member, &["join", &address, "--host", "again", "--ca-file", &fleet.ca()]);
    assert_eq!(code, 1);
    assert!(err.contains("joined") && err.contains("tenawa leave"), "{err}");
    for words in [&["pending"][..], &["connections"], &["keys", "new", "--name", "bot", "--level", "view"]] {
        let (code, _, err) = cli(member, words);
        assert_eq!(code, 1, "{words:?}");
        assert!(err.contains("main computer"), "{words:?}: {err}");
    }
    // Nor does it take an outside connection of its own.
    assert!(inside(member, "remote", json!({}))["result"]["listening"].is_null());

    // A wrong key at the main computer's door: nothing, whatever is asked.
    let door = Http::to(entrance(main));
    let knock = |token: Option<&str>, body: &str| {
        let bearer = token.map(|token| format!("Bearer {token}"));
        let mut headers = vec![("content-type", "application/json")];
        if let Some(bearer) = &bearer {
            headers.push(("authorization", bearer));
        }
        door.request("POST", "/link", &headers, body.as_bytes())
    };
    let (_, outside_key) = {
        let (_, answer) = cli_json(main, &["keys", "new", "--name", "bot", "--level", "full", "--json"]);
        (0, answer["key"].as_str().unwrap().to_string())
    };
    for token in
        [Some("tnw_0000000000000000000000000000000000000000000000000000000000000000"), Some(&outside_key)]
    {
        for body in
            [r#"{"kind":"hello"}"#, r#"{"kind":"wait"}"#, r#"{"kind":"sessions","audience":"inside"}"#]
        {
            let answer = knock(token, body);
            assert_eq!(answer.status, 401, "{body}: {}", answer.text());
            assert_eq!(answer.json()["error"]["error"], "unauthorized");
        }
    }
    // Without a key only asking to join is taken.
    let answer = knock(None, r#"{"kind":"sessions","audience":"inside"}"#);
    assert_eq!((answer.status, &answer.json()["error"]["error"]), (401, &json!("unauthorized")));
    // The real key works at that door, and only there: it is no MCP key.
    assert_eq!(knock(Some(key.trim()), r#"{"kind":"hello"}"#).status, 200);
    let as_mcp = Mcp::new(&door, key.trim()).send("tools/list", json!({}), None);
    assert_eq!(as_mcp.status, 401, "a joined computer is no outside caller");
    // What the door takes without a key is small; with a token that is no
    // joined computer's key it reads nothing at all.
    let large = format!(r#"{{"kind":"join_ask","host":"{}"}}"#, "x".repeat(8 * 1024));
    assert_eq!(knock(None, &large).status, 413);
    assert_eq!(knock(Some(&outside_key), &large).status, 401);
    // Not even of a key the main computer knows, when it is no joined computer's.
    let huge = format!(r#"{{"kind":"hello","pad":"{}"}}"#, "x".repeat(5 * 1024 * 1024));
    assert_eq!(knock(Some(&outside_key), &huge).status, 401);

    // The main computer, to which a computer is joined, joins nobody itself.
    let (code, _, err) = cli(main, &["join", "https://127.0.0.1:1", "--host", "under"]);
    assert_eq!(code, 1);
    assert!(err.contains("Other computers are joined to this one"), "{err}");

    // ---- revoked on the main computer: the line and the trust end ------------------
    let id = cli_json(main, &["connections", "--json"]).1[0]["id"].as_str().unwrap().to_string();
    assert_eq!(cli(main, &["connections", "revoke", &id]).0, 0);
    assert_eq!(knock(Some(key.trim()), r#"{"kind":"hello"}"#).status, 401, "the key opens nothing any more");
    in_time("the main computer to forget the computer", || {
        let overview = tool(main, &["overview", "--scope", "all"]).ok()?;
        (overview["hosts"].as_array()?.len() == 1).then_some(())
    });
    assert_eq!(tool(main, &["overview", "--host", MEMBER]).unwrap_err()["error"], "host_unknown");
    in_time("the joined computer to learn that it was removed", || {
        let status = cli_json(member, &["status", "--json"]).1;
        (status["main"]["reached"] == false && status["main"]["refused"] == true).then_some(())
    });
    let (_, text, _) = cli(member, &["status"]);
    assert!(text.contains("this computer was removed there"), "{text}");
    assert_eq!(tool(member, &["overview", "--host", MAIN]).unwrap_err()["error"], "main_unreachable");
    assert_eq!(tool(member, &["whats_new"]).unwrap_err()["error"], "main_unreachable");
    // Its own sessions it still has.
    assert_eq!(hosts(&tool(member, &["overview", "--scope", "all"]).unwrap())[0], (MEMBER.to_string(), true));

    // Leaving when the main computer no longer knows it: it leaves all the
    // same, and says that nothing could be told there.
    let (code, out, err) = cli(member, &["leave"]);
    assert_eq!(code, 0, "{out}{err}");
    assert!(err.contains("could not be told"), "{err}");
    assert!(!key_file.exists());
    in_time("the computer to be on its own again", || {
        let status = cli_json(member, &["status", "--json"]).1;
        (status["role"].is_null() && status["main"].is_null()).then_some(())
    });
    // Nothing of the key was written anywhere on the main computer.
    assert_nowhere(&[("the join key", key.trim())], &tenawa_folders(main), &fleet.logs());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn calls_under_way_when_the_main_computer_is_put_together_anew_run_to_their_end() {
    if !can_run("calls_under_way_when_the_main_computer_is_put_together_anew_run_to_their_end") {
        return;
    }
    let fleet = Fleet::on_a_port_that_stays();
    let (main, member) = (&fleet.main, &fleet.member);
    fleet.join();
    let (_api, here) = agent(main, "api", &Report::working()).await;
    let (_web, there) = agent(member, "web", &Report::working()).await;
    in_time("both computers' sessions in one list", || {
        let overview = tool(main, &["overview", "--scope", "all"]).ok()?;
        (ids(&overview["sessions"]).len() == 2).then_some(())
    });

    // Three calls that take twelve seconds each (the engine waits that
    // long for a session that keeps working): one of the main computer's
    // own command line, one that the main computer handed to the joined
    // one, and one of the joined computer's command line that runs on the
    // main one.
    let wait_for = |terminal: &str| format!("{{\"terminal\": \"{terminal}\", \"timeout\": 12}}");
    let (on_main, on_member) = (wait_for(&here), wait_for(&there));
    let call = ["engine_call", "--function", "terminal.wait", "--args"];
    let mut own = Calling::start(main, &[&call[..], &[&on_main]].concat());
    let mut handed = Calling::start(main, &[&call[..], &[&on_member, "--host", MEMBER]].concat());
    let mut arriving = Calling::start(member, &[&call[..], &[&on_main, "--host", MAIN]].concat());
    std::thread::sleep(Duration::from_secs(3));

    // The main computer is given another name while they run.
    fleet.rename_main("atelier");
    let renamed = Instant::now();
    in_time("the service to be put together anew", || {
        (cli_json(main, &["status", "--json"]).1["service"]["host"] == "atelier").then_some(())
    });
    // New calls are answered by the new one at once, not after the old calls.
    assert!(renamed.elapsed() < Duration::from_secs(5), "{:?}", renamed.elapsed());
    assert_eq!(tool(main, &["look", "--id", &here]).unwrap()["name"], "api");
    for (name, calling) in [("own", &mut own), ("handed", &mut handed), ("arriving", &mut arriving)] {
        assert!(calling.is_under_way(), "the call `{name}` is still under way");
    }

    // Each of them runs to its end and returns its answer.
    for (name, calling) in [("own", own), ("handed", handed), ("arriving", arriving)] {
        let (code, said, took) = calling.end(name);
        assert_eq!(code, 0, "{name}: {said}\n{}", fleet.logs());
        let answer: Value = serde_json::from_str(&said).unwrap_or_else(|_| panic!("{name}: {said}"));
        assert_eq!(answer["function"], "terminal.wait", "{name}: {answer}");
        assert_eq!(answer["result"]["ended"], false, "{name}: {answer}");
        assert!(took >= Duration::from_secs(11), "{name}: it ran its whole time: {took:?}");
    }
    // And the computers are one list again, under the new name.
    in_time("the joined computer to see the renamed main computer", || {
        let overview = tool(member, &["overview", "--scope", "all"]).ok()?;
        (hosts(&overview) == [(MEMBER.to_string(), true), ("atelier".to_string(), true)]).then_some(())
    });
    assert!(fleet.connected(true));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn leaving_while_the_service_does_not_run_tells_the_main_computer_and_forgets_it() {
    if !can_run("leaving_while_the_service_does_not_run_tells_the_main_computer_and_forgets_it") {
        return;
    }
    let mut fleet = Fleet::new("");
    fleet.join();
    fleet.member_service.stop();
    let (main, member) = (&fleet.main, &fleet.member);
    let key_file = member.data_dir().join("join-key");
    let settings = || std::fs::read_to_string(member.config_dir().join(tenawa_store::SETTINGS_FILE)).unwrap();
    let connections = || cli_json(main, &["connections", "--json"]).1;
    assert!(key_file.exists() && settings().contains("role"), "{}", settings());

    // The main computer cannot be told: this computer forgets it all the
    // same, and says what is left to do over there.
    fleet.front.cut(true);
    let (code, out, err) = cli(member, &["leave"]);
    assert_eq!(code, 0, "{out}{err}");
    assert!(out.contains("Left: this computer is no longer joined"), "{out}");
    assert!(
        err.contains("the main computer could not be told") && err.contains("connections revoke"),
        "{err}"
    );
    assert!(!key_file.exists(), "the key is gone");
    assert!(!settings().contains("role") && !settings().contains("main_address"), "{}", settings());
    let left_behind = connections();
    assert_eq!(left_behind.as_array().unwrap().len(), 1, "{left_behind}");
    assert_eq!(cli(main, &["connections", "revoke", left_behind[0]["id"].as_str().unwrap()]).0, 0);
    fleet.front.cut(false);

    // Joined again, the service still not running; this time the main
    // computer can be told, by the command itself.
    let mut joining = fleet.joining(MEMBER);
    let number = joining.number();
    assert_eq!(cli(main, &["approve", &number, "--join"]).0, 0);
    let (code, said) = joining.end();
    assert_eq!(code, 0, "{said}");
    assert!(key_file.exists() && connections().as_array().unwrap().len() == 1);
    let (code, out, err) = cli(member, &["leave"]);
    assert_eq!(code, 0, "{out}{err}");
    assert!(out.contains("Left: this computer is no longer joined"), "{out}");
    assert!(!err.contains("could not be told"), "{err}");
    assert!(connections().as_array().unwrap().is_empty(), "its connection is gone on the main computer");
    assert!(!key_file.exists());
    assert!(!settings().contains("role") && !settings().contains("main_address"), "{}", settings());

    // No service was started for any of it, and there is nothing left to leave.
    assert!(!common::service_socket(member).exists());
    let (code, _, err) = cli(member, &["leave"]);
    assert_ne!(code, 0);
    assert!(err.contains("nothing to leave"), "{err}");
    assert!(!fleet.logs().contains("tnw_"), "no key in what the services wrote");
}
