#![cfg(unix)]
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
//! The login of an outside app, with the real program: an HTTP client plays
//! the app (discovery, registration, authorization with PKCE, waiting on
//! the page, tokens), and the commands of the main computer decide.

mod common;
mod remote_support;

use common::{Service, cli, cli_json, eventually, write_settings};
use remote_support::{
    App, Http, Looked, Mcp, OUTSIDE, assert_nowhere, entrance, outside_settings, query_value, settings,
    tenawa_folders, tokens_of,
};
use serde_json::{Value, json};
use std::time::{Duration, Instant};
use tenawa_store::chrono::{DateTime, FixedOffset};
use tenawa_testkit::EngineSpace;

const BACK: &str = "https://chat.example/oauth/back";

/// A space whose service has the outside address configured, and a client
/// that reaches it the way a tunnel would.
fn outside_service(more_settings: &str) -> (EngineSpace, Service, Http) {
    let space = EngineSpace::start().unwrap();
    write_settings(&space, &outside_settings(more_settings));
    let service = Service::start(&space);
    let http = Http::through_tunnel(entrance(&space));
    (space, service, http)
}

fn connections(space: &EngineSpace) -> Vec<Value> {
    let (code, rows) = cli_json(space, &["connections", "--json"]);
    assert_eq!(code, 0);
    rows.as_array().unwrap().clone()
}

