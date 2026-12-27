#![cfg(unix)]
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
//! What anyone can do at the remote entrance without a token is bounded:
//! request sizes, registered apps, waiting requests, token requests,
//! connections. A flood grows neither memory nor files without limit and
//! does not take the person's own request away.

mod common;
mod remote_support;

use common::{Service, cli, cli_json, write_settings};
use remote_support::{
    Answer, App, Http, Looked, Mcp, OUTSIDE, entrance, outside_settings, parse, query_value,
};
use serde_json::{Value, json};
use std::io::{Read, Write};
use std::net::TcpStream;
use std::time::Duration;
use tenawa::remote::limits::{REGISTRATIONS_PER_HOUR, REPEAT_REGISTRATIONS_PER_HOUR};
use tenawa_testkit::EngineSpace;

/// Fields of a request that a test changes or adds.
type Changed<'a> = &'a [(&'a str, &'a str)];

fn outside_service(more_settings: &str) -> (EngineSpace, Service, Http) {
    let space = EngineSpace::start().unwrap();
    write_settings(&space, &outside_settings(more_settings));
    let service = Service::start(&space);
    let http = Http::through_tunnel(entrance(&space));
    (space, service, http)
}

fn registered_apps(space: &EngineSpace) -> Vec<Value> {
    let text = remote_support::read(&space.data_dir().join("login-clients.json"));
    if text.is_empty() {
        return Vec::new();
    }
    serde_json::from_str::<Value>(&text).unwrap()["clients"].as_array().unwrap().clone()
}

fn registration(name: &str, redirects: Value) -> Value {
    json!({"client_name": name, "redirect_uris": redirects})
}

/// Register under this name with these addresses to return to. The answer,
/// whatever it is.
fn register(http: &Http, name: &str, back: &[&str]) -> Answer {
    http.post_json("/oauth/register", &registration(name, json!(back)))
}

/// As many apps as may be new here in an hour: those of `own`, then others,
/// each under a name and with an address of its own. After them the hour of
/// the new apps is used up. The answers to `own`.
fn new_apps_of_an_hour(http: &Http, own: &[Value]) -> Vec<Answer> {
    let taken: Vec<Answer> = own.iter().map(|body| http.post_json("/oauth/register", body)).collect();
    for answer in &taken {
        assert_eq!(answer.status, 201, "{}", answer.text());
    }
    for index in own.len()..usize::try_from(REGISTRATIONS_PER_HOUR).unwrap() {
        let other = register(http, &format!("App {index}"), &[&format!("https://app-{index}.example/back")]);
        assert_eq!(other.status, 201, "{index}: {}", other.text());
    }
    taken
}

/// What an answer tells an app about its registration, without the two
/// fields that are every registration's own.
fn told(answer: &Answer) -> Value {
    let mut told = answer.json();
    let fields = told.as_object_mut().unwrap();
    assert!(fields.remove("client_id").is_some_and(|id| id.is_string()), "{}", answer.text());
    assert!(fields.remove("client_id_issued_at").is_some_and(|at| at.is_i64()), "{}", answer.text());
    told
}

/// The names of the headers of an answer, in the order they came.
fn header_names(answer: &Answer) -> Vec<String> {
    answer.headers.iter().map(|(name, _)| name.to_ascii_lowercase()).collect()
}

/// How long a refused registration is told to wait, in seconds.
fn wait_of(refused: &Answer) -> u64 {
    assert_eq!(refused.status, 429, "{}", refused.text());
    let wait: u64 = refused.header("retry-after").unwrap().parse().unwrap();
    assert!((1..=3600).contains(&wait), "{wait}");
    wait
}

