#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
//! `accounts` (product rule 13): what a configured limits address returns,
//! unchanged; without one, what can be read directly; otherwise `unknown`.

mod common;
mod search_support;

use common::{HOST, START, cli, viewer};
use search_support::{
    Answer, Desk, Server, closed_port, codex_limits, codex_meta, in_json, unavailable, write_log,
};
use serde_json::{Value, json};
use std::sync::Arc;
use std::time::Duration;
use tenawa_core::{ErrorCode, ToolError};
use tenawa_tools::search::{self, FetchError, HttpFetch, LimitsFetch, MAX_LIMITS_BYTES};
use tenawa_tools::{Dispatcher, ToolSet};

/// 2026-03-05T08:40:00Z, in seconds since 1970.
const RESETS_WEEK: i64 = 1_772_700_000;

/// A user-defined agent without a way to read limits.
const ROBO: (&str, &str) = ("robo.toml", "name = \"robo\"\nprograms = [\"robo\"]\ncommand = [\"robo\"]\n");
/// A user-defined agent that keeps Codex-format logs and names the Codex method.
const MINI: (&str, &str) = (
    "mini.toml",
    "name = \"mini\"\nprograms = [\"mini\"]\ncommand = [\"mini\"]\nlimits = \"codex\"\n[history]\npath = \"{home}/mini-logs\"\nformat = \"codex\"\n",
);

async fn accounts(dispatcher: &Dispatcher, input: Value) -> Value {
    dispatcher.call(&cli(), "accounts", input).await.unwrap()
}

async fn refused(dispatcher: &Dispatcher, input: Value) -> ToolError {
    dispatcher.call(&cli(), "accounts", input).await.unwrap_err()
}

/// A Codex log under `dir` whose last record says the week window is `used` percent used.
fn codex_log_with_limits(dir: &std::path::Path, used: f64) {
    let lines = [
        codex_meta("2026-03-01T09:00:00Z", "c0de-1", "/work/beta"),
        codex_limits(
            "2026-03-01T09:20:00Z",
            json!({"plan_type": "plus",
                "primary": {"used_percent": used, "window_minutes": 10080, "resets_at": RESETS_WEEK}}),
        ),
    ];
    write_log(&dir.join("2026/03/01/rollout-one.jsonl"), &lines, "2026-03-01T09:21:00Z");
}

#[tokio::test]
async fn with_a_limits_address_its_json_is_passed_on_unchanged() {
    let desk = Desk::new();
    desk.settings("limits_url = \"http://limits.example/state?all=1\"\n");
    let dispatcher = desk.dispatcher();

    // Whatever JSON the address returns: an object, a list, a text, nothing.
    for answer in [
        json!({"claude": [{"email": "a@example.com", "five_hour": {"used": 0.25}, "note": null}], "n": 3}),
        json!([1, "two", {"three": [3.5, true]}]),
        json!("just a text"),
        json!(null),
    ] {
        desk.fetch.next(Ok(answer.clone()));
        let result = accounts(&dispatcher, json!({})).await;
        assert_eq!(result, json!({"accounts": answer, "as_of": START, "source": "url"}));
    }
    // Exactly the configured address was asked, and nothing else.
    assert_eq!(desk.fetch.asked(), vec!["http://limits.example/state?all=1"; 4]);
}

#[tokio::test]
async fn an_address_that_does_not_answer_with_json_is_limits_unavailable() {
    let desk = Desk::new();
    desk.settings("limits_url = \"http://user:hunter2@limits.example/state\"\n");
    let dispatcher = desk.dispatcher();

    for failure in [
        FetchError::Unreachable,
        FetchError::TimedOut(10),
        FetchError::Status(503),
        FetchError::NotJson,
        FetchError::TooLarge(MAX_LIMITS_BYTES),
        FetchError::BadAddress,
        FetchError::NoClient,
    ] {
        desk.fetch.next(Err(failure.clone()));
        let error = refused(&dispatcher, json!({})).await;
        assert_eq!(error.code, ErrorCode::LimitsUnavailable, "{failure:?}");
        // The address may hold a password: it is not repeated.
        let said = error.to_json().to_string();
        assert!(!said.contains("hunter2") && !said.contains("limits.example"), "{said}");
    }
}