#[test]
fn an_app_logs_in_only_after_its_number_was_approved_with_a_level() {
    let (space, service, http) = outside_service("");

    // The app finds out how to log in from the refusal of the MCP address.
    let (resource, login) = App::discover(&http);
    assert_eq!(resource["resource"], OUTSIDE);
    assert_eq!(resource["authorization_servers"], json!([OUTSIDE]));
    assert_eq!(login["issuer"], OUTSIDE);
    assert_eq!(login["authorization_endpoint"], format!("{OUTSIDE}/oauth/authorize"));
    assert_eq!(login["token_endpoint"], format!("{OUTSIDE}/oauth/token"));
    assert_eq!(login["registration_endpoint"], format!("{OUTSIDE}/oauth/register"));
    assert_eq!(login["code_challenge_methods_supported"], json!(["S256"]));
    assert_eq!(login["token_endpoint_auth_methods_supported"], json!(["none"]), "public clients only");
    assert_eq!(login["authorization_response_iss_parameter_supported"], true);

    let app = App::register(&http, "Chat App", BACK);
    assert!(connections(&space).is_empty());

    // The browser page shows a confirmation number and waits. It asks for
    // nothing and approves nothing.
    let (page, number) = app.open_page();
    let shown = http.get(&page).text();
    assert!(shown.contains(&format!("tenawa approve {number}")), "{shown}");
    assert!(shown.contains("Chat App"), "{shown}");
    for forbidden in ["<form", "<input", "<script", "password\""] {
        assert!(!shown.contains(forbidden), "`{forbidden}` in the page:\n{shown}");
    }
    assert!(matches!(app.look(&page), Looked::Waiting(ref still) if *still == number));
    assert!(connections(&space).is_empty(), "looking at the page made no connection");

    // The main computer sees who asks.
    let (code, pending) = cli_json(&space, &["pending", "--json"]);
    assert_eq!(code, 0);
    let request = &pending["requests"][0];
    assert_eq!(request["number"], number);
    assert_eq!(request["kind"], "login");
    assert_eq!(request["app"], "Chat App");
    assert_eq!(request["return_to"], BACK);
    assert_eq!(request["asked_for"], OUTSIDE);
    assert_eq!(request["needs_level"], true);
    let (_, listed, _) = cli(&space, &["pending"]);
    assert!(
        listed.contains(&number) && listed.contains(BACK) && listed.contains("Login request"),
        "{listed}"
    );

    // Approved, with a level.
    let (code, out, err) = cli(&space, &["approve", &number, "--level", "view"]);
    assert_eq!(code, 0, "{err}");
    assert!(out.contains("Login request") && out.contains("Chat App"), "{out}");
    assert!(
        out.contains(BACK) && out.contains(OUTSIDE),
        "the app, where it returns to, what it asked for:\n{out}"
    );
    assert!(out.contains("Approved: connection c_") && out.contains("(view)"), "{out}");
    let rows = connections(&space);
    assert_eq!(rows.len(), 1);
    let fields: Vec<&str> = rows[0].as_object().unwrap().keys().map(String::as_str).collect();
    assert_eq!(fields, ["created_at", "id", "kind", "last_used_at", "level", "name"]);
    assert_eq!(
        (&rows[0]["name"], &rows[0]["kind"], &rows[0]["level"]),
        (&json!("Chat App"), &json!("login"), &json!("view"))
    );
    assert!(rows[0]["last_used_at"].is_null());

    // Only now does the page go back to the app, with a code.
    let back = app.follow(&page);
    assert!(back.starts_with(&format!("{BACK}?")), "{back}");
    assert_eq!(query_value(&back, "state").as_deref(), Some(app.state.as_str()));
    assert_eq!(query_value(&back, "iss").as_deref(), Some(OUTSIDE));
    let code = query_value(&back, "code").unwrap();
    let tokens = app.exchange(&code);
    assert_eq!(tokens.expires_in, 3600);

    // The tokens open the MCP address, at the level that was chosen.
    let mcp = Mcp::new(&http, &tokens.access);
    let tools = mcp.tools();
    assert!(tools.contains(&"overview".to_string()) && !tools.contains(&"say".to_string()), "{tools:?}");
    let (failed, overview) = mcp.call("overview", json!({}));
    assert!(!failed, "{overview}");
    assert!(overview["sessions"].is_array(), "{overview}");

    // The call is in the history under the connection's name.
    let (_, history) = cli_json(&space, &["history", "--limit", "50"]);
    let by_app = history["entries"].as_array().unwrap().iter().any(|line| {
        line["caller_kind"] == "connection" && line["caller"] == "Chat App" && line["tool"] == "overview"
    });
    assert!(by_app, "{history}");
    let used = eventually("the use of the connection to be noted", || {
        connections(&space)[0]["last_used_at"].as_str().map(str::to_string)
    });
    assert!(used.starts_with("20"), "{used}");

    // Nothing secret was written anywhere: not the tokens, the code, the
    // verifier or the page's ticket.
    let ticket = query_value(&page, "ticket").unwrap();
    assert_nowhere(
        &[
            ("the access token", &tokens.access),
            ("the refresh token", &tokens.refresh),
            ("the authorization code", &code),
            ("the page ticket", &format!("ticket_{ticket}")),
        ],
        &tenawa_folders(&space),
        &service.log(),
    );
    let files = remote_support::files_under(&tenawa_folders(&space));
    for path in &files {
        let bytes = std::fs::read(path).unwrap_or_default();
        assert!(
            !remote_support::contains(&bytes, app.verifier.as_bytes()),
            "the verifier is in {}",
            path.display()
        );
        assert!(
            !remote_support::contains(&bytes, app.state.as_bytes()),
            "the state is in {}",
            path.display()
        );
    }
    assert!(
        !service.log().contains(&app.verifier) && !service.log().contains(&app.state),
        "{}",
        service.log()
    );
}

#[test]
fn a_state_of_the_longest_size_goes_through_the_real_entrance_and_comes_back_unchanged() {
    // A `state` of 4096 characters, as long as the entrance takes: it has to pass the limit of the request line and
    // headers of the listener, wait with the request and come back in the address of the page's answer. Two made-up
    // values: one of characters that stand for themselves in an address, and the worst case for the request line, one
    // of characters that all have to be percent-encoded (three times as long on the wire: 12288 bytes of the 16 KiB
    // that the request line and headers may take).
    let (space, service, http) = outside_service("");
    let mut app = App::register(&http, "Chat App", BACK);
    for state in ["aZ09-_.~".chars().cycle().take(4096).collect::<String>(), "{".repeat(4096)] {
        app.state = state;
        let (page, number) = app.open_page();
        let (code, _, err) = cli(&space, &["approve", &number, "--level", "view"]);
        assert_eq!(code, 0, "{err}");
        let back = app.follow(&page);
        assert!(back.starts_with(&format!("{BACK}?")), "{}", back.len());
        assert_eq!(query_value(&back, "state").as_deref(), Some(app.state.as_str()));
        assert!(!service.log().contains(&app.state), "the state is in the log");
    }
    // One more character and the app is told so, without its state.
    app.state.push('x');
    let refused = app.authorize_with(&[]);
    assert_eq!(refused.status, 302, "{}", refused.text());
    let to = refused.header("location").unwrap();
    assert!(to.contains("error=invalid_request") && query_value(to, "state").is_none(), "{to}");
}