#[test]
fn requests_that_are_too_large_are_refused() {
    let (space, _service, http) = outside_service("");

    // An app registration of more than 16 KiB.
    let big_name = "n".repeat(17 * 1024);
    let refused =
        http.post_json("/oauth/register", &registration(&big_name, json!(["https://a.example/back"])));
    assert_eq!(refused.status, 413, "{}", refused.text());
    assert!(registered_apps(&space).is_empty());
    // Just below the bound it is read (and the long name is cut).
    let fits = http.post_json(
        "/oauth/register",
        &registration(&"n".repeat(15 * 1024), json!(["https://a.example/back"])),
    );
    assert_eq!(fits.status, 201, "{}", fits.text());
    assert_eq!(fits.json()["client_name"].as_str().unwrap().chars().count(), 64);

    // A token request of more than 8 KiB.
    let refused = http.post_form(
        "/oauth/token",
        &[("grant_type", "refresh_token"), ("refresh_token", &"r".repeat(9 * 1024))],
    );
    assert_eq!(refused.status, 413, "{}", refused.text());

    // A request line and headers of more than 16 KiB.
    let long = "h".repeat(17 * 1024);
    let refused = http.request("GET", "/.well-known/oauth-protected-resource", &[("X-Padding", &long)], b"");
    assert_eq!(refused.status, 431, "{}", refused.text());
    let refused = http.get(&format!("/oauth/authorize?state={long}"));
    assert!(matches!(refused.status, 414 | 431), "{} {}", refused.status, refused.text());

    // An MCP request of more than 1 MiB: refused for a valid key, and not
    // even read without one.
    let (_, answer) = cli_json(&space, &["keys", "new", "--name", "bot", "--level", "view", "--json"]);
    let key = answer["key"].as_str().unwrap().to_string();
    let huge = json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call",
        "params": {"name": "overview", "arguments": {"scope": "x".repeat(1024 * 1024 + 1)}}})
    .to_string();
    let bearer = format!("Bearer {key}");
    let headers = [
        ("Content-Type", "application/json"),
        ("Accept", "application/json, text/event-stream"),
        ("Authorization", bearer.as_str()),
    ];
    assert_eq!(http.request("POST", "/", &headers, huge.as_bytes()).status, 413);
    assert_eq!(http.request("POST", "/", &headers[..2], huge.as_bytes()).status, 401);
    // The key still works for a request of a usual size.
    assert!(Mcp::new(&http, &key).tools().contains(&"overview".to_string()));
}

#[test]
fn only_what_can_be_a_registration_is_kept_and_only_so_many_an_hour() {
    let (space, _service, http) = outside_service("");

    // What is no registration is refused and costs nothing of the bound.
    let nine: Vec<String> = (0..9).map(|index| format!("https://a.example/back{index}")).collect();
    let bad: [(&str, Value); 14] = [
        ("no addresses", json!({"client_name": "x"})),
        ("an empty list", registration("x", json!([]))),
        ("too many addresses", registration("x", json!(nine))),
        ("not a list", registration("x", json!("https://a.example/back"))),
        ("not text", registration("x", json!([7]))),
        ("plain http elsewhere", registration("x", json!(["http://a.example/back"]))),
        ("a script", registration("x", json!(["javascript:alert(1)"]))),
        ("a data address", registration("x", json!(["data:text/html,<script>alert(1)</script>"]))),
        ("an app scheme", registration("x", json!(["myapp://back"]))),
        ("a fragment", registration("x", json!(["https://a.example/back#x"]))),
        ("a user name", registration("x", json!(["https://user@a.example/back"]))),
        ("a blank", registration("x", json!(["https://a.example/ba ck"]))),
        ("too long", registration("x", json!([format!("https://a.example/{}", "p".repeat(600))]))),
        ("not an object", json!(["https://a.example/back"])),
    ];
    for (what, body) in &bad {
        let refused = http.post_json("/oauth/register", body);
        assert_eq!(refused.status, 400, "{what}: {}", refused.text());
        assert!(refused.json()["client_id"].is_null(), "{what}");
    }
    let not_json = http.request("POST", "/oauth/register", &[], b"client_name=x");
    assert_eq!(not_json.status, 400);
    assert!(registered_apps(&space).is_empty());

    // An app's own computer, a name with control characters, no name.
    let local = http.post_json(
        "/oauth/register",
        &registration(
            "Desk\u{1b}[31m\nApp",
            json!(["http://127.0.0.1:53211/callback", "http://localhost:53211/callback"]),
        ),
    );
    assert_eq!(local.status, 201, "{}", local.text());
    assert_eq!(local.json()["client_name"], "Desk[31m App");
    assert_eq!(local.json()["token_endpoint_auth_method"], "none");
    assert!(local.json()["client_secret"].is_null(), "an app gets no secret");
    let nameless = http.post_json("/oauth/register", &json!({"redirect_uris": ["https://a.example/back"]}));
    assert_eq!(nameless.json()["client_name"], "unnamed app");

    // Ten an hour, and no more. (Each under a name and with an address of
    // its own: what makes two registrations one app is not this test's.)
    for index in 2..10 {
        let taken = http.post_json(
            "/oauth/register",
            &registration(&format!("app {index}"), json!([format!("https://a{index}.example/back")])),
        );
        assert_eq!(taken.status, 201, "{index}: {}", taken.text());
    }
    for _ in 0..5 {
        let refused =
            http.post_json("/oauth/register", &registration("flood", json!(["https://flood.example/back"])));
        assert_eq!(refused.status, 429, "{}", refused.text());
        let wait: u64 = refused.header("retry-after").unwrap().parse().unwrap();
        assert!((1..=3600).contains(&wait), "{wait}");
    }
    let kept = registered_apps(&space);
    assert_eq!(kept.len(), 10, "the flood left nothing behind");
    // What is kept of an app holds no secret of any kind.
    let fields: Vec<&str> = kept[0].as_object().unwrap().keys().map(String::as_str).collect();
    assert_eq!(fields, ["created_at", "id", "name", "redirect_uris"]);
}