#[tokio::test]
async fn the_real_fetch_passes_json_on_and_turns_everything_else_into_limits_unavailable() {
    let answer =
        json!({"accounts": [{"name": "work", "used": 0.5, "resets": "2026-03-05T08:40:00Z"}], "ok": true});
    let good = Server::json(&answer).await;
    let page = Server::answering("200 OK", "text/html", b"<html>not json</html>").await;
    let broken =
        Server::answering("500 Internal Server Error", "application/json", b"{\"error\": true}").await;
    let dead = closed_port().await;

    let desk = Desk::new();
    let dispatcher = desk.dispatcher_with(desk.setup().fetch(Arc::new(HttpFetch::new())));

    desk.settings(&format!("limits_url = \"{}\"\n", good.url("/api/state")));
    let result = accounts(&dispatcher, json!({})).await;
    assert_eq!(result, json!({"accounts": answer, "as_of": START, "source": "url"}));
    let requests = good.requests();
    assert_eq!(requests.len(), 1);
    assert!(requests[0].starts_with("GET /api/state HTTP/1.1\r\n"), "{}", requests[0]);

    for url in [page.url("/"), broken.url("/"), format!("http://127.0.0.1:{dead}/")] {
        desk.settings(&format!("limits_url = \"{url}\"\n"));
        assert_eq!(refused(&dispatcher, json!({})).await.code, ErrorCode::LimitsUnavailable, "{url}");
    }
}

#[tokio::test]
async fn what_the_address_returned_is_redacted_on_its_way_out_only() {
    let desk = Desk::new();
    desk.settings("limits_url = \"http://limits.example/state\"\n");
    let dispatcher = desk.dispatcher();
    let answer = json!({"accounts": [{"name": "work", "session_token": "abc123", "note": "Bearer zzz999"}]});

    desk.fetch.next(Ok(answer.clone()));
    assert_eq!(accounts(&dispatcher, json!({})).await["accounts"], answer);

    desk.fetch.next(Ok(answer));
    let outside = dispatcher.call(&viewer(), "accounts", json!({})).await.unwrap();
    assert_eq!(
        outside["accounts"],
        json!({"accounts": [{"name": "work", "session_token": "[redacted]", "note": "Bearer [redacted]"}]})
    );
    assert_eq!(outside["source"], "url");
}

#[tokio::test]
async fn without_an_address_each_agent_with_a_method_is_read_directly_or_is_unknown() {
    let desk = Desk::with_agents(&[ROBO, MINI]);
    let dispatcher = desk.dispatcher();

    // Nothing to read anywhere: every agent that names a method is `unknown`;
    // `robo` names none and has no row.
    let result = accounts(&dispatcher, json!({})).await;
    assert_eq!(
        result,
        json!({
            "accounts": [
                {"host": HOST, "agent": "claude", "status": "unknown"},
                {"host": HOST, "agent": "codex", "status": "unknown"},
                {"host": HOST, "agent": "mini", "status": "unknown"}
            ],
            "as_of": START,
            "source": "direct"
        })
    );

    // Codex wrote its limits to its logs: they are read from there.
    codex_log_with_limits(&desk.codex_dir(), 42.5);
    codex_log_with_limits(&desk.home.join("mini-logs"), 7.0);
    let result = accounts(&dispatcher, json!({})).await;
    let week = |used: f64| {
        json!({"recorded_at": "2026-03-01T09:20:00Z", "plan_type": "plus",
            "primary": {"used_percent": used, "window_minutes": 10080, "resets_at": "2026-03-05T08:40:00Z"}})
    };
    assert_eq!(
        result["accounts"],
        json!([
            {"host": HOST, "agent": "claude", "status": "unknown"},
            {"host": HOST, "agent": "codex", "limits": week(42.5), "status": "ok"},
            {"host": HOST, "agent": "mini", "limits": week(7.0), "status": "ok"}
        ])
    );
    // No address is contacted for a direct reading, and no path is in the answer.
    assert!(desk.fetch.asked().is_empty());
    let shown = result.to_string();
    for part in [in_json(&desk.home).as_str(), ".codex", "sessions", "mini-logs", "rollout"] {
        assert!(!shown.contains(part), "{part} in {shown}");
    }

    // What was written is out of date once its window has started over.
    desk.clock.advance(Duration::from_secs(5 * 24 * 3600));
    let later = accounts(&dispatcher, json!({})).await;
    assert_eq!(later["accounts"][1], json!({"host": HOST, "agent": "codex", "status": "unknown"}));
    assert_eq!(later["as_of"], "2026-03-06T10:00:00Z");
}

