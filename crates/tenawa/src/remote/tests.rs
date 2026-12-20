//! Tests of the entrance that need a clock moved by hand: what runs out,
//! and when. (The tests with the real program are in `tests/remote_*.rs`.)

use super::address::Addresses;
use super::files::{self, FileLinks};
use super::http::{Entrance, converse, loopback};
use super::limits::{
    ANSWER_AFTER_LIFE, BODY_TIME, CODE_S, COLLECT_S, CONNECTION_LIFE, HEAD_TIME, RETRY_GRACE_S,
};
use super::login::{self, Body, Reply};
use super::{Remote, manage};
use crate::health::Health;
use crate::job::Shutdown;
use crate::upkeep::Log;
use serde_json::{Value, json};
use std::io::Write;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tenawa_agents::AgentSet;
use tenawa_core::names::Dirs;
use tenawa_engine::Engine;
use tenawa_engine::fake::FakeEngine;
use tenawa_store::chrono::{DateTime, Utc};
use tenawa_store::{Connection, SETTINGS_FILE, Settings, Store};
use tenawa_tools::{Dispatcher, ManualClock, ToolContext, builtin_tools};
use tokio::io::{AsyncReadExt, AsyncWriteExt, DuplexStream};

const VERIFIER: &str = "dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk";
const CHALLENGE: &str = "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM";
const BACK: &str = "https://chat.example/back";

/// What the service wrote, kept for the test to read.
#[derive(Clone, Default)]
struct Written(Arc<Mutex<Vec<u8>>>);