/// The connector of a chat app registers anew each time it is added or
/// reconnected. In the real use that showed this it came with the same name
/// and the same address every time. (No test runs a real chat app.)
const CONNECTOR: (&str, &str) = ("Claude", "https://claude.ai/api/mcp/auth_callback");

/// Both directions are in this one test, and no other test tells the two
/// hours apart. Both bounds are 10, so seen through the entrance "an app
/// that registers again is counted as a new app" (`login.rs`) and "it is
/// counted in the hour of the new apps" (`limits.rs`) are one behaviour:
/// one hour of ten for every registration. A test that tells the hours
/// apart fails with either of the two. Were there two such tests (one for
/// each direction, or a unit test in `limits.rs`), each of the two guards
/// would take two tests down.
#[test]
fn an_app_that_registers_again_is_counted_apart_from_the_apps_that_are_new() {
    let (space, service, http) = outside_service("");
    let connector = registration(CONNECTOR.0, json!([CONNECTOR.1]));
    let nameless = json!({"redirect_uris": ["https://nameless.example/back"]});

    // As many apps as may be new in an hour, among them the person's own
    // connector and an app that gave no name. No further new app is taken.
    let firsts = new_apps_of_an_hour(&http, &[connector.clone(), nameless.clone()]);
    let refused = register(&http, "One More", &["https://one-more.example/back"]);
    wait_of(&refused);

    // The apps that are registered already register again, as often as
    // that may be done in an hour. Each time they are told what a new app
    // is told, under an id of its own: never the id they have.
    let with_blanks = registration("  Claude\u{200b}\n", json!([CONNECTOR.1]));
    let agains = [
        (&connector, &firsts[0]),
        // The name is compared as it is kept: cleaned.
        (&with_blanks, &firsts[0]),
        // An app without a name is the nameless app it was.
        (&nameless, &firsts[1]),
    ];
    let id_of = |answer: &Answer| answer.json()["client_id"].as_str().unwrap().to_string();
    let mut ids: Vec<String> = firsts.iter().map(id_of).collect();
    for round in 0..usize::try_from(REPEAT_REGISTRATIONS_PER_HOUR).unwrap() {
        let (body, first) = agains[round % agains.len()];
        let again = http.post_json("/oauth/register", body);
        assert_eq!(again.status, 201, "round {round}: {}", again.text());
        assert_eq!(told(&again), told(first), "round {round}");
        assert_eq!(header_names(&again), header_names(first), "round {round}");
        assert_eq!(again.header("cache-control"), first.header("cache-control"), "round {round}");
        assert!(!ids.contains(&id_of(&again)), "round {round}: it was handed an id that is in use");
        ids.push(id_of(&again));
    }

    // Registering again has an hourly bound of its own. Over it an app is
    // refused in the words and the shape a new app is refused in.
    let over = http.post_json("/oauth/register", &connector);
    wait_of(&over);
    assert_eq!(over.json(), refused.json());
    assert_eq!(header_names(&over), header_names(&refused));
    // Every registration that was taken is an entry of its own.
    let mut kept: Vec<String> =
        registered_apps(&space).iter().map(|app| app["id"].as_str().unwrap().to_string()).collect();
    let (new, again) = (REGISTRATIONS_PER_HOUR, REPEAT_REGISTRATIONS_PER_HOUR);
    assert_eq!(kept.len(), usize::try_from(new + again).unwrap());
    kept.retain(|id| !ids.contains(id));
    assert_eq!(kept.len(), usize::try_from(new).unwrap() - firsts.len(), "an id that was told is not kept");

    // The other way round, in another hour (a service of its own): when the
    // apps that register again have used up their hour, an app that is new
    // is still taken.
    drop(service);
    drop(space);
    let (_space, _service, http) = outside_service("");
    assert_eq!(http.post_json("/oauth/register", &connector).status, 201);
    for round in 0..REPEAT_REGISTRATIONS_PER_HOUR {
        let again = http.post_json("/oauth/register", &connector);
        assert_eq!(again.status, 201, "round {round}: {}", again.text());
    }
    wait_of(&http.post_json("/oauth/register", &connector));
    let newcomer = register(&http, "Newcomer", &["https://newcomer.example/back"]);
    assert_eq!(newcomer.status, 201, "{}", newcomer.text());
}