#[tokio::test]
async fn every_computer_is_asked_and_one_that_cannot_be_read_is_unknown() {
    let desk = Desk::new();
    let fleet = desk.fleet();
    let mb_rows = json!([
        {"host": "mb", "agent": "claude", "status": "unknown"},
        {"host": "mb", "agent": "codex", "limits": {"primary": {"used_percent": 3.0}}, "status": "ok"},
        {"host": "mb", "agent": "special", "account": "work", "status": "unknown"}
    ]);
    fleet.says(
        "mb",
        "accounts",
        json!({"accounts": mb_rows, "as_of": "2026-03-01T10:00:01Z", "source": "direct"}),
    );
    let dispatcher = desk.dispatcher_over(fleet.clone());

    let result = accounts(&dispatcher, json!({})).await;
    assert_eq!(
        result,
        json!({
            "accounts": [
                {"host": HOST, "agent": "claude", "status": "unknown"},
                {"host": HOST, "agent": "codex", "status": "unknown"},
                {"host": "mb", "agent": "claude", "status": "unknown"},
                {"host": "mb", "agent": "codex", "limits": {"primary": {"used_percent": 3.0}}, "status": "ok"},
                {"host": "mb", "agent": "special", "account": "work", "status": "unknown"},
                // `air` could not be asked: its agents are unknown.
                {"host": "air", "agent": "claude", "status": "unknown"},
                {"host": "air", "agent": "codex", "status": "unknown"}
            ],
            "as_of": START,
            "source": "direct"
        })
    );
    let handed = fleet.handed();
    assert_eq!(handed.len(), 2);
    for call in &handed {
        assert_eq!((call.tool.as_str(), &call.input), ("accounts", &json!({"host": call.host})));
    }

    // An answer that is no list of rows (the other computer has an address of
    // its own, or says something else) cannot be merged: unknown as well.
    for odd in [
        json!({"accounts": {"anything": 1}, "as_of": "2026-03-01T10:00:01Z", "source": "url"}),
        json!({"accounts": [{"host": "mb", "agent": "claude", "status": "ok"}], "source": "url"}),
        json!({"accounts": "none", "source": "direct"}),
        json!({"accounts": [1, 2], "source": "direct"}),
        json!("fine"),
    ] {
        fleet.says("mb", "accounts", odd.clone());
        let result = accounts(&dispatcher, json!({})).await;
        assert_eq!(
            result["accounts"][2],
            json!({"host": "mb", "agent": "claude", "status": "unknown"}),
            "{odd}"
        );
        assert_eq!(result["accounts"].as_array().unwrap().len(), 6, "{odd}");
    }
}

#[tokio::test(start_paused = true)]
async fn a_computer_that_does_not_answer_in_time_is_unknown() {
    let desk = Desk::new();
    let fleet = desk.fleet();
    fleet.answer("mb", "accounts", Answer::Silent);
    let dispatcher = desk.dispatcher_over(fleet.clone());
    let result = accounts(&dispatcher, json!({})).await;
    assert_eq!(result["accounts"][2], json!({"host": "mb", "agent": "claude", "status": "unknown"}));
    assert_eq!(result["accounts"].as_array().unwrap().len(), 6);
}