#[test]
fn before_approval_nothing_works() {
    let (space, _service, http) = outside_service("");
    let app = App::register(&http, "Chat App", BACK);
    let (page, number) = app.open_page();

    // No token, a made-up token, the confirmation number, the page's
    // ticket, the app's id: none of them opens anything.
    let ticket = query_value(&page, "ticket").unwrap();
    for presented in [
        "",
        "tnw_at_0000000000000000000000000000000000000000000000000000000000000000",
        &number,
        &ticket,
        &app.client_id,
    ] {
        let mcp = Mcp::new(&http, presented);
        for (method, params, name) in [
            ("tools/list", json!({}), None),
            ("tools/call", json!({"name": "overview", "arguments": {}}), Some("overview")),
        ] {
            let refused = mcp.send(method, params, name);
            assert_eq!(refused.status, 401, "`{presented}` {method}: {}", refused.text());
            let challenge = refused.header("www-authenticate").unwrap();
            assert!(
                challenge.starts_with("Bearer ")
                    && challenge.contains(&format!(
                        "resource_metadata=\"{OUTSIDE}/.well-known/oauth-protected-resource\""
                    )),
                "{challenge}"
            );
            // What was presented is not valid, and the refusal says so.
            assert!(challenge.contains("error=\"invalid_token\""), "{challenge}");
            assert_eq!(refused.json()["error"], "unauthorized");
            assert!(!refused.text().contains("overview"), "a refusal names no tool: {}", refused.text());
        }
    }
    // A request that presents nothing at all is refused without naming an
    // error (RFC 6750, section 3): it only learns where to log in.
    let bare = http.request(
        "POST",
        "/",
        &[("Content-Type", "application/json"), ("Accept", "application/json, text/event-stream")],
        b"{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"tools/list\"}",
    );
    assert_eq!(bare.status, 401);
    assert_eq!(
        bare.header("www-authenticate"),
        Some(format!("Bearer resource_metadata=\"{OUTSIDE}/.well-known/oauth-protected-resource\"").as_str())
    );
    // No code exists yet, so nothing can be exchanged.
    for code in [number.as_str(), ticket.as_str(), "tnw_ac_0000"] {
        let refused = app.exchange_with(code, &[]);
        assert_eq!(refused.status, 400, "{}", refused.text());
        assert_eq!(refused.json()["error"], "invalid_grant");
    }
    assert!(connections(&space).is_empty());
    assert!(matches!(app.look(&page), Looked::Waiting(_)), "and the request still waits");
}

#[test]
fn approving_needs_a_level_and_there_is_no_default() {
    let (space, _service, http) = outside_service("");
    let app = App::register(&http, "Chat App", BACK);
    let (page, number) = app.open_page();

    // Without `--level` and without an answer on the terminal: nothing.
    let (code, out, err) = cli(&space, &["approve", &number]);
    assert_eq!(code, 1, "{out}{err}");
    assert!(out.contains("Chat App"), "what is asked is shown first:\n{out}");
    assert!(err.contains("no level was chosen") && err.contains("nothing was approved"), "{err}");
    // The question and the refusal each have their own line: the input
    // ended behind the question, so the command ended that line itself.
    assert!(err.contains("empty to cancel: \ntenawa: no level was chosen"), "{err:?}");
    assert!(connections(&space).is_empty());
    assert!(matches!(app.look(&page), Looked::Waiting(_)));

    // The inside channel itself refuses an approval without a level, also
    // one that names the request it was shown.
    let shown = remote_support::inside(&space, "approve", json!({"number": number, "preview": true}));
    let request = shown["result"]["request"]["id"].clone();
    assert!(request.is_string(), "{shown}");
    let refused = remote_support::inside(&space, "approve", json!({"number": number, "request": request}));
    assert_eq!(refused["error"]["error"], "invalid_input", "{refused}");
    assert!(refused["error"]["message"].as_str().unwrap().contains("no default"), "{refused}");
    for level in [json!("admin"), json!(""), json!(true), json!(["view"])] {
        let refused = remote_support::inside(
            &space,
            "approve",
            json!({"number": number, "request": request, "level": level}),
        );
        assert_eq!(refused["error"]["error"], "invalid_input", "{level}: {refused}");
    }
    assert!(connections(&space).is_empty());

    // Typed on the terminal, with a name of the person's own.
    let mut asking = common::tenawa(&space);
    asking.args(["approve", &number, "--name", "my phone"]).stdin(std::process::Stdio::piped());
    asking.stdout(std::process::Stdio::piped()).stderr(std::process::Stdio::piped());
    let mut asking = asking.spawn().unwrap();
    use std::io::Write;
    asking.stdin.take().unwrap().write_all(b"full\n").unwrap();
    let done = asking.wait_with_output().unwrap();
    assert!(done.status.success(), "{}", String::from_utf8_lossy(&done.stderr));
    assert!(String::from_utf8_lossy(&done.stderr).contains("Level for this connection"));
    let rows = connections(&space);
    assert_eq!((&rows[0]["name"], &rows[0]["level"]), (&json!("my phone"), &json!("full")));
}