#[test]
fn a_registration_under_another_name_is_a_new_app() {
    let (_space, _service, http) = outside_service("");
    let back = "https://chat.example/back";
    // The name with its accent as one character.
    new_apps_of_an_hour(&http, &[registration("Caf\u{e9} Chat", json!([back]))]);

    // The hour of the new apps is used up: what is counted as a new app is
    // refused now, and what is counted as that app registering again would
    // be taken.
    let other_names = [
        "Other",
        "Caf\u{e9}",
        "Caf\u{e9} Chat 2",
        // Letters in another case.
        "caf\u{e9} chat",
        "CAF\u{c9} CHAT",
        // The same letters in another Unicode form: the accent as a character of its own.
        "Cafe\u{301} Chat",
    ];
    for name in other_names {
        let refused = register(&http, name, &[back]);
        assert_eq!(refused.status, 429, "`{name}` was taken for the registered app: {}", refused.text());
    }
    let nameless = http.post_json("/oauth/register", &json!({"redirect_uris": [back]}));
    assert_eq!(nameless.status, 429, "no name was taken for the registered app: {}", nameless.text());
}

#[test]
fn a_registration_with_other_return_addresses_is_a_new_app() {
    let (_space, _service, http) = outside_service("");
    let (web, own) = ("https://desk.example/back", "http://127.0.0.1:53211/callback");
    new_apps_of_an_hour(&http, &[registration("Desk", json!([web, own]))]);

    // The hour of the new apps is used up: what is counted as a new app is
    // refused now.
    let other_addresses: [(&str, &[&str]); 5] = [
        ("one of them is another", &[web, "http://127.0.0.1:53212/callback"]),
        ("one more", &[web, own, "http://localhost:53211/callback"]),
        ("one fewer", &[web]),
        ("something added to one", &["https://desk.example/back/", own]),
        ("one in another case", &["https://desk.example/BACK", own]),
    ];
    for (what, back) in other_addresses {
        let refused = register(&http, "Desk", back);
        assert_eq!(refused.status, 429, "{what}: taken for the registered app: {}", refused.text());
    }
}

#[test]
fn neither_the_order_of_the_return_addresses_nor_one_given_twice_makes_another_app() {
    let (_space, _service, http) = outside_service("");
    let (web, own) = ("https://desk.example/back", "http://127.0.0.1:53211/callback");
    let twice = "https://twice.example/back";
    assert_eq!(register(&http, "Desk", &[web, own]).status, 201);
    // An app that gave one address twice when it registered.
    assert_eq!(register(&http, "Twice", &[twice, twice]).status, 201);

    // An app registers again until that is refused. (How often it may, and
    // what it is answered each time, is another test's.)
    for _ in 0..REPEAT_REGISTRATIONS_PER_HOUR {
        register(&http, "Desk", &[web, own]);
    }
    wait_of(&register(&http, "Desk", &[web, own]));

    // Two apps were new in this hour, so a new app would be taken: what is
    // refused now was counted as an app registering again.
    let same_app: [(&str, &str, &[&str]); 3] = [
        ("the other order", "Desk", &[own, web]),
        ("one of them twice", "Desk", &[web, own, web]),
        ("once what was registered twice", "Twice", &[twice]),
    ];
    for (what, name, back) in same_app {
        let refused = register(&http, name, back);
        assert_eq!(refused.status, 429, "{what}: counted as a new app: {}", refused.text());
    }
}