impl Write for Written {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

pub(super) struct Bench {
    pub(super) root: PathBuf,
    clock: Arc<ManualClock>,
    pub(super) remote: Arc<Remote>,
    /// The engine the service asks, unless the bench was made over another
    /// one that wraps it.
    pub(super) fake: Arc<FakeEngine>,
    written: Written,
}

impl Drop for Bench {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

fn at(text: &str) -> DateTime<Utc> {
    DateTime::parse_from_rfc3339(text).unwrap().with_timezone(&Utc)
}

/// A service's shared state over a fake engine, a scratch store with these
/// settings, and a clock that starts at ten o'clock and moves by hand.
pub(super) fn bench(name: &str, settings: &str) -> Bench {
    bench_over(name, settings, |fake| fake)
}

/// [`bench`] over the engine that `wrap` makes of the fake one (a wrapper
/// that lets something happen while the engine is asked).
pub(super) fn bench_over(
    name: &str,
    settings: &str,
    wrap: impl FnOnce(Arc<FakeEngine>) -> Arc<dyn Engine>,
) -> Bench {
    let root = std::env::temp_dir().join(format!("tenawa-remote-{}-{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let store = Store::open(&Dirs { config: root.join("config"), data: root.join("data") }).unwrap();
    std::fs::write(store.config_dir().join(SETTINGS_FILE), settings).unwrap();
    let clock = Arc::new(ManualClock::new(at("2026-03-01T10:00:00Z")));
    let fake = Arc::new(FakeEngine::new());
    let context = ToolContext::new(wrap(fake.clone()), store, AgentSet::builtin(), "box", clock.clone());
    // The tool and the entrance share one memory of the file links, as the
    // service's assembly makes them.
    let links = FileLinks::new();
    let dispatcher = Dispatcher::new(context, builtin_tools(files::tools(links.clone())).unwrap());
    let written = Written::default();
    let remote = Arc::new(Remote::new(
        dispatcher,
        Arc::new(Health::new(clock.clone())),
        Log::to(written.clone(), clock.clone()),
        links,
    ));
    remote.set_bound(Some(loopback(4100)));
    Bench { root, clock, remote, fake, written }
}

/// [`bench`] for a main computer that has a hub of joined computers: its tools
/// reach them through it (`MainComputers`) and its file links go through it, as
/// the service's assembly puts it together. Time is the clock that moves by hand.
#[cfg(unix)]
pub(super) fn bench_with_hub(name: &str, settings: &str) -> (Bench, tenawa_link::Hub) {
    use tenawa_link::{Hub, MainComputers, Timing};
    let root = std::env::temp_dir().join(format!("tenawa-remote-{}-{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let store = Store::open(&Dirs { config: root.join("config"), data: root.join("data") }).unwrap();
    std::fs::write(store.config_dir().join(SETTINGS_FILE), settings).unwrap();
    let clock = Arc::new(ManualClock::new(at("2026-03-01T10:00:00Z")));
    let fake = Arc::new(FakeEngine::new());
    let context = ToolContext::new(fake.clone(), store, AgentSet::builtin(), "box", clock.clone());
    let hub = Hub::new(context.this_computer().clone(), Timing::default());
    let context = context.with_computers(Arc::new(MainComputers::new(hub.clone())));
    let links = FileLinks::new();
    links.set_hub(hub.clone());
    let dispatcher = Dispatcher::new(context, builtin_tools(files::tools(links.clone())).unwrap());
    hub.attach(dispatcher.clone());
    let written = Written::default();
    let remote = Arc::new(Remote::new(
        dispatcher,
        Arc::new(Health::new(clock.clone())),
        Log::to(written.clone(), clock.clone()),
        links,
    ));
    remote.set_link(hub.clone());
    remote.set_bound(Some(loopback(4100)));
    (Bench { root, clock, remote, fake, written }, hub)
}

impl Bench {
    /// Approve `number` the way the command does: look, then name what was
    /// seen.
    fn approve(&self, number: &str, level: &str) -> Value {
        let shown = manage::approve(&self.remote, &json!({"number": number, "preview": true})).unwrap();
        let request = shown["request"]["id"].clone();
        manage::approve(&self.remote, &json!({"number": number, "level": level, "request": request})).unwrap()
    }

    pub(super) fn settings(&self) -> Settings {
        self.remote.settings().unwrap()
    }

    fn addresses(&self) -> Addresses {
        Addresses::new(&self.settings(), loopback(4100))
    }

    pub(super) fn log(&self) -> String {
        String::from_utf8(self.written.0.lock().unwrap().clone()).unwrap()
    }

    pub(super) fn connections(&self) -> Vec<Connection> {
        self.remote.store().connections().unwrap()
    }

    pub(super) fn pass(&self, seconds: u64) {
        self.clock.advance(Duration::from_secs(seconds));
    }

    /// Register an app; its id.
    fn app(&self) -> String {
        let body = json!({"client_name": "Chat App", "redirect_uris": [BACK]}).to_string();
        let reply = login::register(&self.remote, body.as_bytes());
        assert_eq!(reply.status, 201, "{reply:?}");
        json_of(&reply)["client_id"].as_str().unwrap().to_string()
    }

    /// The query of a good authorization request of `app`.
    fn query(&self, app: &str) -> String {
        format!(
            "response_type=code&client_id={app}&redirect_uri={BACK}&code_challenge={CHALLENGE}&code_challenge_method=S256&state=s1"
        )
    }

    /// Open a login request of `app`: `(page ticket, confirmation number)`.
    fn ask(&self, app: &str) -> (String, String) {
        let reply = login::authorize(&self.remote, &self.addresses(), &self.settings(), &self.query(app));
        assert_eq!(reply.status, 303, "{reply:?}");
        let ticket = reply.header("location").unwrap().split("ticket=").nth(1).unwrap().to_string();
        let number = self.remote.approvals().waiting(self.remote.now()).last().unwrap().number.clone();
        (ticket, number)
    }

    /// The page of a request, looked at.
    fn page(&self, ticket: &str) -> Reply {
        login::wait(&self.remote, &self.addresses(), &self.settings(), &format!("ticket={ticket}"))
    }

    /// Look at the page of an approved request and take the code it sends on.
    fn code(&self, ticket: &str) -> String {
        let reply = self.page(ticket);
        assert_eq!(reply.status, 302, "{reply:?}");
        let to = reply.header("location").unwrap();
        form_urlencoded::parse(to.split_once('?').unwrap().1.as_bytes())
            .find(|(key, _)| key == "code")
            .map(|(_, value)| value.into_owned())
            .unwrap()
    }

    fn token(&self, fields: &[(&str, &str)]) -> Reply {
        let mut form = form_urlencoded::Serializer::new(String::new());
        for (key, value) in fields {
            form.append_pair(key, value);
        }
        login::token(&self.remote, &self.addresses(), &self.settings(), form.finish().as_bytes())
    }

    fn exchange(&self, app: &str, code: &str) -> Reply {
        self.token(&[
            ("grant_type", "authorization_code"),
            ("code", code),
            ("code_verifier", VERIFIER),
            ("client_id", app),
        ])
    }

    fn renew(&self, app: &str, refresh: &str) -> Reply {
        self.token(&[("grant_type", "refresh_token"), ("refresh_token", refresh), ("client_id", app)])
    }

    /// A whole login at the `view` level: `(app, access token, refresh token)`.
    pub(super) fn logged_in(&self) -> (String, String, String) {
        let app = self.app();
        let (ticket, number) = self.ask(&app);
        self.approve(&number, "view");
        let granted = json_of(&self.exchange(&app, &self.code(&ticket)));
        let token =
            |key: &str| granted[key].as_str().unwrap_or_else(|| panic!("no {key}: {granted}")).to_string();
        (app, token("access_token"), token("refresh_token"))
    }
}

fn json_of(reply: &Reply) -> Value {
    match &reply.body {
        Body::Json(value) => value.clone(),
        other => panic!("no JSON: {other:?}"),
    }
}

fn html_of(reply: &Reply) -> String {
    match &reply.body {
        Body::Html(page) => page.clone(),
        other => panic!("no page: {other:?}"),
    }
}

#[test]
fn an_approved_login_nobody_collects_is_removed_again() {
    let bench = bench("uncollected", "");
    let app = bench.app();
    let (ticket, number) = bench.ask(&app);
    let approved = bench.approve(&number, "full");
    assert_eq!(approved["status"], "approved");
    assert_eq!(bench.connections().len(), 1, "the connection exists from the approval on");

    // The browser page never comes by.
    bench.pass(u64::try_from(COLLECT_S).unwrap() - 1);
    bench.remote.sweep();
    assert_eq!(bench.connections().len(), 1, "it still has time");
    bench.pass(1);
    bench.remote.sweep();
    assert!(bench.connections().is_empty(), "a connection nothing can use is not kept");
    assert!(bench.log().contains("never collected the approved login"), "{}", bench.log());
    // The page that comes too late gets no code.
    let late = bench.page(&ticket);
    assert_eq!(late.header("location"), None, "{late:?}");
    assert!(html_of(&late).contains("start the connection again"), "{late:?}");
}

#[test]
fn a_code_can_be_exchanged_for_a_minute_and_its_connection_goes_when_it_was_not() {
    let bench = bench("code", "");
    let app = bench.app();
    let (ticket, number) = bench.ask(&app);
    bench.approve(&number, "view");
    let code = bench.code(&ticket);

    bench.pass(u64::try_from(CODE_S).unwrap());
    let late = bench.exchange(&app, &code);
    assert_eq!((late.status, json_of(&late)["error"].as_str()), (400, Some("invalid_grant")));
    bench.remote.sweep();
    assert!(bench.connections().is_empty());

    // Within its time it is good.
    let (ticket, number) = bench.ask(&app);
    bench.approve(&number, "view");
    let code = bench.code(&ticket);
    bench.pass(u64::try_from(CODE_S).unwrap() - 1);
    let granted = bench.exchange(&app, &code);
    assert_eq!(granted.status, 200, "{granted:?}");
    assert_eq!(json_of(&granted)["expires_in"], 3600);
    assert_eq!(granted.header("cache-control"), Some("no-store"));
    bench.pass(3000);
    bench.remote.sweep();
    assert_eq!(bench.connections().len(), 1, "a login that was collected stays");
}

#[test]
fn a_replaced_refresh_token_that_comes_back_after_the_grace_ends_the_login() {
    let bench = bench("reuse", "");
    let (app, _, first) = bench.logged_in();
    let second = json_of(&bench.renew(&app, &first));
    let second_refresh = second["refresh_token"].as_str().unwrap();

    bench.pass(u64::try_from(RETRY_GRACE_S).unwrap() + 1);
    let reused = bench.renew(&app, &first);
    assert_eq!((reused.status, json_of(&reused)["error"].as_str()), (400, Some("invalid_grant")));
    assert!(bench.connections().is_empty(), "two parties held the token: the login is over");
    assert!(bench.log().contains("had been replaced was presented again"), "{}", bench.log());
    // The newest token is of no use either now.
    assert_eq!(json_of(&bench.renew(&app, second_refresh))["error"], "invalid_grant");
    assert!(
        !bench.log().contains(&first[7..]) && !bench.log().contains(&second_refresh[7..]),
        "{}",
        bench.log()
    );
}

#[test]
fn a_login_that_is_not_renewed_in_its_time_is_removed() {
    let bench = bench("lapsed", "[login]\naccess_ttl_s = 60\nrefresh_ttl_s = 600\n");
    let (app, access, refresh) = bench.logged_in();
    let now = || bench.remote.now();
    assert!(bench.remote.store().authenticate(&access, now()).unwrap().is_some());
    bench.pass(60);
    assert!(bench.remote.store().authenticate(&access, now()).unwrap().is_none(), "the access token ran out");
    bench.pass(539);
    bench.remote.sweep();
    assert_eq!(bench.connections().len(), 1, "it can still be renewed");
    bench.pass(1);
    assert_eq!(json_of(&bench.renew(&app, &refresh))["error"], "invalid_grant");
    bench.remote.sweep();
    assert!(bench.connections().is_empty());
    assert!(bench.log().contains("can no longer be renewed"), "{}", bench.log());
}

#[test]
fn the_use_of_a_connection_is_written_at_most_once_a_minute() {
    let bench = bench("touch", "");
    let key = manage::key_new(&bench.remote, &json!({"name": "bot", "level": "view"})).unwrap();
    let connection = bench.connections().remove(0);
    assert_eq!(key["connection"]["id"], connection.id.as_str());
    let last_used = || bench.connections()[0].last_used_at;

    bench.remote.touch(&connection);
    assert_eq!(last_used(), Some(at("2026-03-01T10:00:00Z")));
    bench.pass(59);
    bench.remote.touch(&connection);
    assert_eq!(last_used(), Some(at("2026-03-01T10:00:00Z")), "not written again so soon");
    bench.pass(1);
    bench.remote.touch(&connection);
    assert_eq!(last_used(), Some(at("2026-03-01T10:01:00Z")));
}

#[test]
fn the_page_speaks_the_language_of_the_settings_and_says_how_long_it_waits() {
    let korean = bench("korean", "language = \"ko\"\n\n[login]\nrequest_ttl_s = 90\n");
    let app = korean.app();
    let (ticket, number) = korean.ask(&app);
    let page = html_of(&korean.page(&ticket));
    let shown = format!("{}-{}", &number[..3], &number[3..]);
    assert!(page.contains(&format!("<code>tenawa approve {shown}</code>")), "{page}");
    assert!(page.contains("확인 번호") && page.contains("약 2분"), "{page}");
    assert!(page.contains(&format!("url=http://127.0.0.1:4100/oauth/wait?ticket={ticket}")), "{page}");
    korean.pass(45);
    assert!(html_of(&korean.page(&ticket)).contains("약 1분"));
    korean.pass(45);
    let gone = korean.page(&ticket);
    assert_eq!(gone.status, 410);
    assert!(html_of(&gone).contains("더 이상 기다리고 있지 않습니다"), "{gone:?}");

    let english = bench("english", "");
    let app = english.app();
    let (ticket, _) = english.ask(&app);
    assert!(html_of(&english.page(&ticket)).contains("Your confirmation number"));
}

#[test]
fn a_state_that_is_too_long_is_refused_and_not_sent_back() {
    let bench = bench("state", "");
    let app = bench.app();
    let ask = |state: &str| {
        let query = format!(
            "response_type=code&client_id={app}&redirect_uri={BACK}&code_challenge={CHALLENGE}&code_challenge_method=S256&state={state}"
        );
        login::authorize(&bench.remote, &bench.addresses(), &bench.settings(), &query)
    };
    assert_eq!(ask(&"s".repeat(super::limits::MAX_STATE_CHARS)).status, 303);
    let refused = ask(&"s".repeat(super::limits::MAX_STATE_CHARS + 1));
    assert_eq!(refused.status, 302, "{refused:?}");
    let to = refused.header("location").unwrap();
    assert!(to.starts_with(&format!("{BACK}?error=invalid_request")), "{to}");
    assert!(!to.contains("state="), "{to}");
    assert_eq!(bench.remote.approvals().waiting(bench.remote.now()).len(), 1);
}

#[test]
fn a_state_of_1110_characters_goes_through_the_whole_login_and_comes_back_unchanged() {
    // A chat app sent a `state` of this length on 2026-12-20; the value here is made up (letters, digits,
    // characters that a browser has to percent-encode, and a non-ASCII letter).
    let state: String = "aZ09-_.~ {\"k\":[1,2]}&=?/가".chars().cycle().take(1110).collect();
    assert_eq!(state.chars().count(), 1110);
    let bench = bench("state1110", "");
    let app = bench.app();
    let mut query = form_urlencoded::Serializer::new(String::new());
    query
        .append_pair("response_type", "code")
        .append_pair("client_id", &app)
        .append_pair("redirect_uri", BACK)
        .append_pair("code_challenge", CHALLENGE)
        .append_pair("code_challenge_method", "S256")
        .append_pair("state", &state);
    let opened = login::authorize(&bench.remote, &bench.addresses(), &bench.settings(), &query.finish());
    assert_eq!(opened.status, 303, "{opened:?}");
    let ticket = opened.header("location").unwrap().split("ticket=").nth(1).unwrap().to_string();
    // The page with the number, then the approval, then the return to the app.
    let waiting = bench.page(&ticket);
    assert_eq!(waiting.status, 200, "{waiting:?}");
    let number = bench.remote.approvals().waiting(bench.remote.now()).last().unwrap().number.clone();
    assert_eq!(bench.approve(&number, "view")["status"], "approved");
    let back = bench.page(&ticket);
    assert_eq!(back.status, 302, "{back:?}");
    let to = back.header("location").unwrap();
    assert!(to.starts_with(&format!("{BACK}?")), "{to}");
    let returned: std::collections::BTreeMap<String, String> =
        form_urlencoded::parse(to.split_once('?').unwrap().1.as_bytes())
            .map(|(key, value)| (key.into_owned(), value.into_owned()))
            .collect();
    assert_eq!(returned.get("state"), Some(&state), "the state came back changed");
    assert!(returned.contains_key("code") && returned.contains_key("iss"), "{to}");
}

#[test]
fn an_app_over_its_share_is_told_so_and_pushes_nothing_out() {
    let bench = bench("share", "language = \"ko\"\n");
    let app = bench.app();
    let waiting: Vec<(String, String)> = (0..3).map(|_| bench.ask(&app)).collect();
    let refused = login::authorize(&bench.remote, &bench.addresses(), &bench.settings(), &bench.query(&app));
    assert_eq!(refused.status, 429, "{refused:?}");
    assert_eq!(refused.header("retry-after"), Some("60"));
    assert!(html_of(&refused).contains("이 앱의 요청이 이미 기다리고 있습니다"), "{refused:?}");
    // The three that wait are still there, each on its own page.
    for (ticket, _) in &waiting {
        assert_eq!(bench.page(ticket).status, 200);
    }
    assert_eq!(bench.remote.approvals().waiting(bench.remote.now()).len(), 3);
}

#[test]
fn a_taken_name_gets_a_number_behind_it_and_stays_a_name() {
    let taken = |names: &[&str]| names.iter().map(|name| (*name).to_string()).collect::<Vec<_>>();
    assert_eq!(manage::free_name(&taken(&[]), "Chat App"), "Chat App");
    assert_eq!(manage::free_name(&taken(&["Other"]), "Chat App"), "Chat App");
    assert_eq!(manage::free_name(&taken(&["Chat App"]), "Chat App"), "Chat App 2");
    assert_eq!(
        manage::free_name(&taken(&["Chat App", "Chat App 2", "Chat App 3"]), "Chat App"),
        "Chat App 4"
    );
    assert_eq!(
        manage::free_name(&taken(&["chat app"]), "Chat App"),
        "Chat App",
        "another case is another name"
    );
    // A name of the longest length makes room for its number.
    let long = "x".repeat(super::limits::MAX_NAME_CHARS);
    let numbered = manage::free_name(&taken(&[&long]), &long);
    assert_eq!(numbered.chars().count(), super::limits::MAX_NAME_CHARS);
    assert!(numbered.ends_with("x 2") && numbered != long, "{numbered}");
    let wide = "가".repeat(super::limits::MAX_NAME_CHARS);
    assert_eq!(manage::free_name(&taken(&[&wide]), &wide).chars().count(), super::limits::MAX_NAME_CHARS);
}

#[test]
fn an_approval_names_the_request_that_was_shown() {
    let bench = bench("named", "");
    let app = bench.app();
    let (_, number) = bench.ask(&app);
    let unnamed = manage::approve(&bench.remote, &json!({"number": number, "level": "view"})).unwrap_err();
    assert_eq!(unnamed.code, tenawa_core::ErrorCode::InvalidInput);
    assert!(unnamed.message.contains("request"), "{}", unnamed.message);
    let other = manage::approve(&bench.remote, &json!({"number": number, "level": "view", "request": "r_0"}))
        .unwrap();
    assert_eq!(other["status"], "changed");
    assert!(bench.connections().is_empty());
    assert_eq!(bench.approve(&number, "view")["status"], "approved");
}

#[test]
fn requests_from_outside_do_not_make_the_log_grow() {
    let bench = bench("quiet", "");
    let app = bench.app();
    let before = bench.log();
    assert_eq!(before.lines().count(), 1, "one line for the registration: {before}");
    for _ in 0..200 {
        let asked =
            login::authorize(&bench.remote, &bench.addresses(), &bench.settings(), &bench.query(&app));
        assert!(matches!(asked.status, 303 | 429), "{asked:?}");
        let unknown =
            login::authorize(&bench.remote, &bench.addresses(), &bench.settings(), "client_id=app_x");
        assert_eq!(unknown.status, 400);
        assert_eq!(bench.exchange(&app, "tnw_ac_made_up").status / 100, 4);
        assert_eq!(bench.page("made-up-ticket").status, 410);
    }
    assert_eq!(bench.log(), before, "nothing was written for any of them");
}

#[test]
fn a_joined_computer_is_refused_without_a_main_address_that_is_not_plain() {
    // The refusal reaches inside callers as a sentence and as a value for their own sentence.
    let secret = "https://user:fake-pass-word@main.example/?key=fake-key-word";
    let odd = bench("joined-odd", &format!("role = \"member\"\nmain_address = \"{secret}\"\n"));
    let error = manage::pending(&odd.remote).unwrap_err();
    let shown = format!("{} {:?}", error.message, error.extra);
    assert!(!shown.contains("fake-") && !shown.contains("main.example"), "{shown}");
    // A plain one is named, as before.
    let bench = bench("joined-plain", "role = \"member\"\nmain_address = \"https://main.example\"\n");
    let error = manage::pending(&bench.remote).unwrap_err();
    assert!(error.message.contains("(https://main.example)"), "{}", error.message);
}

#[test]
fn settings_that_cannot_be_read_stop_the_commands_without_quoting_the_file() {
    let bench = bench("broken", "langauge = \"ko\"\n");
    for answer in [
        manage::pending(&bench.remote),
        manage::connections(&bench.remote),
        manage::where_it_is(&bench.remote),
    ] {
        let error = answer.unwrap_err();
        assert_eq!(error.code, tenawa_core::ErrorCode::Internal);
        assert!(!error.message.contains("langauge"), "{}", error.message);
    }
    // The log is the owner's, and says what kind of mistake and where (never the file's words).
    assert!(
        bench.log().contains("at line 1, column 1"),
        "the owner's log names the mistake: {}",
        bench.log()
    );
}

/// One end of a connection to the entrance, and the entrance at the other.
fn connect(bench: &Bench) -> (DuplexStream, tokio::task::JoinHandle<()>) {
    let (client, server) = tokio::io::duplex(64 * 1024);
    let entrance = Arc::new(Entrance::new(bench.remote.clone()));
    // The trigger is dropped at once, which is not a shutdown: a signal
    // whose sender is gone only ends a wait for it.
    let (trigger, shutdown) = Shutdown::new();
    let serving = tokio::spawn(async move {
        let _trigger = trigger;
        converse(server, entrance, shutdown).await;
    });
    (client, serving)
}

/// Everything the entrance sends until it hangs up.
async fn until_hung_up(client: &mut DuplexStream) -> String {
    let mut answer = Vec::new();
    let _ = client.read_to_end(&mut answer).await;
    String::from_utf8_lossy(&answer).into_owned()
}

#[tokio::test(start_paused = true)]
async fn a_connection_that_says_nothing_is_hung_up_on() {
    let bench = bench("silent", "");
    let (mut client, serving) = connect(&bench);
    let started = tokio::time::Instant::now();
    let answer = until_hung_up(&mut client).await;
    assert!(!answer.contains("200 OK"), "{answer}");
    assert_eq!(started.elapsed(), HEAD_TIME, "it had the time for its request line and headers, and no more");
    serving.await.unwrap();

    // The same for a request whose headers never end.
    let (mut client, _serving) = connect(&bench);
    client
        .write_all(b"GET /.well-known/oauth-protected-resource HTTP/1.1\r\nHost: 127.0.0.1\r\n")
        .await
        .unwrap();
    let started = tokio::time::Instant::now();
    let answer = until_hung_up(&mut client).await;
    assert!(!answer.contains("200 OK"), "{answer}");
    assert_eq!(started.elapsed(), HEAD_TIME);
}

#[tokio::test]
async fn while_the_settings_cannot_be_read_nothing_is_answered() {
    let bench = bench("unreadable", "langauge = \"ko\"\n");
    let (mut client, _serving) = connect(&bench);
    client
        .write_all(b"GET /.well-known/oauth-protected-resource HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\n\r\n")
        .await
        .unwrap();
    let answer = until_hung_up(&mut client).await;
    assert!(answer.starts_with("HTTP/1.1 503"), "{answer}");
    assert!(!answer.contains("langauge") && !answer.contains("resource"), "{answer}");
}

#[tokio::test]
async fn a_joined_computer_and_a_switched_off_entrance_answer_nothing() {
    let get =
        b"GET /.well-known/oauth-protected-resource HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\n\r\n";
    for (name, settings) in [
        ("member", "role = \"member\"\n\n[remote]\nenabled = true\n"),
        ("off", "[remote]\nenabled = false\n"),
    ] {
        // The settings are what they are at the moment of the request: an
        // entrance that still listens takes nothing all the same.
        let bench = bench(name, settings);
        let key = bench.remote.store().create_connection(
            tenawa_store::NewConnection::Key { name: "bot".to_string(), level: tenawa_core::Level::Full },
            bench.remote.now(),
        );
        let key = key.unwrap().1;
        let (mut client, _serving) = connect(&bench);
        client.write_all(get).await.unwrap();
        let answer = until_hung_up(&mut client).await;
        assert!(answer.starts_with("HTTP/1.1 503"), "{name}: {answer}");
        // Not even with a key that is good.
        let (mut client, _serving) = connect(&bench);
        let post = format!(
            "POST / HTTP/1.1\r\nHost: 127.0.0.1\r\nAuthorization: Bearer {}\r\nContent-Length: 2\r\nConnection: close\r\n\r\n{{}}",
            key.expose()
        );
        client.write_all(post.as_bytes()).await.unwrap();
        let answer = until_hung_up(&mut client).await;
        assert!(answer.starts_with("HTTP/1.1 503"), "{name}: {answer}");
        assert_eq!(bench.connections()[0].last_used_at, None, "{name}: the key was not even looked at");
    }
}

#[tokio::test(start_paused = true)]
async fn a_body_that_does_not_come_is_given_up_on() {
    let bench = bench("slow-body", "");
    let (mut client, _serving) = connect(&bench);
    client
        .write_all(b"POST /oauth/register HTTP/1.1\r\nHost: 127.0.0.1\r\nContent-Length: 200\r\n\r\n{\"client_name\":")
        .await
        .unwrap();
    let started = tokio::time::Instant::now();
    let answer = until_hung_up(&mut client).await;
    assert!(answer.starts_with("HTTP/1.1 408"), "{answer}");
    assert_eq!(started.elapsed(), BODY_TIME);
    assert!(bench.remote.store().login_clients().unwrap().is_empty());
}

#[tokio::test(start_paused = true)]
async fn a_connection_is_ended_after_its_time_however_busy_it_is() {
    let bench = bench("lifetime", "");
    let (mut client, serving) = connect(&bench);
    let started = tokio::time::Instant::now();
    let request = b"GET /.well-known/oauth-protected-resource HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n";
    let mut answered = 0;
    let mut buffer = vec![0u8; 16 * 1024];
    // One request every five seconds: never idle long enough to be hung up on.
    loop {
        // A connection that outlives its time fails the test instead of
        // keeping it running.
        assert!(started.elapsed() < CONNECTION_LIFE * 2, "the connection was never ended");
        if client.write_all(request).await.is_err() {
            break;
        }
        match client.read(&mut buffer).await {
            Ok(read) if read > 0 => {
                assert!(
                    buffer[..read].starts_with(b"HTTP/1.1 200"),
                    "{}",
                    String::from_utf8_lossy(&buffer[..read])
                );
                answered += 1;
            }
            _ => break,
        }
        tokio::time::sleep(Duration::from_secs(5)).await;
    }
    serving.await.unwrap();
    assert!(answered >= 100, "it was served while it lived: {answered}");
    let lived = started.elapsed();
    assert!(lived >= CONNECTION_LIFE && lived < CONNECTION_LIFE + Duration::from_secs(10), "{lived:?}");
}

#[tokio::test(start_paused = true)]
async fn a_connection_whose_client_never_reads_its_answer_is_dropped_a_bounded_time_after_its_life() {
    let bench = bench("never-reads", "");
    // An answer far bigger than the connection's buffers hold: many sessions.
    for number in 0..600 {
        bench.fake.add_terminal(
            json!({"name": format!("agent number {number} with a name that is long enough"), "cwd": "/work"}),
        );
    }
    let (_, key) = bench
        .remote
        .store()
        .create_connection(
            tenawa_store::NewConnection::Key { name: "bot".to_string(), level: tenawa_core::Level::View },
            bench.remote.now(),
        )
        .unwrap();
    let params = json!({
        "name": "overview",
        "arguments": {"scope": "all"},
        "_meta": {
            "io.modelcontextprotocol/protocolVersion": "2026-07-28",
            "io.modelcontextprotocol/clientInfo": {"name": "test", "version": "0"},
            "io.modelcontextprotocol/clientCapabilities": {},
        },
    });
    let body = json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": params}).to_string();
    let request = format!(
        "POST / HTTP/1.1\r\nHost: 127.0.0.1:4100\r\nAuthorization: Bearer {}\r\nContent-Type: application/json\r\nAccept: application/json, text/event-stream\r\nMcp-Protocol-Version: 2026-07-28\r\nMcp-Method: tools/call\r\nMcp-Name: overview\r\nContent-Length: {}\r\n\r\n{body}",
        key.expose(),
        body.len()
    );
    let (mut client, serving) = connect(&bench);
    client.write_all(request.as_bytes()).await.unwrap();
    // The client never reads: the answer is under way when the life of the
    // connection is over, and still is a moment before its extra time is.
    tokio::time::sleep(CONNECTION_LIFE + ANSWER_AFTER_LIFE - Duration::from_secs(5)).await;
    assert!(!serving.is_finished(), "the answer under way gets its extra time");
    tokio::time::sleep(Duration::from_secs(10)).await;
    assert!(serving.is_finished(), "after the extra time the connection is dropped, read or not");
}

#[tokio::test(start_paused = true)]
async fn a_download_nobody_reads_fails_at_its_time_with_its_place_given_back_and_its_connection_ends_within_the_bound()
 {
    use super::limits::TRANSFER_TIME;
    let bench = bench("nobody-reads", "[outside]\naddress = \"https://tenawa.test\"\nmade_by = \"manual\"\n");
    let work = bench.root.join("work");
    std::fs::create_dir_all(&work).unwrap();
    // Far more than the connection's buffers hold, so that it cannot be written out.
    std::fs::write(work.join("big.bin"), vec![1u8; 4 * 1024 * 1024]).unwrap();
    let session = bench.fake.add_terminal(json!({"name": "agent", "cwd": work.display().to_string()}));
    // The connection that makes the link is one of the store: a transfer of a
    // connection that is not there is cut by the watch.
    let new = tenawa_store::NewConnection::Key { name: "bot".to_string(), level: tenawa_core::Level::Full };
    let maker = bench.remote.store().create_connection(new, bench.remote.now()).unwrap().0.id;
    let caller = tenawa_tools::Caller::connection("bot", tenawa_core::Level::Full).with_connection_id(maker);
    let made = bench
        .remote
        .dispatcher()
        .call(&caller, "file_link", json!({"action": "download", "id": session, "path": "big.bin"}))
        .await
        .unwrap();
    let ticket = made["url"].as_str().unwrap().rsplit('=').next().unwrap().to_string();
    let free_places = || {
        let places: Vec<_> = std::iter::from_fn(|| bench.remote.files().slot()).collect();
        places.len()
    };
    let (mut client, serving) = connect(&bench);
    let started = tokio::time::Instant::now();
    let press =
        format!("POST /file?ticket={ticket} HTTP/1.1\r\nHost: tenawa.test\r\nContent-Length: 0\r\n\r\n");
    client.write_all(press.as_bytes()).await.unwrap();
    // The client never reads.
    tokio::time::sleep(Duration::from_secs(1)).await;
    assert_eq!(bench.remote.files().state_of(&ticket), Some(files::State::Claimed));
    let while_held = free_places();
    // Not before its time, and then at it.
    tokio::time::sleep(TRANSFER_TIME - Duration::from_secs(2)).await;
    assert_eq!(bench.remote.files().state_of(&ticket), Some(files::State::Claimed), "not cut early");
    tokio::time::sleep(Duration::from_secs(3)).await;
    assert_eq!(
        bench.remote.files().state_of(&ticket),
        Some(files::State::Failed),
        "failed at its time, unread"
    );
    assert_eq!(free_places(), while_held + 1, "its place is given back");
    // Its connection ends within the life of a connection and the extra
    // time of its answer, and nobody read a byte.
    tokio::time::timeout(CONNECTION_LIFE + ANSWER_AFTER_LIFE, serving).await.unwrap().unwrap();
    assert!(started.elapsed() <= CONNECTION_LIFE + ANSWER_AFTER_LIFE);
    drop(client);
}

// ---- a computer asks to join ----------------------------------------------------

use super::approvals::Collected;
use super::link::Desk;
use tenawa_link::{JoinAnswer, JoinDesk};
use tenawa_store::{ConnectionKind, Secret};

impl Bench {
    fn desk(&self) -> Desk {
        Desk(self.remote.clone())
    }

    /// The digits of a shown confirmation number.
    fn digits(shown: &str) -> String {
        shown.replace('-', "")
    }

    /// Approve the join request `number` the way the command does: look,
    /// then name what was seen, and say that it is a join.
    fn approve_join(&self, number: &str) -> Result<Value, tenawa_core::ToolError> {
        self.approve_with(number, json!({"join": true}))
    }

    /// Approve `number` after a look, with these fields besides the number
    /// and the request that was seen.
    fn approve_with(&self, number: &str, more: Value) -> Result<Value, tenawa_core::ToolError> {
        let shown = manage::approve(&self.remote, &json!({"number": number, "preview": true}))?;
        let mut params = json!({"number": number, "request": shown["request"]["id"]});
        for (key, value) in more.as_object().unwrap() {
            params[key] = value.clone();
        }
        manage::approve(&self.remote, &params)
    }
}

#[test]
fn a_computer_that_asks_to_join_is_approved_without_a_level_and_collects_its_key() {
    let bench = bench("join", "");
    let ticket = bench.desk().ask("mb").unwrap();
    assert_eq!(ticket.number.len(), 7, "shown as 123-456: {}", ticket.number);
    assert_eq!(ticket.expires_at, "2026-03-01T10:10:00Z", "it runs out like a login request");
    // Nothing exists yet: no connection, no key.
    assert!(bench.connections().is_empty());
    assert_eq!(bench.desk().collect(&ticket.ticket).unwrap(), JoinAnswer::Waiting);

    // The same list and the same commands as a login; the screen says which kind it is.
    let pending = manage::pending(&bench.remote).unwrap();
    let request = &pending["requests"][0];
    assert_eq!((&request["kind"], &request["host"]), (&json!("join"), &json!("mb")));
    assert_eq!(request["needs_level"], false);
    assert_eq!((&request["app"], &request["return_to"]), (&Value::Null, &Value::Null));
    let number = Bench::digits(&ticket.number);
    let preview = manage::approve(&bench.remote, &json!({"number": number, "preview": true})).unwrap();
    assert_eq!((&preview["status"], &preview["request"]["kind"]), (&json!("waiting"), &json!("join")));
    assert!(bench.connections().is_empty(), "a look decides nothing");

    // A joined computer has no level, and none can be given to it.
    let with_level = manage::approve(
        &bench.remote,
        &json!({"number": number, "request": preview["request"]["id"], "level": "full"}),
    );
    assert_eq!(with_level.unwrap_err().code, tenawa_core::ErrorCode::InvalidInput);
    assert!(bench.connections().is_empty());

    // And it joins only by an approval that says it approves a join:
    // "approve this number" alone, from whoever calls, joins nothing.
    for unsaid in [json!({}), json!({"join": false}), json!({"join": null}), json!({"name": "mb"})] {
        let refused = bench.approve_with(&number, unsaid.clone()).unwrap_err();
        assert_eq!(
            manage::Reason::of(&refused),
            Some(manage::Reason::JoinNotConfirmed),
            "{unsaid}: {refused:?}"
        );
        assert_eq!(
            refused.message,
            format!(
                "Request {0} is a request to join, and nothing was approved. Once it has joined, the computer \"mb\" sees and steers every session on every computer of yours, hidden ones included, with nothing redacted. To approve it, say that it is a join: `tenawa approve {0} --join`.",
                ticket.number
            )
        );
        assert!(bench.connections().is_empty(), "{unsaid}");
        assert!(!bench.remote.approvals().holds_a_join_key(), "{unsaid}");
    }
    // What `join` holds must be a yes or a no.
    let odd = bench.approve_with(&number, json!({"join": "yes"})).unwrap_err();
    assert_eq!(odd.code, tenawa_core::ErrorCode::InvalidInput);
    assert!(bench.connections().is_empty());
    // A level is refused also when the join is said.
    let both = bench.approve_with(&number, json!({"join": true, "level": "view"})).unwrap_err();
    assert_eq!(both.message, "A computer that joins has no level: approve it without `level`.");
    assert!(bench.connections().is_empty());
    // The request waited through all of that.
    assert_eq!(manage::pending(&bench.remote).unwrap()["requests"].as_array().unwrap().len(), 1);

    let done = bench.approve_join(&number).unwrap();
    assert_eq!(done["status"], "approved");
    let connection = &done["connection"];
    assert_eq!((&connection["kind"], &connection["name"]), (&json!("member"), &json!("mb")));
    assert_eq!(connection["level"], Value::Null, "a member has no level");
    assert!(!done.to_string().contains("tnw_"), "the key is not in the answer: {done}");
    assert!(!bench.log().contains("tnw_"), "nor in the log");

    // The computer that asked comes by: the key.
    assert!(bench.remote.approvals().holds_a_join_key(), "held until it is collected");
    let JoinAnswer::Approved { key, main_host } = bench.desk().collect(&ticket.ticket).unwrap() else {
        panic!("not approved");
    };
    // An answer can be lost on its way: within the time for collecting, the
    // same ticket gets the same key again, and nobody else does.
    let JoinAnswer::Approved { key: again, .. } = bench.desk().collect(&ticket.ticket).unwrap() else {
        panic!("the ticket no longer collects");
    };
    assert_eq!(again, key);
    assert_eq!(bench.desk().collect(&Secret::new("another-ticket")).unwrap(), JoinAnswer::Gone);
    assert_eq!(bench.connections().len(), 1, "collecting twice makes nothing twice");
    assert_eq!(main_host, "box");
    let known = bench.remote.store().authenticate(key.expose(), bench.remote.now()).unwrap().unwrap();
    assert_eq!((known.kind, known.name.as_str()), (ConnectionKind::Member, "mb"));
    // After that time the key is dropped: the ticket collects nothing, and
    // the connection of the computer that did collect stays.
    bench.pass(COLLECT_S as u64 + 1);
    assert_eq!(bench.desk().collect(&ticket.ticket).unwrap(), JoinAnswer::Gone);
    bench.remote.sweep();
    assert!(!bench.remote.approvals().holds_a_join_key(), "not kept a moment longer");
    assert_eq!(bench.desk().collect(&ticket.ticket).unwrap(), JoinAnswer::Gone);
    assert_eq!(bench.connections().len(), 1, "a collected key keeps its connection");
    // The main computer kept nothing it could hand out again.
    let files = std::fs::read_to_string(bench.remote.store().data_dir().join("connections.json")).unwrap();
    assert!(!files.contains(key.expose()), "only the non-reversible form is on disk");
    assert!(!bench.log().contains(key.expose()));
    // A member is no outside caller at the MCP address.
    assert_eq!(super::server::caller_for(&known), None);

    // The same number again: already handled.
    let again = manage::approve(&bench.remote, &json!({"number": number, "preview": true})).unwrap();
    assert_eq!((&again["status"], &again["outcome"]), (&json!("already_handled"), &json!("approved")));
    assert_eq!(bench.connections().len(), 1);
}

#[test]
fn a_denied_request_to_join_makes_nothing() {
    let bench = bench("join-deny", "");
    let ticket = bench.desk().ask("mb").unwrap();
    let number = Bench::digits(&ticket.number);
    let denied = manage::deny(&bench.remote, &json!({"number": number})).unwrap();
    assert_eq!((&denied["status"], &denied["request"]["host"]), (&json!("denied"), &json!("mb")));
    assert_eq!(bench.desk().collect(&ticket.ticket).unwrap(), JoinAnswer::Denied);
    assert!(bench.connections().is_empty());
    let late = bench.approve_join(&number).unwrap();
    assert_eq!((&late["status"], &late["outcome"]), (&json!("already_handled"), &json!("denied")));
    assert!(bench.connections().is_empty());
}

#[test]
fn a_request_to_join_runs_out_like_a_login_request() {
    let bench = bench("join-expiry", "[login]\nrequest_ttl_s = 120\n");
    let ticket = bench.desk().ask("mb").unwrap();
    let number = Bench::digits(&ticket.number);
    bench.pass(119);
    assert_eq!(bench.desk().collect(&ticket.ticket).unwrap(), JoinAnswer::Waiting);
    bench.pass(1);
    assert_eq!(bench.desk().collect(&ticket.ticket).unwrap(), JoinAnswer::Gone);
    assert_eq!(bench.approve_join(&number).unwrap_err().code, tenawa_core::ErrorCode::NotFound);
    assert!(manage::pending(&bench.remote).unwrap()["requests"].as_array().unwrap().is_empty());
    assert!(bench.connections().is_empty());
}

#[test]
fn a_name_the_main_computer_or_a_joined_computer_has_is_refused() {
    let bench = bench("join-names", "");
    // The main computer's own name.
    let own = bench.desk().ask("box").unwrap_err();
    assert_eq!(own.code, tenawa_core::ErrorCode::InvalidInput);
    assert!(own.message.contains("--host"), "{}", own.message);
    // In another letter case it is the same name.
    for same in ["Box", "BOX"] {
        assert_eq!(bench.desk().ask(same).unwrap_err().code, tenawa_core::ErrorCode::InvalidInput, "{same}");
    }
    // No name at all, and what cannot be one.
    for bad in ["", "mb/t1", "mb:cli"] {
        assert_eq!(bench.desk().ask(bad).unwrap_err().code, tenawa_core::ErrorCode::InvalidInput, "{bad}");
    }
    // Two ask for one name: the first approval takes it.
    let first = bench.desk().ask("mb").unwrap();
    let second = bench.desk().ask("mb").unwrap();
    bench.approve_join(&Bench::digits(&first.number)).unwrap();
    let refused = bench.approve_join(&Bench::digits(&second.number)).unwrap_err();
    assert_eq!(refused.code, tenawa_core::ErrorCode::InvalidInput);
    assert_eq!(bench.connections().len(), 1, "nothing was made for the second");
    // And once it is joined, asking for it is refused at once, in whichever letter case.
    bench.pass(61); // (a new minute: asking is bounded by the minute)
    for same in ["mb", "MB", "Mb"] {
        let third = bench.desk().ask(same).unwrap_err();
        assert_eq!(third.code, tenawa_core::ErrorCode::InvalidInput, "{same}");
    }
    assert!(manage::pending(&bench.remote).unwrap()["requests"].as_array().unwrap().len() == 1);
}

#[test]
fn an_approved_join_nobody_collects_is_removed_again() {
    let bench = bench("join-abandoned", "");
    let ticket = bench.desk().ask("mb").unwrap();
    bench.approve_join(&Bench::digits(&ticket.number)).unwrap();
    assert_eq!(bench.connections().len(), 1);
    bench.pass(COLLECT_S as u64 + 1);
    bench.remote.sweep();
    assert!(bench.connections().is_empty(), "a key nobody holds opens nothing");
    assert!(!bench.remote.approvals().holds_a_join_key(), "the key went with its connection");
    assert_eq!(bench.desk().collect(&ticket.ticket).unwrap(), JoinAnswer::Gone);
    assert!(bench.log().contains("never collected its key"), "{}", bench.log());
}

#[test]
fn requests_to_join_are_bounded_and_never_take_the_place_of_logins() {
    let bench = bench("join-bounds", "");
    for index in 0..3 {
        bench.desk().ask(&format!("mb{index}")).unwrap();
    }
    // Three wait: a fourth is told to come back later, and nothing waits longer for it.
    let fourth = bench.desk().ask("mb3").unwrap_err();
    assert_eq!(fourth.code, tenawa_core::ErrorCode::SlowDown);
    assert!(fourth.extra.get("retry_after_s").is_some());
    assert_eq!(manage::pending(&bench.remote).unwrap()["requests"].as_array().unwrap().len(), 3);
    // A login still gets its place.
    let app = bench.app();
    let (_, number) = bench.ask(&app);
    assert_eq!(bench.approve(&number, "view")["status"], "approved");
    // A flood within one minute is cut off also when nothing waits (each
    // request is denied at once here, so the waiting list stays empty).
    bench.pass(700);
    for _ in 0..super::limits::JOIN_ASKS_PER_MINUTE {
        let ticket = bench.desk().ask("flood").unwrap();
        manage::deny(&bench.remote, &json!({"number": Bench::digits(&ticket.number)})).unwrap();
    }
    assert!(manage::pending(&bench.remote).unwrap()["requests"].as_array().unwrap().is_empty());
    let cut_off = bench.desk().ask("flood").unwrap_err();
    assert_eq!(cut_off.code, tenawa_core::ErrorCode::SlowDown);
    // The next minute takes requests again.
    bench.pass(61);
    bench.desk().ask("flood").unwrap();
}

#[test]
fn the_ticket_of_a_join_request_opens_no_page_and_a_page_ticket_collects_no_key() {
    let bench = bench("join-ticket", "");
    let ticket = bench.desk().ask("mb").unwrap();
    assert_eq!(bench.page(ticket.ticket.expose()).status, 410, "a join ticket is no page");
    bench.approve_join(&Bench::digits(&ticket.number)).unwrap();
    assert_eq!(bench.page(ticket.ticket.expose()).status, 410);
    // The other way round: the ticket of a login page collects nothing.
    let app = bench.app();
    let (page_ticket, number) = bench.ask(&app);
    bench.approve(&number, "full");
    assert_eq!(bench.remote.approvals().collect_join(&page_ticket, bench.remote.now()), Collected::Gone);
    assert_eq!(bench.desk().collect(&Secret::new("not-a-ticket")).unwrap(), JoinAnswer::Gone);
}

#[test]
fn on_a_joined_computer_nobody_is_approved() {
    let bench = bench("join-member", "role = \"member\"\nmain_address = \"https://main.example\"\n");
    for refused in [
        manage::pending(&bench.remote),
        manage::approve(&bench.remote, &json!({"number": "123456", "preview": true})),
        manage::deny(&bench.remote, &json!({"number": "123456"})),
        manage::connections(&bench.remote),
        manage::key_new(&bench.remote, &json!({"name": "bot", "level": "view"})),
    ] {
        let error = refused.unwrap_err();
        assert_eq!(error.code, tenawa_core::ErrorCode::Unsupported);
        assert!(error.message.contains("main computer"), "{}", error.message);
    }
}

#[test]
fn every_refusal_a_command_can_meet_names_its_reason_and_what_it_speaks_of() {
    use manage::Reason;
    use tenawa_core::ErrorCode;
    let main = bench("reasons", "");
    // A joined computer, and a second request for its name.
    let first = main.desk().ask("mb").unwrap();
    let second = main.desk().ask("mb").unwrap();
    let member = main.approve_join(&Bench::digits(&first.number)).unwrap()["connection"]["id"].clone();
    manage::key_new(&main.remote, &json!({"name": "bot", "level": "view"})).unwrap();
    // A login request that waits.
    let (_, login) = main.ask(&main.app());
    let login_shown = format!("{}-{}", &login[..3], &login[3..]);
    let joined = bench("reasons-joined", "role = \"member\"\nmain_address = \"https://main.example\"\n");
    let joined_bare = bench("reasons-joined-bare", "role = \"member\"\n");

    let refusals = [
        (
            manage::pending(&joined.remote),
            Reason::JoinedComputer,
            ErrorCode::Unsupported,
            vec![("main_address", "https://main.example")],
        ),
        (manage::pending(&joined_bare.remote), Reason::JoinedComputer, ErrorCode::Unsupported, vec![]),
        (
            manage::deny(&main.remote, &json!({"number": "12"})),
            Reason::BadNumber,
            ErrorCode::InvalidInput,
            vec![],
        ),
        (
            manage::deny(&main.remote, &json!({"number": "000000"})),
            Reason::NoRequest,
            ErrorCode::NotFound,
            vec![("number", "000-000")],
        ),
        (
            manage::key_new(&main.remote, &json!({"name": "\u{1b}\n", "level": "view"})),
            Reason::EmptyName,
            ErrorCode::InvalidInput,
            vec![],
        ),
        (
            manage::key_new(&main.remote, &json!({"name": "bot", "level": "full"})),
            Reason::NameTaken,
            ErrorCode::InvalidInput,
            vec![("name", "bot")],
        ),
        (
            manage::connection_revoke(&main.remote, &json!({"id": "c_00000000"})),
            Reason::NoConnection,
            ErrorCode::NotFound,
            vec![("id", "c_00000000")],
        ),
        (
            manage::connection_level(&main.remote, &json!({"id": member, "level": "full"})),
            Reason::MemberHasNoLevel,
            ErrorCode::InvalidInput,
            vec![],
        ),
        (
            main.approve_join(&Bench::digits(&second.number)),
            Reason::HostJoined,
            ErrorCode::InvalidInput,
            vec![("host", "mb")],
        ),
        (
            main.approve_with(&Bench::digits(&second.number), json!({})),
            Reason::JoinNotConfirmed,
            ErrorCode::InvalidInput,
            vec![("number", second.number.as_str()), ("host", "mb")],
        ),
        (
            main.approve_with(&login, json!({"join": true, "level": "view"})),
            Reason::NotAJoin,
            ErrorCode::InvalidInput,
            vec![("number", login_shown.as_str())],
        ),
    ];
    let mut met = Vec::new();
    for (answer, reason, code, values) in refusals {
        let error = answer.unwrap_err();
        assert_eq!((Reason::of(&error), error.code), (Some(reason), code), "{error:?}");
        // The reason, the values its sentence names, and nothing else.
        let mut fields: Vec<&str> = error.extra.keys().map(String::as_str).collect();
        let mut wanted: Vec<&str> = values.iter().map(|(key, _)| *key).chain([manage::REASON]).collect();
        fields.sort_unstable();
        wanted.sort_unstable();
        assert_eq!(fields, wanted, "{error:?}");
        for (key, value) in values {
            assert_eq!(error.extra[key], json!(value), "{error:?}");
            assert!(error.message.contains(value), "the sentence names it too: {error:?}");
        }
        met.push(reason);
    }
    met.dedup();
    assert_eq!(met, Reason::ALL, "every reason is met here");
}

#[tokio::test(start_paused = true)]
async fn revoking_a_joined_computer_tells_the_hub_at_once_and_only_its_owed_answer_still_gets_in() {
    use super::link::{answer, is_member_key};
    use tenawa_core::ErrorCode;
    use tenawa_link::{Entrance as _, Hub, Packet, Timing};
    let bench = bench("revoke-member", "");
    let remote = &bench.remote;
    let hub = Hub::new(remote.dispatcher().context().this_computer().clone(), Timing::default());
    remote.set_link(hub.clone());
    let new = tenawa_store::NewConnection::Member { host: "mb".to_string() };
    let (connection, key) = remote.store().create_connection(new, remote.now()).unwrap();
    let say = |kind: &str| Packet { key: Some(key.clone()), body: json!({"kind": kind}) };
    assert_eq!(hub.receive(say("hello")).await["ok"], true);
    // One call is handed to it.
    let asked = tokio::spawn({
        let hub = hub.clone();
        async move { hub.mark_on("mb", "t1", true).await }
    });
    tokio::time::sleep(Duration::from_millis(10)).await;
    let handed = hub.receive(say("wait")).await;
    let order = handed["reply"]["orders"][0]["id"].as_u64().unwrap();
    assert!(is_member_key(remote, key.expose()));

    // Revoked through the operation of the inside channel. Nothing else
    // runs here: no round of the hub will find it out.
    let revoked = manage::connection_revoke(remote, &json!({"id": connection.id})).unwrap();
    assert_eq!(revoked["revoked"], true);
    assert!(hub.status().is_empty());
    let started = tokio::time::Instant::now();
    let error = hub.mark_on("mb", "t2", true).await.unwrap_err();
    assert_eq!(error.code, ErrorCode::HostUnknown, "{}", error.message);
    assert_eq!(started.elapsed(), Duration::ZERO, "at once, not when a wait for it ran out");
    let (status, refusal) = answer(remote, Some(key.expose()), br#"{"kind":"wait"}"#).await;
    assert_eq!((status, &refusal["error"]["error"]), (401, &json!("unauthorized")), "{refusal}");

    // The answer it still owes passes the door and reaches whoever waits.
    assert!(is_member_key(remote, key.expose()), "the door lets the owed answer in");
    let owed = json!({"kind": "answer", "order": order, "answer": {"ok": {"hidden": true}}}).to_string();
    let (status, taken) = answer(remote, Some(key.expose()), owed.as_bytes()).await;
    assert_eq!((status, &taken["ok"]), (200, &json!(true)), "{taken}");
    assert_eq!(asked.await.unwrap().unwrap(), json!({"hidden": true}));
    // After it, the key is nobody's.
    assert!(!is_member_key(remote, key.expose()));
    let (status, _) = answer(remote, Some(key.expose()), owed.as_bytes()).await;
    assert_eq!(status, 401);
}

#[test]
fn revoking_a_joined_computer_drops_the_key_that_still_waits_to_be_collected() {
    for collected_before in [false, true] {
        let bench = bench(if collected_before { "revoke-key-collected" } else { "revoke-key" }, "");
        let ticket = bench.desk().ask("mb").unwrap();
        let number = Bench::digits(&ticket.number);
        let done = bench.approve_join(&number).unwrap();
        let id = done["connection"]["id"].as_str().unwrap().to_string();
        if collected_before {
            assert!(matches!(bench.desk().collect(&ticket.ticket).unwrap(), JoinAnswer::Approved { .. }));
        }
        assert!(bench.remote.approvals().holds_a_join_key());

        // Revoked within the time in which the key may be collected.
        manage::connection_revoke(&bench.remote, &json!({"id": id})).unwrap();
        assert!(!bench.remote.approvals().holds_a_join_key(), "the key is dropped with the connection");
        assert_eq!(bench.desk().collect(&ticket.ticket).unwrap(), JoinAnswer::Gone);
        assert!(bench.connections().is_empty());
        // The request stays what it was: handled.
        let again = manage::approve(&bench.remote, &json!({"number": number, "preview": true})).unwrap();
        assert_eq!(again["status"], "already_handled", "{again}");
        // And a sweep after the time for collecting removes nothing a second time.
        bench.pass(COLLECT_S as u64 + 1);
        bench.remote.sweep();
        assert!(!bench.log().contains("never collected its key"), "{}", bench.log());
        let later = manage::approve(&bench.remote, &json!({"number": number, "preview": true})).unwrap();
        assert_eq!(later["status"], "already_handled", "remembered as handled for its while: {later}");
    }
}

#[tokio::test(start_paused = true)]
async fn the_time_the_entrance_is_closed_to_start_over_is_not_counted_against_joined_computers() {
    use super::http::{CHECK_EVERY, run};
    use crate::job::ShutdownTrigger;
    use tenawa_link::{Entrance as _, Hub, Packet, Timing};
    let listening_on_any_port = "[remote]\nenabled = true\nport = 0\n";
    let bench = bench("presence", listening_on_any_port);
    let remote = bench.remote.clone();
    let settings_file = remote.store().config_dir().join(SETTINGS_FILE);
    let grace = Timing::default().grace;
    let hub = Hub::new(remote.dispatcher().context().this_computer().clone(), Timing::default());
    remote.set_link(hub.clone());
    let new = tenawa_store::NewConnection::Member { host: "mb".to_string() };
    let (_, key) = remote.store().create_connection(new, remote.now()).unwrap();
    // The joined computer says hello: it is there, for the grace.
    let hello = || {
        let (hub, key) = (hub.clone(), key.clone());
        async move {
            let said = hub.receive(Packet { key: Some(key), body: json!({"kind": "hello"}) }).await;
            assert_eq!(said["ok"], true);
            assert!(hub.is_connected("mb"));
        }
    };
    /// Run the entrance as one service does; `wait_for` it to listen.
    async fn entrance(
        remote: &Arc<Remote>,
        wait_for: bool,
    ) -> (ShutdownTrigger, tokio::task::JoinHandle<()>) {
        remote.set_bound(None);
        let (trigger, shutdown) = Shutdown::new();
        let running = tokio::spawn(run(remote.clone(), shutdown));
        // Bounded: an entrance that does not listen within five seconds is a failure.
        let mut tries = 0;
        while wait_for && remote.bound().is_none() {
            assert!(tries < 500, "the entrance did not listen within five seconds");
            tries += 1;
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        (trigger, running)
    }

    // The service puts itself together anew: the entrance closes, and for
    // however long that takes the joined computer is what it was.
    let (trigger, running) = entrance(&remote, true).await;
    hello().await;
    trigger.raise_to_start_over();
    running.await.unwrap();
    assert!(remote.bound().is_none());
    tokio::time::sleep(grace * 5).await;
    assert!(hub.is_connected("mb"), "the closed entrance is not counted against it");
    // The entrance of the service as it is put together next listens: the
    // grace starts then, and runs out when the computer does not come.
    let (trigger, running) = entrance(&remote, true).await;
    assert!(hub.is_connected("mb"));
    tokio::time::sleep(grace + Duration::from_secs(1)).await;
    assert!(!hub.is_connected("mb"));

    // Closed by the settings: nothing is held back, it is counted at once.
    hello().await;
    std::fs::write(&settings_file, "[remote]\nenabled = false\n").unwrap();
    tokio::time::sleep(CHECK_EVERY + grace + Duration::from_secs(1)).await;
    assert!(remote.bound().is_none(), "the entrance closed");
    assert!(!hub.is_connected("mb"));
    trigger.raise();
    running.await.unwrap();

    // An entrance that cannot listen where it should (the port is taken).
    let taken = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap();
    let port = taken.local_addr().unwrap().port();
    std::fs::write(&settings_file, format!("[remote]\nenabled = true\nport = {port}\n")).unwrap();
    hello().await;
    remote.entrance_closed();
    let (trigger, running) = entrance(&remote, false).await;
    tokio::time::sleep(grace + Duration::from_secs(1)).await;
    assert!(remote.bound().is_none());
    assert!(!hub.is_connected("mb"), "it is counted again although nothing listens");
    trigger.raise();
    running.await.unwrap();
}

// ---- the stream of a transfer on the line --------------------------------------------

mod stream {
    use super::*;
    use tenawa_core::ErrorCode;
    use tenawa_link::{Entrance as _, Hub, MAX_STREAM_BYTES, Packet, Timing};
    use tenawa_store::Secret;
    use tokio::io::{AsyncBufReadExt, BufReader};

    /// A main computer with a hub, and one joined computer `mb` that said the word.
    struct Line {
        bench: Bench,
        hub: Hub,
        key: Secret,
        connection: String,
    }

    async fn says(hub: &Hub, key: &Secret, body: Value) {
        let answer = hub.receive(Packet { key: Some(key.clone()), body }).await;
        assert_eq!(answer["ok"], true, "{answer}");
    }

    /// A joined computer `host` of the hub of `bench`: it said hello, and then the word.
    /// With `keeps`, it goes on asking, as a joined computer does (and so takes what is
    /// ordered of it, and is there for as long as the test lasts).
    async fn joined(bench: &Bench, hub: &Hub, host: &str, keeps: bool) -> (Secret, String) {
        let new = tenawa_store::NewConnection::Member { host: host.to_string() };
        let (connection, key) = bench.remote.store().create_connection(new, bench.remote.now()).unwrap();
        says(hub, &key, json!({"kind": "hello"})).await;
        if keeps {
            let (hub, key) = (hub.clone(), key.clone());
            tokio::spawn(async move {
                loop {
                    let wait = json!({"kind": "wait", "can": ["files1"]});
                    hub.receive(Packet { key: Some(key.clone()), body: wait }).await;
                }
            });
            tokio::time::sleep(Duration::from_millis(10)).await;
        } else {
            says(hub, &key, json!({"kind": "wait", "can": ["files1"]})).await;
        }
        (key, connection.id)
    }

    async fn line(name: &str) -> Line {
        let bench = bench(name, "");
        let hub = Hub::new(bench.remote.dispatcher().context().this_computer().clone(), Timing::default());
        bench.remote.set_link(hub.clone());
        let (key, connection) = joined(&bench, &hub, "mb", true).await;
        Line { bench, hub, key, connection }
    }

    /// The request of a stream: its head, with a body of `declared` bytes still to come.
    fn head(key: Option<&str>, transfer: Option<&str>, declared: usize) -> String {
        let mut head =
            format!("POST /link/file HTTP/1.1\r\nHost: 127.0.0.1:4100\r\nContent-Length: {declared}\r\n");
        if let Some(key) = key {
            head.push_str(&format!("Authorization: Bearer {key}\r\n"));
        }
        if let Some(transfer) = transfer {
            head.push_str(&format!("x-tenawa-transfer: {transfer}\r\n"));
        }
        head.push_str("\r\n");
        head
    }

    /// What the entrance answers to a request whose body is never sent.
    async fn answer_to_the_head_alone(bench: &Bench, key: Option<&str>, transfer: Option<&str>) -> String {
        let (mut client, _serving) = connect(bench);
        client.write_all(head(key, transfer, 5_000_000).as_bytes()).await.unwrap();
        until_hung_up(&mut client).await
    }

    fn status_of(answer: &str) -> &str {
        answer.lines().next().unwrap_or_default()
    }

    #[tokio::test(start_paused = true)]
    async fn a_stream_settles_who_sends_it_before_a_byte_of_its_body_is_read_and_a_removed_computers_key_is_no_key()
     {
        let line = line("stream-key").await;
        let download = line.hub.open_download("mb", 3, Duration::from_secs(60)).unwrap();
        let transfer = download.number();
        let a_connection = {
            let new =
                tenawa_store::NewConnection::Key { name: "bot".to_string(), level: tenawa_core::Level::Full };
            line.bench.remote.store().create_connection(new, line.bench.remote.now()).unwrap().1
        };

        // A computer that was removed while an answer was still owed by it: the door of the
        // line lets that one answer in, and nothing else.
        let owing = {
            let (key, connection) = joined(&line.bench, &line.hub, "air", false).await;
            let asked = tokio::spawn({
                let hub = line.hub.clone();
                async move { hub.mark_on("air", "t1", true).await }
            });
            tokio::time::sleep(Duration::from_millis(10)).await;
            let handed = line
                .hub
                .receive(Packet { key: Some(key.clone()), body: json!({"kind": "wait", "can": ["files1"]}) })
                .await;
            assert_eq!(handed["reply"]["orders"].as_array().map(Vec::len), Some(1));
            manage::connection_revoke(&line.bench.remote, &json!({"id": connection})).unwrap();
            assert!(
                super::super::link::is_member_key(&line.bench.remote, key.expose()),
                "the control: it is let in"
            );
            (key, asked)
        };

        // None of them gets anything, and none is answered after the body (which never comes) was waited for.
        for (key, what) in [
            (None, "no key"),
            (Some("tnw_0000".to_string()), "a key nobody has"),
            (Some(a_connection.expose().to_string()), "a key of an outside connection"),
            (Some(owing.0.expose().to_string()), "the key of a computer that was removed but owes an answer"),
        ] {
            // With the transfer named and without: who sends it is settled first.
            for named in [Some(transfer), None] {
                let answer = answer_to_the_head_alone(&line.bench, key.as_deref(), named).await;
                assert_eq!(
                    status_of(&answer),
                    "HTTP/1.1 401 Unauthorized",
                    "{what}, named {named:?}: {answer}"
                );
            }
        }
        // The transfer is still there, whole, for the computer it was ordered on.
        let mut reader = {
            let (mut client, _serving) = connect(&line.bench);
            client.write_all(head(Some(line.key.expose()), Some(transfer), 3).as_bytes()).await.unwrap();
            client.write_all(b"abc").await.unwrap();
            let answer = until_hung_up(&mut client).await;
            assert_eq!(status_of(&answer), "HTTP/1.1 200 OK", "{answer}");
            download.reader(Duration::from_secs(1)).await.unwrap()
        };
        let mut got = Vec::new();
        reader.read_to_end(&mut got).await.unwrap();
        assert_eq!(got, b"abc");
        owing.1.abort();
        let _ = line.connection;
    }

    #[tokio::test(start_paused = true)]
    async fn a_stream_for_a_transfer_that_is_not_there_for_this_computer_is_refused_before_its_body_is_read()
    {
        let line = line("stream-transfer").await;
        let download = line.hub.open_download("mb", 3, Duration::from_secs(60)).unwrap();
        let number = download.number().to_string();
        let key = line.key.expose().to_string();
        let refused = |answer: String, what: &str| {
            assert_eq!(status_of(&answer), "HTTP/1.1 404 Not Found", "{what}: {answer}");
        };
        // Unknown, and no transfer named at all (a request without one).
        let unknown =
            answer_to_the_head_alone(&line.bench, Some(&key), Some("0000000000000000000000000000ffff")).await;
        refused(unknown, "unknown");
        let nameless = answer_to_the_head_alone(&line.bench, Some(&key), None).await;
        assert_eq!(status_of(&nameless), "HTTP/1.1 400 Bad Request", "{nameless}");
        // One stream per transfer: the first is taken, the second is refused.
        let (mut first, _serving) = connect(&line.bench);
        first.write_all(head(Some(&key), Some(&number), 3).as_bytes()).await.unwrap();
        first.write_all(b"abc").await.unwrap();
        assert_eq!(status_of(&until_hung_up(&mut first).await), "HTTP/1.1 200 OK");
        refused(answer_to_the_head_alone(&line.bench, Some(&key), Some(&number)).await, "taken already");
        // Ended: its opener let go.
        let ended = line.hub.open_download("mb", 3, Duration::from_secs(60)).unwrap();
        let ended_number = ended.number().to_string();
        drop(ended);
        refused(answer_to_the_head_alone(&line.bench, Some(&key), Some(&ended_number)).await, "ended");
    }

    /// The body of a chunked answer, read to its end.
    async fn chunked_body(client: &mut DuplexStream) -> (String, Vec<u8>) {
        let mut reader = BufReader::new(client);
        let mut head = String::new();
        loop {
            let mut line = String::new();
            reader.read_line(&mut line).await.unwrap();
            if line == "\r\n" {
                break;
            }
            head.push_str(&line);
        }
        let mut body = Vec::new();
        loop {
            let mut size = String::new();
            reader.read_line(&mut size).await.unwrap();
            let size = usize::from_str_radix(size.trim(), 16).unwrap();
            let mut chunk = vec![0; size + 2];
            reader.read_exact(&mut chunk).await.unwrap();
            if size == 0 {
                return (head, body);
            }
            body.extend_from_slice(&chunk[..size]);
        }
    }

    #[tokio::test(start_paused = true)]
    async fn a_file_goes_through_the_route_in_both_directions_with_equal_bytes() {
        let line = line("stream-both").await;
        let file: Vec<u8> = (0..300_000u32).map(|n| (n % 251) as u8).collect();
        let key = line.key.expose().to_string();

        // Down for the person (the joined computer sends): the body of the request is the file.
        let download = line.hub.open_download("mb", file.len() as u64, Duration::from_secs(60)).unwrap();
        let number = download.number().to_string();
        let reading = tokio::spawn(async move {
            let mut reader = download.reader(Duration::from_secs(5)).await.unwrap();
            let mut got = Vec::new();
            reader.read_to_end(&mut got).await.unwrap();
            got
        });
        let (mut client, _serving) = connect(&line.bench);
        let request = head(Some(&key), Some(&number), file.len());
        client.write_all(request.as_bytes()).await.unwrap();
        client.write_all(&file).await.unwrap();
        let answer = until_hung_up(&mut client).await;
        assert_eq!(status_of(&answer), "HTTP/1.1 200 OK", "{answer}");
        assert!(reading.await.unwrap() == file, "the bytes are equal");

        // Up for the joined computer: the body of the answer is the file.
        struct Yes;
        impl tenawa_link::EndAsker for Yes {
            fn ended(&self, _bytes: u64) -> tenawa_tools::BoxFuture<'_, bool> {
                Box::pin(async { true })
            }
        }
        let upload = Arc::new(line.hub.open_upload("mb", Duration::from_secs(60), Arc::new(Yes)).unwrap());
        let number = upload.number().to_string();
        let sent = file.clone();
        let writing = tokio::spawn({
            let upload = upload.clone();
            async move {
                let mut sink = upload.writer(Duration::from_secs(5)).await.unwrap();
                sink.write_all(&sent).await.unwrap();
            }
        });
        let (mut client, _serving) = connect(&line.bench);
        client.write_all(head(Some(&key), Some(&number), 0).as_bytes()).await.unwrap();
        let (answer_head, body) = chunked_body(&mut client).await;
        assert_eq!(status_of(&answer_head), "HTTP/1.1 200 OK", "{answer_head}");
        assert!(body == file, "the bytes are equal ({} of {})", body.len(), file.len());
        writing.await.unwrap();
        drop(upload);
    }

    #[tokio::test(start_paused = true)]
    async fn the_route_bounds_a_stream_by_the_size_and_the_time_of_its_transfer() {
        let line = line("stream-bounds").await;
        let key = line.key.expose().to_string();

        // More than declared: refused, and the reader of the transfer is told.
        let download = line.hub.open_download("mb", 4, Duration::from_secs(60)).unwrap();
        let number = download.number().to_string();
        let (mut client, _serving) = connect(&line.bench);
        client.write_all(head(Some(&key), Some(&number), 6).as_bytes()).await.unwrap();
        client.write_all(b"abcdef").await.unwrap();
        let answer = until_hung_up(&mut client).await;
        assert_eq!(status_of(&answer), "HTTP/1.1 413 Payload Too Large", "{answer}");
        let mut reader = download.reader(Duration::from_secs(1)).await.unwrap();
        let mut got = Vec::new();
        let read = reader.read_to_end(&mut got).await;
        assert!(read.is_err(), "the reader is told that it broke: {read:?} after {got:?}");

        // Not bound by the time a short message may take: a stream that is slow goes on for as
        // long as its transfer has, and no longer.
        assert!(Duration::from_secs(60) > BODY_TIME);
        let download = line.hub.open_download("mb", 100, Duration::from_secs(60)).unwrap();
        let number = download.number().to_string();
        let (mut client, _serving) = connect(&line.bench);
        let begun = tokio::time::Instant::now();
        client.write_all(head(Some(&key), Some(&number), 100).as_bytes()).await.unwrap();
        client.write_all(b"0123456789").await.unwrap();
        tokio::time::sleep(BODY_TIME + Duration::from_secs(5)).await;
        client.write_all(b"0123456789").await.unwrap();
        let answer = until_hung_up(&mut client).await;
        assert_eq!(status_of(&answer), "HTTP/1.1 408 Request Timeout", "{answer}");
        assert_eq!(begun.elapsed(), Duration::from_secs(60), "at the time of the transfer, not at BODY_TIME");
        // Whoever reads the transfer is told that it broke.
        let mut reader = download.reader(Duration::from_secs(1)).await.unwrap();
        let mut got = Vec::new();
        assert!(reader.read_to_end(&mut got).await.is_err(), "after {got:?}");

        // A file that goes down ends when the time of its transfer does.
        struct No;
        impl tenawa_link::EndAsker for No {
            fn ended(&self, _bytes: u64) -> tenawa_tools::BoxFuture<'_, bool> {
                Box::pin(async { false })
            }
        }
        let upload = line.hub.open_upload("mb", Duration::from_secs(30), Arc::new(No)).unwrap();
        let number = upload.number().to_string();
        let (mut client, _serving) = connect(&line.bench);
        let begun = tokio::time::Instant::now();
        client.write_all(head(Some(&key), Some(&number), 0).as_bytes()).await.unwrap();
        let mut sink = upload.writer(Duration::from_secs(5)).await.unwrap();
        sink.send(bytes::Bytes::from_static(b"0123456789")).await.unwrap();
        let (_, body) = chunked_body(&mut client).await;
        assert_eq!(body, b"0123456789", "what was put in, and then nothing");
        assert_eq!(begun.elapsed(), Duration::from_secs(30), "it ended with its transfer");
        drop(sink);
    }

    #[tokio::test(start_paused = true)]
    async fn a_request_that_breaks_on_its_way_tells_whoever_reads_the_transfer_and_a_stream_takes_nothing_but_a_post()
     {
        let line = line("stream-breaks").await;
        let key = line.key.expose().to_string();
        let download = line.hub.open_download("mb", 100, Duration::from_secs(60)).unwrap();
        let number = download.number().to_string();
        let (mut client, serving) = connect(&line.bench);
        client.write_all(head(Some(&key), Some(&number), 100).as_bytes()).await.unwrap();
        client.write_all(b"0123456789").await.unwrap();
        // The connection goes away with ninety bytes still to come.
        let mut reader = download.reader(Duration::from_secs(1)).await.unwrap();
        drop(client);
        serving.await.unwrap();
        let mut got = Vec::new();
        assert!(reader.read_to_end(&mut got).await.is_err(), "after {got:?}");

        // Only a `POST`, and it says so.
        let (mut client, _serving) = connect(&line.bench);
        client
            .write_all(b"GET /link/file HTTP/1.1\r\nHost: 127.0.0.1:4100\r\nConnection: close\r\n\r\n")
            .await
            .unwrap();
        let answer = until_hung_up(&mut client).await;
        assert_eq!(status_of(&answer), "HTTP/1.1 405 Method Not Allowed", "{answer}");
        assert!(answer.to_ascii_lowercase().contains("allow: post"), "{answer}");
    }

    #[tokio::test(start_paused = true)]
    async fn a_stream_whose_reader_does_not_read_is_let_go_of_at_the_time_of_its_transfer() {
        let line = line("stream-backpressure").await;
        let key = line.key.expose().to_string();
        // The opener holds the transfer and its stream and reads nothing; more frames come than the
        // stream holds in flight.
        let download = line.hub.open_download("mb", 1 << 20, Duration::from_secs(60)).unwrap();
        let number = download.number().to_string();
        let (mut client, serving) = connect(&line.bench);
        let begun = tokio::time::Instant::now();
        let request = format!(
            "POST /link/file HTTP/1.1\r\nHost: 127.0.0.1:4100\r\nAuthorization: Bearer {key}\r\nx-tenawa-transfer: {number}\r\nTransfer-Encoding: chunked\r\n\r\n"
        );
        client.write_all(request.as_bytes()).await.unwrap();
        for _ in 0..24 {
            client.write_all(b"5\r\nabcde\r\n").await.unwrap();
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        let answer = until_hung_up(&mut client).await;
        assert_eq!(status_of(&answer), "HTTP/1.1 408 Request Timeout", "{answer}");
        assert_eq!(begun.elapsed(), Duration::from_secs(60), "at the time of the transfer");
        assert!(
            tokio::time::timeout(Duration::from_secs(5), serving).await.is_ok(),
            "the connection was let go of"
        );
        // And whoever reads the transfer now is told that the route gave up: the pieces that were in the
        // stream (the stream was full, so there was no room for an error piece), then the error the route
        // gave (timed out), then nothing.
        let mut reader = download.reader(Duration::from_secs(1)).await.unwrap();
        let mut got = Vec::new();
        let told = reader.read_to_end(&mut got).await.unwrap_err();
        assert_eq!(told.kind(), std::io::ErrorKind::TimedOut, "the route's own error");
        assert!(
            !got.is_empty() && got.len() % 5 == 0,
            "the pieces that were in the stream first: {}",
            got.len()
        );
        let mut after = Vec::new();
        assert_eq!(reader.read_to_end(&mut after).await.unwrap(), 0, "and nothing after it");
        drop(download);
    }

    #[test]
    fn the_largest_stream_is_the_largest_file() {
        assert_eq!(MAX_STREAM_BYTES, super::super::limits::MAX_FILE_BYTES);
    }

    #[tokio::test]
    async fn a_computer_without_a_hub_takes_no_stream() {
        let bench = bench("stream-no-hub", "");
        let answer = answer_to_the_head_alone(&bench, Some("tnw_0000"), Some("00")).await;
        assert_eq!(status_of(&answer), "HTTP/1.1 404 Not Found", "{answer}");
        let _ = ErrorCode::NotFound;
    }
}