#[test]
fn the_same_number_twice_is_already_handled() {
    let (space, _service, http) = outside_service("");
    let app = App::register(&http, "Chat App", BACK);
    let (_, number) = app.open_page();
    assert_eq!(cli(&space, &["approve", &number, "--level", "view"]).0, 0);

    let (code, out, err) = cli(&space, &["approve", &number, "--level", "full"]);
    assert_eq!((code, out.as_str()), (1, ""));
    assert!(err.contains("already handled") && err.contains("approved"), "{err}");
    let (code, _, err) = cli(&space, &["deny", &number]);
    assert_eq!(code, 1);
    assert!(err.contains("already handled"), "{err}");
    let (code, answer) = cli_json(&space, &["approve", &number, "--level", "full", "--json"]);
    assert_eq!(code, 1);
    assert_eq!(answer, json!({"status": "already_handled", "number": number, "outcome": "approved"}));
    // One connection, at the level of the first approval.
    let rows = connections(&space);
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0]["level"], "view");

    // A number nobody was shown.
    let (code, _, err) = cli(&space, &["approve", "000-000", "--level", "view"]);
    assert_eq!(code, 1);
    assert!(err.contains("not_found"), "{err}");
    let (code, _, err) = cli(&space, &["approve", "12", "--level", "view"]);
    assert_eq!(code, 1);
    assert!(err.contains("invalid_input"), "{err}");
}

#[test]
fn a_denied_request_goes_back_to_the_app_with_the_refusal_and_makes_no_connection() {
    let (space, _service, http) = outside_service("");
    let app = App::register(&http, "Chat App", BACK);
    let (page, number) = app.open_page();
    let (code, out, _) = cli(&space, &["deny", &number]);
    assert_eq!(code, 0);
    assert!(out.contains("Denied") && out.contains(&number) && out.contains("Chat App"), "{out}");

    let back = app.follow(&page);
    assert_eq!(query_value(&back, "error").as_deref(), Some("access_denied"));
    assert_eq!(query_value(&back, "state").as_deref(), Some(app.state.as_str()));
    assert_eq!(query_value(&back, "code"), None);
    assert!(connections(&space).is_empty());
    let (_, pending) = cli_json(&space, &["pending", "--json"]);
    assert_eq!(pending["requests"], json!([]));
    let (code, _, err) = cli(&space, &["approve", &number, "--level", "view"]);
    assert_eq!(code, 1);
    assert!(err.contains("already handled") && err.contains("denied"), "{err}");
}

#[test]
fn a_request_nobody_approved_disappears_after_its_lifetime() {
    let (space, _service, http) = outside_service("[login]\nrequest_ttl_s = 1\n");
    let app = App::register(&http, "Chat App", BACK);
    let started = Instant::now();
    let (page, number) = app.open_page();
    let (_, pending) = cli_json(&space, &["pending", "--json"]);
    if started.elapsed() < Duration::from_millis(900) {
        assert_eq!(pending["requests"][0]["number"], number, "it waits while its lifetime lasts");
    }

    eventually("the request to run out", || {
        let (_, pending) = cli_json(&space, &["pending", "--json"]);
        (pending["requests"] == json!([])).then_some(())
    });
    assert!(started.elapsed() >= Duration::from_secs(1), "it ran out before its lifetime");
    let gone = http.get(&page);
    assert_eq!(gone.status, 410, "{}", gone.text());
    assert!(gone.text().contains("no longer waiting"), "{}", gone.text());
    let (code, _, err) = cli(&space, &["approve", &number, "--level", "full"]);
    assert_eq!(code, 1);
    assert!(err.contains("not_found"), "{err}");
    assert!(connections(&space).is_empty());
}