/// Whether a registration is a new app's is read from the file of the
/// registered apps. While that file cannot be read, tenawa does not guess:
/// the registration fails as tenawa's own failure and is counted in neither
/// hour.
#[test]
fn a_registration_fails_and_counts_for_nothing_while_the_registered_apps_cannot_be_read() {
    let (space, _service, http) = outside_service("");
    let file = space.data_dir().join("login-clients.json");
    let desk = registration("Desk", json!(["https://desk.example/back"]));
    assert_eq!(http.post_json("/oauth/register", &desk).status, 201);
    let whole = std::fs::read(&file).unwrap();

    // The file holds a mistake. More registrations than both hours take
    // together, by turns of the app that is registered and of apps that are
    // not: each is answered as a failure of tenawa's own side, none as "too
    // many", and the answer says nothing of the file.
    let mistake = "{ not what tenawa wrote";
    std::fs::write(&file, mistake).unwrap();
    for round in 0..(REGISTRATIONS_PER_HOUR + REPEAT_REGISTRATIONS_PER_HOUR) {
        let stranger =
            registration(&format!("App {round}"), json!([format!("https://app-{round}.example/back")]));
        let failed = http.post_json("/oauth/register", if round % 2 == 0 { &desk } else { &stranger });
        assert_eq!(failed.status, 500, "round {round}: {}", failed.text());
        assert_eq!(failed.json()["error"], "server_error", "round {round}");
        assert!(failed.json()["client_id"].is_null(), "round {round}");
        let said = failed.text();
        assert!(!said.contains("login-clients") && !said.contains(mistake), "round {round}: {said}");
    }
    assert_eq!(std::fs::read_to_string(&file).unwrap(), mistake, "the file is left as it was found");

    // The file is whole again: what failed used up neither hour.
    std::fs::write(&file, &whole).unwrap();
    assert_eq!(http.post_json("/oauth/register", &desk).status, 201, "the app registers again");
    let newcomer = register(&http, "Newcomer", &["https://newcomer.example/back"]);
    assert_eq!(newcomer.status, 201, "an app that is new registers: {}", newcomer.text());
}

#[test]
fn a_flood_of_login_requests_fills_the_list_and_no_further_and_the_persons_request_stays() {
    let (space, _service, http) = outside_service("");
    let mine = App::register(&http, "My App", "https://mine.example/back");
    let (my_page, my_number) = mine.open_page();

    // The person's own app asked twice more before (the page was reloaded):
    // those wait too, and nobody who knows the app's id can push them out.
    let (second_page, _) = mine.open_page();
    let (third_page, _) = mine.open_page();
    for _ in 0..5 {
        assert_eq!(mine.authorize_with(&[]).status, 429);
    }
    for page in [&my_page, &second_page, &third_page] {
        assert!(matches!(mine.look(page), Looked::Waiting(_)), "a waiting request was pushed out");
    }

    // Nine more apps (as many as may register in an hour), each asking as
    // often as it can.
    let (mut refused_as_full, mut refused_over_share) = (0, 0);
    for index in 0..9 {
        let app = App::register(&http, &format!("Flood {index}"), "https://flood.example/back");
        for _ in 0..5 {
            let answer = app.authorize_with(&[]);
            match answer.status {
                303 => {}
                503 => {
                    refused_as_full += 1;
                    assert!(answer.header("retry-after").is_some());
                    assert!(answer.text().contains("Too many requests are waiting"), "{}", answer.text());
                }
                // Over its own share an app is refused; it pushes nothing out.
                429 => {
                    refused_over_share += 1;
                    assert!(answer.text().contains("already has requests waiting"), "{}", answer.text());
                }
                other => panic!("unexpected answer {other}: {}", answer.text()),
            }
        }
    }
    assert!(refused_as_full > 0, "the list never got full");
    assert!(refused_over_share > 0, "no app ever went over its share");
    let (_, pending) = cli_json(&space, &["pending", "--json"]);
    let waiting = pending["requests"].as_array().unwrap();
    assert_eq!(waiting.len(), 24, "the list is bounded");
    // One app holds three at most.
    for index in 0..9 {
        let of_app = waiting.iter().filter(|request| request["app"] == format!("Flood {index}")).count();
        assert!(of_app <= 3, "Flood {index} holds {of_app}");
    }

    // The person's own request was not pushed out: it is still shown, can
    // be found by its number and approved.
    assert!(matches!(mine.look(&my_page), Looked::Waiting(ref number) if *number == my_number));
    assert!(waiting.iter().any(|request| request["number"] == my_number));
    let (code, _, err) = cli(&space, &["approve", &my_number, "--level", "view"]);
    assert_eq!(code, 0, "{err}");
    let code = query_value(&mine.follow(&my_page), "code").unwrap();
    let tokens = mine.exchange(&code);
    assert!(Mcp::new(&http, &tokens.access).tools().contains(&"overview".to_string()));
}