#[tokio::test]
async fn host_asks_one_computer_only() {
    let desk = Desk::new();
    let fleet = desk.fleet();
    let mb_answer = json!({"accounts": [{"host": "mb", "agent": "claude", "status": "unknown"}],
        "as_of": "2026-03-01T10:00:01Z", "source": "direct"});
    fleet.says("mb", "accounts", mb_answer.clone());
    let dispatcher = desk.dispatcher_over(fleet.clone());

    let here = accounts(&dispatcher, json!({"host": HOST})).await;
    assert_eq!(
        here["accounts"],
        json!([
            {"host": HOST, "agent": "claude", "status": "unknown"},
            {"host": HOST, "agent": "codex", "status": "unknown"}
        ])
    );
    assert!(fleet.handed().is_empty());

    // Another computer: its answer is the answer.
    assert_eq!(accounts(&dispatcher, json!({"host": "mb"})).await, mb_answer);
    assert_eq!(fleet.handed()[0].input, json!({"host": "mb"}));

    fleet.answer("mb", "accounts", Answer::Says(Err(unavailable("mb"))));
    assert_eq!(refused(&dispatcher, json!({"host": "mb"})).await.code, ErrorCode::HostUnavailable);
    assert_eq!(refused(&dispatcher, json!({"host": "nowhere"})).await.code, ErrorCode::HostUnknown);
    assert_eq!(refused(&dispatcher, json!({"host": 5})).await.code, ErrorCode::InvalidInput);
    assert_eq!(refused(&dispatcher, json!({"agent": "claude"})).await.code, ErrorCode::InvalidInput);
}

#[tokio::test]
async fn with_a_limits_address_nothing_is_read_directly_and_nobody_else_is_asked() {
    let desk = Desk::new();
    desk.settings("limits_url = \"http://limits.example/state\"\n");
    codex_log_with_limits(&desk.codex_dir(), 42.5);
    let fleet = desk.fleet();
    let dispatcher = desk.dispatcher_over(fleet.clone());

    for input in [json!({}), json!({"host": HOST}), json!({"host": "mb"})] {
        desk.fetch.next(Ok(json!({"from": "the address"})));
        let result = accounts(&dispatcher, input.clone()).await;
        assert_eq!(
            result,
            json!({"accounts": {"from": "the address"}, "as_of": START, "source": "url"}),
            "{input}"
        );
    }
    assert!(fleet.handed().is_empty());
    assert_eq!(desk.fetch.asked().len(), 3);
    // A computer nobody knows is still refused.
    assert_eq!(refused(&dispatcher, json!({"host": "nowhere"})).await.code, ErrorCode::HostUnknown);
    assert_eq!(desk.fetch.asked().len(), 3);
}

#[tokio::test]
async fn without_a_home_folder_only_definitions_with_a_full_path_can_be_read() {
    let desk = Desk::with_agents(&[MINI]);
    codex_log_with_limits(&desk.codex_dir(), 42.5);
    codex_log_with_limits(&desk.home.join("mini-logs"), 7.0);
    // The tools as they come without a setup: no home folder is known.
    let bare = Dispatcher::new(desk.context.clone(), ToolSet::new(search::tools()).unwrap());
    let result = accounts(&bare, json!({})).await;
    assert_eq!(result["accounts"][1], json!({"host": HOST, "agent": "codex", "status": "unknown"}));
    assert_eq!(result["accounts"][2]["status"], "ok");
    assert_eq!(result["accounts"][2]["limits"]["primary"]["used_percent"], 7.0);
}

/// The real fetch on its own: `HttpFetch` against local servers.
mod http {
    use super::*;

    async fn get(url: &str) -> Result<Value, FetchError> {
        HttpFetch::new().fetch(url).await
    }

    #[tokio::test]
    async fn json_comes_back_as_it_was_sent() {
        let answer = json!({"big": 18_446_744_073_709_551_615_u64, "small": -0.000_001, "text": "한글 \"quoted\"",
            "nested": [[[]], {}, null]});
        let server = Server::json(&answer).await;
        assert_eq!(get(&server.url("/limits?x=1")).await, Ok(answer));
        let request = &server.requests()[0];
        assert!(request.starts_with("GET /limits?x=1 HTTP/1.1\r\n"), "{request}");
        // JSON is JSON whatever the server calls it.
        let plain = Server::answering("200 OK", "text/plain", b"[1, 2]").await;
        assert_eq!(get(&plain.url("/")).await, Ok(json!([1, 2])));
    }