/// The token endpoint gives tokens for this MCP server only. A `resource`
/// that names another address is refused for both ways of asking (a code,
/// a renewal), before the code or the refresh token is looked at: neither
/// is used up by the refusal.
#[test]
fn a_resource_that_is_not_this_server_gets_no_token_and_uses_nothing_up() {
    let (space, _service, http) = outside_service("");
    let app = App::register(&http, "Chat App", BACK);
    let (page, number) = app.open_page();
    assert_eq!(cli(&space, &["approve", &number, "--level", "view"]).0, 0);
    let code = query_value(&app.follow(&page), "code").unwrap();
    let elsewhere = [("resource", "https://elsewhere.example/mcp")];
    let refused_as_another_target = |answer: remote_support::Answer| {
        let body = answer.json();
        assert_eq!((answer.status, &body["error"]), (400, &json!("invalid_target")), "{body}");
        assert!(body["access_token"].is_null() && body["refresh_token"].is_null(), "{body}");
    };

    // A code: refused, and still good for this server afterwards.
    refused_as_another_target(app.exchange_with(&code, &elsewhere));
    let tokens = app.exchange(&code);

    // A renewal: refused the same way, and the refresh token is still the one in use.
    refused_as_another_target(app.renew_with(&tokens.refresh, &elsewhere));
    assert_eq!(Mcp::new(&http, &tokens.access).send("tools/list", json!({}), None).status, 200);
    // For this server it renews: named, and left out.
    let renewed = tokens_of(&app.renew_with(&tokens.refresh, &[("resource", &app.mcp_address)]));
    assert_ne!(renewed.access, tokens.access);
    tokens_of(&app.renew(&renewed.refresh));
}

#[test]
fn a_code_is_exchanged_once_and_only_with_its_verifier() {
    let (space, service, http) = outside_service("");
    let app = App::register(&http, "Chat App", BACK);
    let (page, number) = app.open_page();
    assert_eq!(cli(&space, &["approve", &number, "--level", "view"]).0, 0);
    let code = query_value(&app.follow(&page), "code").unwrap();

    // The wrong verifier, another app, another address, another resource.
    let other = App::register(&http, "Other App", "https://other.example/back");
    let wrong_verifier = "w".repeat(64);
    let tries: [(&str, &[(&str, &str)]); 5] = [
        ("wrong verifier", &[("code_verifier", &wrong_verifier)]),
        ("no verifier", &[("code_verifier", "")]),
        ("another app", &[("client_id", &other.client_id)]),
        ("another address", &[("redirect_uri", "https://chat.example/elsewhere")]),
        ("no app", &[("client_id", "")]),
    ];
    for (what, changed) in tries {
        let refused = app.exchange_with(&code, changed);
        assert_eq!(refused.status, 400, "{what}: {}", refused.text());
        assert!(refused.json()["access_token"].is_null(), "{what}");
    }
    let refused = app.exchange_with(&code, &[("resource", "https://elsewhere.example")]);
    assert_eq!(refused.json()["error"], "invalid_target");

    // The right one, once.
    let tokens = app.exchange(&code);
    assert_eq!(Mcp::new(&http, &tokens.access).send("tools/list", json!({}), None).status, 200);
    // The same code again: somebody else has it. The connection it made is removed.
    let replayed = app.exchange_with(&code, &[]);
    assert_eq!(replayed.status, 400);
    assert_eq!(replayed.json()["error"], "invalid_grant");
    assert!(connections(&space).is_empty(), "the connection of a replayed code is removed");
    assert_eq!(Mcp::new(&http, &tokens.access).send("tools/list", json!({}), None).status, 401);
    service.wait_for_log("presented a second time");
    assert!(!service.log().contains(remote_support::random_part(&code)), "{}", service.log());
}