#[test]
fn what_an_authorization_request_must_be() {
    let (space, _service, http) = outside_service("");
    let app = App::register(&http, "Chat App", "https://chat.example/back");
    let waiting = || cli_json(&space, &["pending", "--json"]).1["requests"].as_array().unwrap().len();

    // Who asks and where the answer goes must be certain: otherwise the
    // answer stays on the page and nothing is sent anywhere.
    let stays: [(&str, &[(&str, &str)]); 5] = [
        ("an unknown app", &[("client_id", "app_00000000000000000000000000000000")]),
        ("no app", &[("client_id", "")]),
        ("another address", &[("redirect_uri", "https://evil.example/back")]),
        ("the address with something added", &[("redirect_uri", "https://chat.example/back/")]),
        ("the address in another case", &[("redirect_uri", "https://chat.example/BACK")]),
    ];
    for (what, changed) in stays {
        let answer = app.authorize_with(changed);
        assert_eq!(answer.status, 400, "{what}: {}", answer.text());
        assert_eq!(answer.header("location"), None, "{what}");
        assert!(answer.text().contains("cannot be started"), "{what}: {}", answer.text());
        assert!(!answer.text().contains("evil.example"), "the page repeats nothing of the request");
    }

    // Everything else goes back to the app as an error, and opens nothing.
    let wrong_challenge = "c".repeat(42);
    let back: [(&str, Changed, &str); 7] = [
        ("no PKCE", &[("code_challenge", "")], "invalid_request"),
        ("a challenge of the wrong shape", &[("code_challenge", &wrong_challenge)], "invalid_request"),
        ("the plain method", &[("code_challenge_method", "plain")], "invalid_request"),
        ("no method", &[("code_challenge_method", "")], "invalid_request"),
        ("a token instead of a code", &[("response_type", "token")], "unsupported_response_type"),
        ("another resource", &[("resource", "https://elsewhere.example")], "invalid_target"),
        ("no response type", &[("response_type", "")], "unsupported_response_type"),
    ];
    for (what, changed, error) in back {
        let answer = app.authorize_with(changed);
        assert_eq!(answer.status, 302, "{what}: {}", answer.text());
        let to = answer.header("location").unwrap();
        assert!(to.starts_with("https://chat.example/back?"), "{what}: {to}");
        assert_eq!(query_value(to, "error").as_deref(), Some(error), "{what}");
        assert_eq!(query_value(to, "state").as_deref(), Some(app.state.as_str()), "{what}");
        assert_eq!(query_value(to, "iss").as_deref(), Some(OUTSIDE), "{what}");
        assert_eq!(query_value(to, "code"), None, "{what}");
    }
    assert_eq!(waiting(), 0, "none of them opened a request");

    // The resource may be left out, and the address when only one is registered.
    assert_eq!(app.authorize_with(&[("resource", "")]).status, 303);
    assert_eq!(app.authorize_with(&[("redirect_uri", "")]).status, 303);
    assert_eq!(waiting(), 2);
    // A page nobody knows the ticket of.
    let unknown =
        http.get("/oauth/wait?ticket=0000000000000000000000000000000000000000000000000000000000000000");
    assert_eq!(unknown.status, 410);
    assert_eq!(http.get("/oauth/wait").status, 410);
}