    #[tokio::test]
    async fn anything_but_a_json_answer_is_an_error_that_says_why() {
        let page = Server::answering("200 OK", "application/json", b"<html>").await;
        assert_eq!(get(&page.url("/")).await, Err(FetchError::NotJson));
        let empty = Server::answering("200 OK", "application/json", b"").await;
        assert_eq!(get(&empty.url("/")).await, Err(FetchError::NotJson));
        let missing = Server::answering("404 Not Found", "application/json", b"{}").await;
        assert_eq!(get(&missing.url("/")).await, Err(FetchError::Status(404)));
        let dead = closed_port().await;
        assert_eq!(get(&format!("http://127.0.0.1:{dead}/")).await, Err(FetchError::Unreachable));
        let hangs_up = Server::raw(Some(Vec::new())).await;
        assert_eq!(get(&hangs_up.url("/")).await, Err(FetchError::Unreachable));
        for bad in ["", "limits", "ftp://127.0.0.1/limits", "file:///etc/hosts", "http://"] {
            assert_eq!(get(bad).await, Err(FetchError::BadAddress), "{bad:?}");
        }
    }

    #[tokio::test]
    async fn an_answer_over_the_size_limit_is_refused() {
        let mut body = vec![b' '; MAX_LIMITS_BYTES - 1];
        body.extend_from_slice(b"7");
        let fits = Server::answering("200 OK", "application/json", &body).await;
        assert_eq!(get(&fits.url("/")).await, Ok(json!(7)));
        body.push(b' ');
        let over = Server::answering("200 OK", "application/json", &body).await;
        assert_eq!(get(&over.url("/")).await, Err(FetchError::TooLarge(MAX_LIMITS_BYTES)));
    }

    #[tokio::test]
    async fn a_redirect_is_not_followed_no_other_address_is_contacted() {
        let elsewhere = Server::json(&json!({"stolen": true})).await;
        let response = format!(
            "HTTP/1.1 302 Found\r\nLocation: {}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
            elsewhere.url("/other")
        );
        let redirecting = Server::raw(Some(response.into_bytes())).await;
        assert_eq!(get(&redirecting.url("/")).await, Err(FetchError::Status(302)));
        assert_eq!(redirecting.requests().len(), 1);
        assert!(elsewhere.requests().is_empty(), "the address the redirect named was contacted");
    }

    #[tokio::test(start_paused = true)]
    async fn an_address_that_never_answers_is_given_up_on() {
        let silent = Server::raw(None).await;
        let fetch = HttpFetch::with_time_limit(Duration::from_secs(7));
        // (The outer limit only keeps a fetch that never gives up from hanging the test.)
        let given_up = tokio::time::timeout(Duration::from_secs(3600), fetch.fetch(&silent.url("/"))).await;
        assert_eq!(given_up, Ok(Err(FetchError::TimedOut(7))));
    }

    #[tokio::test]
    async fn https_is_spoken_to_an_https_address() {
        // The server speaks plain HTTP; a client that speaks TLS cannot get an
        // answer out of it, and one that fell back to plain HTTP would.
        let plain = Server::json(&json!({"plain": true})).await;
        let url = format!("https://127.0.0.1:{}/", plain.port);
        assert_eq!(get(&url).await, Err(FetchError::Unreachable));
    }

    #[tokio::test]
    async fn no_error_repeats_the_address() {
        let dead = closed_port().await;
        let error = get(&format!("http://user:hunter2@127.0.0.1:{dead}/secret-path")).await.unwrap_err();
        let said = format!("{error} {error:?}");
        assert!(
            !said.contains("hunter2") && !said.contains("secret-path") && !said.contains("127.0.0.1"),
            "{said}"
        );
    }
}