#[test]
fn tokens_run_out_and_are_renewed_and_a_replaced_refresh_token_is_taken_once_more_shortly_after() {
    let (space, service, http) = outside_service("[login]\naccess_ttl_s = 2\n");
    let app = App::register(&http, "Chat App", BACK);
    let (page, number) = app.open_page();
    assert_eq!(cli(&space, &["approve", &number, "--level", "view"]).0, 0);
    let first = app.exchange(&query_value(&app.follow(&page), "code").unwrap());
    assert_eq!(first.expires_in, 2);
    let mcp = |token: &str| Mcp::new(&http, token).send("tools/list", json!({}), None).status;
    assert_eq!(mcp(&first.access), 200);
    // The refresh token is no key to the MCP address.
    assert_eq!(mcp(&first.refresh), 401);

    // The access token's time is over.
    eventually("the access token to run out", || (mcp(&first.access) == 401).then_some(()));

    // Another app cannot renew with it; the app itself can, and gets two new tokens.
    let other = App::register(&http, "Other App", "https://other.example/back");
    assert_eq!(other.renew(&first.refresh).json()["error"], "invalid_grant");
    let renewed = app.renew(&first.refresh);
    assert_eq!(renewed.status, 200, "{}", renewed.text());
    assert_eq!(renewed.header("cache-control"), Some("no-store"));
    let second = tokens_of(&renewed);
    assert!(second.access != first.access && second.refresh != first.refresh);
    assert_eq!(mcp(&second.access), 200);
    assert_eq!(connections(&space).len(), 1, "the same connection");

    // The replaced token once more, right away: the answer may have been lost.
    let third = tokens_of(&app.renew(&first.refresh));
    assert_eq!(mcp(&third.access), 200);
    assert_eq!(app.renew(&second.refresh).json()["error"], "invalid_grant", "replaced by the retry");

    assert_nowhere(
        &[
            ("an access token", &first.access),
            ("a refresh token", &first.refresh),
            ("an access token", &second.access),
            ("a refresh token", &second.refresh),
            ("an access token", &third.access),
            ("a refresh token", &third.refresh),
        ],
        &tenawa_folders(&space),
        &service.log(),
    );
}

#[test]
fn without_an_outside_address_the_login_advertises_this_computers_own_address() {
    let space = EngineSpace::start().unwrap();
    write_settings(&space, &settings(""));
    let _service = Service::start(&space);
    let address = entrance(&space);
    let http = Http::to(address);
    let own = format!("http://{address}");

    let (resource, login) = App::discover(&http);
    assert_eq!(resource["resource"], own);
    assert_eq!(login["issuer"], own);
    assert_eq!(login["token_endpoint"], format!("{own}/oauth/token"));
    let where_it_is = remote_support::inside(&space, "remote", json!({}));
    assert_eq!(
        where_it_is["result"],
        json!({"listening": address.to_string(), "address": own, "outside": false})
    );

    // A key works for a program on this computer.
    let (code, key, err) = cli(&space, &["keys", "new", "--name", "local bot", "--level", "view"]);
    assert_eq!(code, 0, "{err}");
    assert!(Mcp::new(&http, key.trim()).tools().contains(&"overview".to_string()));
}

/// `tenawa <words>` with `typed` on its standard input: exit code, standard
/// output, standard error.
/// `--join` says "this is another computer's request to join". For a login
/// request it approves nothing, with or without a level: the refusal says
/// what the request is and what approves it.
#[test]
fn the_word_for_a_join_approves_no_login() {
    let (space, _service, http) = outside_service("");
    let app = App::register(&http, "Chat App", BACK);
    let (page, number) = app.open_page();
    let refusal = format!(
        "tenawa: invalid_input: Request {number} is a login request (an app asks to become a connection), not a request to join, and nothing was approved. Approve a login with its level: `tenawa approve {number} --level view|full`."
    );
    let tries: [&[&str]; 3] = [
        &["approve", &number, "--join"],
        &["approve", &number, "--join", "--level", "view"],
        &["approve", &number, "--join", "--json"],
    ];
    for words in tries {
        let (code, out, err) = cli(&space, words);
        assert_eq!(code, 1, "{words:?}: {out}{err}");
        assert_eq!(err.trim_end(), refusal, "{words:?}");
        assert!(!out.contains("Approved"), "{words:?}: {out}");
        assert!(connections(&space).is_empty(), "{words:?}");
        assert!(matches!(app.look(&page), Looked::Waiting(_)), "{words:?}: the request still waits");
    }
    // With its level, and without that word, it is approved as ever.
    assert_eq!(cli(&space, &["approve", &number, "--level", "view"]).0, 0);
    assert_eq!(connections(&space).len(), 1);
}