#[test]
fn token_requests_are_bounded_and_a_flood_does_not_lock_another_app_out() {
    let (space, _service, http) = outside_service("");
    let flooding = App::register(&http, "Flood", "https://flood.example/back");
    let real = App::register(&http, "Real App", "https://real.example/back");

    // One registered app: thirty a minute.
    for attempt in 0..30 {
        let refused = flooding.exchange_with("tnw_ac_made_up", &[]);
        assert_eq!(refused.status, 400, "attempt {attempt}: {}", refused.text());
    }
    for _ in 0..3 {
        let slowed = flooding.exchange_with("tnw_ac_made_up", &[]);
        assert_eq!(slowed.status, 429, "{}", slowed.text());
        let wait: u64 = slowed.header("retry-after").unwrap().parse().unwrap();
        assert!((1..=60).contains(&wait), "{wait}");
        assert_eq!(flooding.renew("tnw_rt_made_up").status, 429, "renewals count too");
    }

    // Requests that name no registered app: sixty a minute, all together.
    for attempt in 0..60 {
        let made_up = format!("app_{attempt:032}");
        let refused = flooding.exchange_with("tnw_ac_made_up", &[("client_id", &made_up)]);
        assert_eq!(refused.status, 400, "attempt {attempt}: {}", refused.text());
        assert_eq!(refused.json()["error"], "invalid_client");
    }
    assert_eq!(flooding.exchange_with("tnw_ac_made_up", &[("client_id", "app_nobody")]).status, 429);
    assert_eq!(flooding.exchange_with("tnw_ac_made_up", &[("client_id", "")]).status, 429);

    // Another app is not locked out by any of it: it logs in.
    let (page, number) = real.open_page();
    assert_eq!(cli(&space, &["approve", &number, "--level", "view"]).0, 0);
    let tokens = real.exchange(&query_value(&real.follow(&page), "code").unwrap());
    assert_eq!(real.renew(&tokens.refresh).status, 200);

    // What a token request must be.
    let fresh = App::register(&http, "Fresh", "https://fresh.example/back");
    let wrong_kind =
        fresh.http.post_form("/oauth/token", &[("grant_type", "password"), ("client_id", &fresh.client_id)]);
    assert_eq!(wrong_kind.json()["error"], "unsupported_grant_type");
    let nothing = fresh.http.post_form("/oauth/token", &[("client_id", &fresh.client_id)]);
    assert_eq!(nothing.json()["error"], "unsupported_grant_type");
    let no_code = fresh
        .http
        .post_form("/oauth/token", &[("grant_type", "authorization_code"), ("client_id", &fresh.client_id)]);
    assert_eq!(no_code.json()["error"], "invalid_request");
    let twice = fresh.http.request(
        "POST",
        "/oauth/token",
        &[],
        format!("grant_type=refresh_token&client_id={0}&client_id={0}&refresh_token=x", fresh.client_id)
            .as_bytes(),
    );
    assert_eq!(twice.json()["error"], "invalid_request", "a field given twice");
}

#[test]
fn a_request_for_another_host_or_from_another_sites_page_is_refused() {
    let (_space, _service, http) = outside_service("");
    let metadata = "/.well-known/oauth-protected-resource";
    assert_eq!(http.get(metadata).status, 200);
    assert_eq!(http.request("GET", metadata, &[("Host", "127.0.0.1")], b"").status, 200);
    assert_eq!(http.request("GET", metadata, &[("Host", "localhost:9999")], b"").status, 200);

    // A page of another site that points its name at this computer.
    for host in ["evil.example", "evil.example:80", "tenawa.test.evil.example"] {
        for (method, path) in [
            ("GET", metadata),
            ("POST", "/oauth/register"),
            ("GET", "/oauth/authorize"),
            ("POST", "/oauth/token"),
            ("POST", "/"),
        ] {
            let refused = http.request(method, path, &[("Host", host)], b"{}");
            assert_eq!(refused.status, 403, "{host} {method} {path}: {}", refused.text());
        }
    }
    let no_host = parse(&http.raw(format!("GET {metadata} HTTP/1.0\r\n\r\n").as_bytes())).unwrap();
    assert_eq!(no_host.status, 403);

    // A page of another site that calls the entrance.
    for origin in ["https://evil.example", "null", "http://tenawa.test"] {
        let refused = http.request("POST", "/oauth/register", &[("Origin", origin)], b"{}");
        assert_eq!(refused.status, 403, "{origin}: {}", refused.text());
        assert_eq!(http.request("POST", "/", &[("Origin", origin)], b"{}").status, 403, "{origin}");
    }
    assert_eq!(http.request("GET", metadata, &[("Origin", OUTSIDE)], b"").status, 200, "its own origin");

    // Addresses that are none, and methods an address does not take.
    for path in [
        "/mcp",
        "/oauth",
        "/oauth/token/",
        "/.well-known/openid-configuration",
        "/favicon.ico",
        "/../etc/passwd",
    ] {
        assert_eq!(http.get(path).status, 404, "{path}");
    }
    for (method, path) in [
        ("POST", metadata),
        ("GET", "/oauth/register"),
        ("GET", "/oauth/token"),
        ("POST", "/oauth/authorize"),
        ("DELETE", "/oauth/wait"),
    ] {
        let refused = http.request(method, path, &[], b"");
        assert_eq!(refused.status, 405, "{method} {path}");
        assert!(refused.header("allow").is_some());
    }
}

#[test]
fn an_origin_the_owner_allowed_is_taken() {
    let space = EngineSpace::start().unwrap();
    write_settings(
        &space,
        &format!(
            "[remote]\nport = 0\nallowed_origins = [\"https://chat.example\"]\n\n[outside]\naddress = \"{OUTSIDE}\"\nmade_by = \"manual\"\n"
        ),
    );
    let _service = Service::start(&space);
    let http = Http::through_tunnel(entrance(&space));
    let metadata = "/.well-known/oauth-protected-resource";
    assert_eq!(http.request("GET", metadata, &[("Origin", "https://chat.example")], b"").status, 200);
    assert_eq!(http.request("GET", metadata, &[("Origin", "https://evil.example")], b"").status, 403);
}

#[test]
fn only_so_many_connections_are_served_at_once() {
    let (_space, _service, http) = outside_service("");
    // Sixty-four connections that say nothing take every place there is.
    let idle: Vec<TcpStream> = (0..64).map(|_| TcpStream::connect(http.address).unwrap()).collect();
    // Let the service take them all.
    let request = format!(
        "GET /.well-known/oauth-protected-resource HTTP/1.1\r\nHost: {}\r\nConnection: close\r\n\r\n",
        http.host
    );
    let mut waiting = TcpStream::connect(http.address).unwrap();
    waiting.write_all(request.as_bytes()).unwrap();
    waiting.set_read_timeout(Some(Duration::from_millis(1500))).unwrap();
    let mut answer = Vec::new();
    let mut buffer = [0u8; 4096];
    let early = waiting.read(&mut buffer);
    assert!(
        early.is_err(),
        "the sixty-fifth connection was served while the others held every place: {early:?}"
    );

    // One place becomes free: now it is answered.
    drop(idle);
    waiting.set_read_timeout(Some(remote_support::PATIENCE)).unwrap();
    waiting.read_to_end(&mut answer).unwrap();
    assert_eq!(parse(&answer).unwrap().status, 200, "{}", String::from_utf8_lossy(&answer));
}

#[test]
fn a_connect_is_tried_again_only_while_there_is_no_local_port_and_only_so_long() {
    use std::io::{Error, ErrorKind};
    let tried = |fails: u32, kind: ErrorKind| {
        let mut calls = 0;
        let answer = remote_support::with_a_port(|| {
            calls += 1;
            assert!(calls < 100, "it is tried without end");
            if calls > fails { Ok(()) } else { Err(Error::from(kind)) }
        });
        (answer.map_err(|error| error.kind()), calls)
    };
    assert_eq!(tried(2, ErrorKind::AddrNotAvailable), (Ok(()), 3));
    assert_eq!(tried(1, ErrorKind::ConnectionRefused), (Err(ErrorKind::ConnectionRefused), 1));
    let began = std::time::Instant::now();
    assert_eq!(tried(99, ErrorKind::AddrNotAvailable).0, Err(ErrorKind::AddrNotAvailable));
    let took = began.elapsed();
    assert!(
        took >= std::time::Duration::from_secs(2) && took < std::time::Duration::from_secs(8),
        "{took:?}"
    );
}