/// Run `tenawa <words>` on a computer that keeps the local time `zone`: what
/// it wrote to standard output. `zone` is a `TZ` text that spells its offset
/// out (`KST-9`), so it means the same on every computer, with or without
/// time zone files.
fn said_in_zone(space: &EngineSpace, zone: &str, words: &[&str]) -> String {
    let output = common::tenawa(space)
        .env("TZ", zone)
        .args(words)
        .stdin(std::process::Stdio::null())
        .output()
        .unwrap();
    assert!(output.status.success(), "{words:?}: {}", String::from_utf8_lossy(&output.stderr));
    String::from_utf8(output.stdout).unwrap()
}

/// The moment `utc` (RFC 3339) as a clock `hours` east of UTC has it.
fn on_the_clock(utc: &str, hours: i32) -> String {
    let offset = FixedOffset::east_opt(hours * 3600).unwrap();
    let moment = DateTime::parse_from_rfc3339(utc).unwrap_or_else(|error| panic!("`{utc}`: {error}"));
    moment.with_timezone(&offset).format("%Y-%m-%d %H:%M:%S %:z").to_string()
}

#[test]
fn a_person_is_shown_a_time_in_the_local_time_of_the_computer_and_json_keeps_utc() {
    let (space, _service, http) = outside_service("");
    let app = App::register(&http, "Chat App", BACK);
    let (_, number) = app.open_page();
    let json_in = |zone: &str, words: &[&str]| -> Value {
        let out = said_in_zone(&space, zone, words);
        serde_json::from_str(&out).unwrap_or_else(|error| panic!("{words:?}: no JSON ({error}): {out}"))
    };
    // Two computers' clocks: nine hours east of UTC, and five hours west.
    let clocks = [("KST-9", 9, "+09:00"), ("EST5", -5, "-05:00")];

    for (zone, hours, offset) in clocks {
        // Until when the request waits. JSON says it in UTC whatever the clock.
        let pending = json_in(zone, &["pending", "--json"]);
        let expires = pending["requests"][0]["expires_at"].as_str().unwrap().to_string();
        assert!(expires.ends_with('Z'), "{zone}: {expires}");
        let local = on_the_clock(&expires, hours);
        assert!(local.ends_with(offset), "{local}");
        let listed = said_in_zone(&space, zone, &["pending"]);
        assert!(listed.contains(&format!("  Waits until  {local}\n")), "{zone}: `{local}` not in:\n{listed}");
        assert!(!listed.contains(&expires), "{zone}:\n{listed}");

        // Since when the service runs.
        let status = json_in(zone, &["status", "--json"]);
        let since = status["service"]["since"].as_str().unwrap().to_string();
        assert!(since.ends_with('Z'), "{zone}: {since}");
        let shown = said_in_zone(&space, zone, &["status"]);
        let local = on_the_clock(&since, hours);
        assert!(shown.contains(&format!(", since {local})\n")), "{zone}: `{local}` not in:\n{shown}");
        assert!(!shown.contains(&since), "{zone}:\n{shown}");
    }

    // When a connection was made.
    assert_eq!(cli(&space, &["approve", &number, "--level", "view"]).0, 0);
    for (zone, hours, _) in clocks {
        let rows = json_in(zone, &["connections", "--json"]);
        let created = rows[0]["created_at"].as_str().unwrap().to_string();
        assert!(created.ends_with('Z'), "{zone}: {created}");
        let table = said_in_zone(&space, zone, &["connections"]);
        let local = on_the_clock(&created, hours);
        assert!(table.contains(&format!("  {local}  none\n")), "{zone}: `{local}` not in:\n{table}");
        assert!(!table.contains(&created), "{zone}:\n{table}");
    }
}

fn cli_typing(space: &EngineSpace, words: &[&str], typed: &str) -> (i32, String, String) {
    use std::io::Write;
    use std::process::Stdio;
    let mut command = common::tenawa(space);
    command.args(words).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped());
    let mut running = command.spawn().unwrap();
    running.stdin.take().unwrap().write_all(typed.as_bytes()).unwrap();
    let done = running.wait_with_output().unwrap();
    (
        done.status.code().unwrap_or(-1),
        String::from_utf8(done.stdout).unwrap(),
        String::from_utf8(done.stderr).unwrap(),
    )
}

#[test]
fn whoever_is_asked_for_the_level_is_shown_the_request_first_with_json_too() {
    let (space, _service, http) = outside_service("");
    let app = App::register(&http, "Chat App", BACK);
    let (_, number) = app.open_page();

    // With `--json` standard output is the answer and nothing else, so what
    // is asked goes to standard error: before the question, not after.
    let (code, out, err) = cli_typing(&space, &["approve", &number, "--json"], "view\n");
    assert_eq!(code, 0, "{err}");
    let question = err.find("Level for this connection").unwrap_or_else(|| panic!("no question: {err}"));
    for shown in ["Login request", "Chat App", BACK, OUTSIDE] {
        let at = err.find(shown).unwrap_or_else(|| panic!("`{shown}` is not shown: {err}"));
        assert!(at < question, "`{shown}` comes after the question:\n{err}");
    }
    let answer: Value =
        serde_json::from_str(&out).unwrap_or_else(|error| panic!("not pure JSON ({error}): {out}"));
    assert_eq!(answer["status"], "approved");
    assert_eq!(answer["connection"]["level"], "view");

    // Without `--json` it is shown on standard output, as before, and the
    // question still comes after it.
    let (_, second) = app.open_page();
    let (code, out, err) = cli_typing(&space, &["approve", &second], "full\n");
    assert_eq!(code, 0, "{err}");
    assert!(out.contains("Login request") && out.contains(BACK), "{out}");
    assert!(err.contains("Level for this connection"), "{err}");
}

#[test]
fn an_approval_is_for_the_request_that_was_shown_and_no_other() {
    let (space, _service, http) = outside_service("");
    let app = App::register(&http, "Chat App", BACK);
    let (_, number) = app.open_page();
    let shown = remote_support::inside(&space, "approve", json!({"number": number, "preview": true}));
    let id =
        shown["result"]["request"]["id"].as_str().unwrap_or_else(|| panic!("no id: {shown}")).to_string();

    // An approval that names no request, or another one than the number
    // stands for now, approves nothing.
    let unnamed = remote_support::inside(&space, "approve", json!({"number": number, "level": "view"}));
    assert_eq!(unnamed["error"]["error"], "invalid_input", "{unnamed}");
    let other = remote_support::inside(
        &space,
        "approve",
        json!({"number": number, "level": "view", "request": "r_00000000"}),
    );
    assert_eq!(other["result"], json!({"status": "changed", "number": number}), "{other}");
    assert!(connections(&space).is_empty());

    // Naming the request that was shown approves it.
    let approved =
        remote_support::inside(&space, "approve", json!({"number": number, "level": "view", "request": id}));
    assert_eq!(approved["result"]["status"], "approved", "{approved}");
    assert_eq!(connections(&space).len(), 1);
}

#[test]
fn a_login_whose_name_is_taken_gets_a_name_of_its_own() {
    let (space, _service, http) = outside_service("");
    let app = App::register(&http, "Chat App", BACK);
    let mut names = Vec::new();
    for _ in 0..3 {
        let (_, number) = app.open_page();
        let (code, answer) = cli_json(&space, &["approve", &number, "--level", "view", "--json"]);
        assert_eq!(code, 0, "{answer}");
        names.push(answer["connection"]["name"].as_str().unwrap().to_string());
    }
    assert_eq!(names, ["Chat App", "Chat App 2", "Chat App 3"], "the answer shows the name that was used");
    let listed: Vec<String> =
        connections(&space).iter().map(|row| row["name"].as_str().unwrap().to_string()).collect();
    assert_eq!(listed, names);

    // A name the person gives is treated the same way, and said.
    let (_, number) = app.open_page();
    let (code, out, err) = cli(&space, &["approve", &number, "--level", "view", "--name", "Chat App 2"]);
    assert_eq!(code, 0, "{err}");
    assert!(out.contains("\"Chat App 2 2\""), "{out}");
}
