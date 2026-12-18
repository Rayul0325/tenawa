//! The MCP standard login, for a server that is its own authorization
//! server (MCP authorization, revision 2026-07-28; OAuth 2.1; RFC 9728,
//! RFC 8414, RFC 7591, RFC 7636, RFC 8707, RFC 9207).
//!
//! | Step | Endpoint |
//! |---|---|
//! | Which login does this MCP address take? | [`resource_metadata`] |
//! | How does that login work? | [`server_metadata`] |
//! | An app introduces itself | [`register`] |
//! | The app sends the person's browser | [`authorize`], then [`wait`] |
//! | The app exchanges the code, and later renews | [`token`] |
//!
//! What is particular here:
//!
//! - **Public clients only.** An app gets no secret and none is accepted;
//!   what binds a code to the app that asked is PKCE with `S256`, which is
//!   required.
//! - **The person is not asked for a password.** The page shows a
//!   confirmation number; the decision is made on the main computer with
//!   `tenawa approve <number>` and a chosen level. No account of an outside
//!   identity provider takes part.
//! - **An address to return to** is `https://`, or `http://` on the app's
//!   own computer (`localhost`, `127.0.0.1`, `[::1]`), and must be exactly
//!   one the app registered.
//! - **Tokens.** An access token works for `login.access_ttl_s`, a refresh
//!   token for `login.refresh_ttl_s`; every renewal replaces both. A code
//!   is exchanged once, within [`super::limits::CODE_S`] seconds.
//! - Apps identify themselves by registering (RFC 7591). Client ID metadata
//!   documents are not supported: they would make this computer fetch an
//!   address a stranger names.
//!
//! Every function answers with a [`Reply`]; none of them writes a secret
//! anywhere but into the reply it is asked for.

use super::Remote;
use super::address::{AUTHORIZE_PATH, Addresses, REGISTER_PATH, TOKEN_PATH, WAIT_PATH};
use super::approvals::{Ask, LoginAsk, Opened, Page, Redeemed, shown};
use super::limits::{MAX_ADDRESS_CHARS, MAX_CLIENTS, MAX_REDIRECTS, MAX_STATE_CHARS, RETRY_GRACE_S, seconds};
use super::page::{self, NAMELESS_APP, clean_name};
use super::secret;
use crate::lang::Lang;
use serde_json::{Value, json};
use std::collections::BTreeMap;
use tenawa_store::chrono::{DateTime, TimeDelta, Utc};
use tenawa_store::{LoginClient, LoginTokens, NewLoginClient, Renewal, Settings, TokenLifetimes};

/// How many fields a query or a form may have.
const MAX_FIELDS: usize = 32;

/// What goes back to the caller.
#[derive(Debug, Clone, PartialEq)]
pub struct Reply {
    pub status: u16,
    /// Headers besides the content type.
    pub headers: Vec<(&'static str, String)>,
    pub body: Body,
}

/// The body of a [`Reply`].
#[derive(Debug, Clone, PartialEq)]
pub enum Body {
    Json(Value),
    Html(String),
    Empty,
}

impl Reply {
    pub fn json(status: u16, value: Value) -> Reply {
        Reply { status, headers: Vec::new(), body: Body::Json(value) }
    }

    pub fn html(status: u16, page: String) -> Reply {
        Reply { status, headers: Vec::new(), body: Body::Html(page) }
    }

    /// Send the browser to `to`.
    pub fn go(status: u16, to: String) -> Reply {
        Reply { status, headers: vec![("location", to)], body: Body::Empty }
    }

    #[must_use]
    pub fn with(mut self, name: &'static str, value: impl Into<String>) -> Reply {
        self.headers.push((name, value.into()));
        self
    }

    /// The value of a header of this reply.
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers.iter().find(|(key, _)| *key == name).map(|(_, value)| value.as_str())
    }
}

/// An error of the login in the shape OAuth gives it.
fn refusal(status: u16, error: &str, description: &str) -> Reply {
    Reply::json(status, json!({"error": error, "error_description": description}))
        .with("cache-control", "no-store")
}

/// "Too many, come back later."
fn slow_down(retry_after_s: u64, description: &str) -> Reply {
    refusal(429, "temporarily_unavailable", description).with("retry-after", retry_after_s.to_string())
}

/// What a failure of this computer's own side looks like from outside.
fn own_failure() -> Reply {
    refusal(500, "server_error", "tenawa failed on its own side on this computer.")
}

/// The fields of a query or a form. `None` when there are too many, or
/// when one that matters is there twice.
fn fields(encoded: &[u8]) -> Option<BTreeMap<String, String>> {
    let mut found = BTreeMap::new();
    for (count, (key, value)) in form_urlencoded::parse(encoded).enumerate() {
        if count >= MAX_FIELDS || found.insert(key.into_owned(), value.into_owned()).is_some() {
            return None;
        }
    }
    Some(found)
}

/// Whether `address` may be registered as an address to return to:
/// `https://<host>...`, or `http://` on the app's own computer; no user
/// name, no fragment, nothing but visible ASCII.
pub fn is_return_address(address: &str) -> bool {
    let plain = address.len() <= MAX_ADDRESS_CHARS
        && address.bytes().all(|byte| (0x21..=0x7e).contains(&byte))
        && !address.contains(['#', '\\', '"', '\'', '<', '>', '`', '{', '}', '|', '^']);
    if !plain {
        return false;
    }
    let (rest, own_computer_only) = match (address.strip_prefix("https://"), address.strip_prefix("http://"))
    {
        (Some(rest), _) => (rest, false),
        (None, Some(rest)) => (rest, true),
        (None, None) => return false,
    };
    let authority = rest.split(['/', '?']).next().unwrap_or_default();
    let (host, port) = match authority.rfind(':') {
        Some(colon) if !authority.ends_with(']') => (&authority[..colon], Some(&authority[colon + 1..])),
        _ => (authority, None),
    };
    let port_ok = port.is_none_or(|port| {
        !port.is_empty() && port.len() <= 5 && port.bytes().all(|byte| byte.is_ascii_digit())
    });
    let host_ok = if own_computer_only {
        matches!(host, "localhost" | "127.0.0.1" | "[::1]")
    } else {
        !host.is_empty()
            && host.bytes().all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'-'))
            && host.bytes().any(|byte| byte.is_ascii_alphanumeric())
    };
    host_ok && port_ok
}

/// `GET /.well-known/oauth-protected-resource`: which login this MCP
/// address takes (RFC 9728).
pub fn resource_metadata(addresses: &Addresses) -> Reply {
    Reply::json(
        200,
        json!({
            "resource": addresses.mcp(),
            "authorization_servers": [addresses.mcp()],
            "bearer_methods_supported": ["header"],
            "resource_name": tenawa_core::names::PROGRAM,
        }),
    )
}

/// `GET /.well-known/oauth-authorization-server`: how the login works
/// (RFC 8414).
pub fn server_metadata(addresses: &Addresses) -> Reply {
    Reply::json(
        200,
        json!({
            "issuer": addresses.mcp(),
            "authorization_endpoint": addresses.endpoint(AUTHORIZE_PATH),
            "token_endpoint": addresses.endpoint(TOKEN_PATH),
            "registration_endpoint": addresses.endpoint(REGISTER_PATH),
            "response_types_supported": ["code"],
            "response_modes_supported": ["query"],
            "grant_types_supported": ["authorization_code", "refresh_token"],
            "token_endpoint_auth_methods_supported": ["none"],
            "code_challenge_methods_supported": ["S256"],
            "authorization_response_iss_parameter_supported": true,
            "client_id_metadata_document_supported": false,
        }),
    )
}

/// What an app is told about its registration.
fn registered(client: &LoginClient) -> Value {
    json!({
        "client_id": client.id,
        "client_id_issued_at": client.created_at.timestamp(),
        "client_name": client.name,
        "redirect_uris": client.redirect_uris,
        "grant_types": ["authorization_code", "refresh_token"],
        "response_types": ["code"],
        "token_endpoint_auth_method": "none",
    })
}

/// `POST /oauth/register`: an app introduces itself (RFC 7591). It gets an
/// id and no secret, a new id every time it does.
pub fn register(remote: &Remote, body: &[u8]) -> Reply {
    let Ok(Value::Object(asked)) = serde_json::from_slice::<Value>(body) else {
        return refusal(400, "invalid_client_metadata", "The registration must be one JSON object.");
    };
    let redirects: Option<Vec<String>> = asked
        .get("redirect_uris")
        .and_then(Value::as_array)
        .and_then(|list| list.iter().map(|address| address.as_str().map(str::to_string)).collect());
    let Some(redirects) = redirects.filter(|list| !list.is_empty() && list.len() <= MAX_REDIRECTS) else {
        return refusal(
            400,
            "invalid_redirect_uri",
            &format!("`redirect_uris` must be a list of 1 to {MAX_REDIRECTS} addresses."),
        );
    };
    if !redirects.iter().all(|address| is_return_address(address)) {
        return refusal(
            400,
            "invalid_redirect_uri",
            "An address to return to must be https, or http on the app's own computer (localhost), without a fragment.",
        );
    }
    let name = asked
        .get("client_name")
        .and_then(Value::as_str)
        .and_then(clean_name)
        .unwrap_or_else(|| NAMELESS_APP.to_string());

    // Only what would be kept counts against an hourly bound. An app that
    // registers again (under the name and with the addresses of a
    // registered app) is counted apart from the apps that are new here, so
    // that adding or reconnecting one app again and again does not use up
    // what a first app needs. Nothing else differs: it gets an entry and an
    // id of its own and is answered and refused like a new app. It is never
    // handed the entry that is there: registering needs no key, and whoever
    // learned the id of a person's app that way could use up that app's
    // token requests, renewals included.
    let now = remote.now();
    let new = NewLoginClient { name, redirect_uris: redirects };
    let again = match remote.store().knows_login_client(&new) {
        Ok(again) => again,
        Err(error) => {
            remote.store_failure(&error);
            return own_failure();
        }
    };
    let counted =
        if again { remote.limits().repeat_registration(now) } else { remote.limits().registration(now) };
    if let Err(retry_after_s) = counted {
        return slow_down(retry_after_s, "Too many apps registered lately; try again later.");
    }
    match remote.store().register_login_client(new, MAX_CLIENTS, now) {
        Ok(Some(client)) => {
            remote.say(&format!("the app `{}` registered for logins", client.name));
            Reply::json(201, registered(&client)).with("cache-control", "no-store")
        }
        Ok(None) => refusal(503, "temporarily_unavailable", "No more apps can register on this computer."),
        Err(error) => {
            remote.store_failure(&error);
            own_failure()
        }
    }
}

/// Send the browser back to the app with a refusal of the request itself.
fn back_with_error(
    addresses: &Addresses,
    return_to: &str,
    state: Option<&str>,
    error: &str,
    why: &str,
) -> Reply {
    let mut query = form_urlencoded::Serializer::new(String::new());
    query.append_pair("error", error).append_pair("error_description", why);
    if let Some(state) = state {
        query.append_pair("state", state);
    }
    query.append_pair("iss", &addresses.mcp());
    let joint = if return_to.contains('?') { '&' } else { '?' };
    Reply::go(302, format!("{return_to}{joint}{}", query.finish())).with("cache-control", "no-store")
}

/// `GET /oauth/authorize`: the app sent a person's browser. Nothing is
/// allowed here: a request is opened under a confirmation number and the
/// browser is sent to the page that shows it.
pub fn authorize(remote: &Remote, addresses: &Addresses, settings: &Settings, query: &str) -> Reply {
    let lang = Lang::of(settings);
    let cannot = |status: u16, en: &str, ko: &str| {
        Reply::html(status, page::cannot_begin(lang, lang.pick(en, ko))).with("cache-control", "no-store")
    };
    let Some(asked) = fields(query.as_bytes()) else {
        return cannot(
            400,
            "The app's request is not one tenawa can read.",
            "앱이 보낸 요청을 tenawa 가 읽을 수 없습니다.",
        );
    };
    let field = |key: &str| asked.get(key).map(String::as_str);

    // Who asks, and where the answer goes. Until both are certain nothing
    // is sent anywhere: the answer stays on this page.
    let client = match field("client_id") {
        Some(id) => remote.store().login_client(id),
        None => Ok(None),
    };
    let client = match client {
        Ok(Some(client)) => client,
        Ok(None) => {
            return cannot(
                400,
                "This app is not registered with tenawa on this computer. Remove the connection in the app and add it again.",
                "이 앱은 이 컴퓨터의 tenawa 에 등록되어 있지 않습니다. 앱에서 연결을 지우고 다시 추가하세요.",
            );
        }
        Err(error) => {
            remote.store_failure(&error);
            return cannot(
                500,
                "tenawa failed on its own side on this computer.",
                "이 컴퓨터의 tenawa 쪽에서 문제가 생겼습니다.",
            );
        }
    };
    let return_to = match field("redirect_uri") {
        Some(asked) => client.redirect_uris.iter().find(|registered| registered.as_str() == asked),
        None if client.redirect_uris.len() == 1 => client.redirect_uris.first(),
        None => None,
    };
    let Some(return_to) = return_to else {
        return cannot(
            400,
            "The address this app wants to return to is not one it registered. Nothing was sent there.",
            "이 앱이 돌아가려는 주소는 등록한 주소가 아닙니다. 그 주소로는 아무것도 보내지 않았습니다.",
        );
    };

    // From here on the app is told what is wrong with its request.
    let state = field("state");
    if state.is_some_and(|state| state.len() > MAX_STATE_CHARS) {
        return back_with_error(addresses, return_to, None, "invalid_request", "`state` is too long.");
    }
    let back = |error: &str, why: &str| back_with_error(addresses, return_to, state, error, why);
    if field("response_type") != Some("code") {
        return back("unsupported_response_type", "Only `response_type=code` is supported.");
    }
    let Some(challenge) = field("code_challenge").filter(|challenge| secret::is_challenge(challenge)) else {
        return back("invalid_request", "A `code_challenge` is required (PKCE).");
    };
    if field("code_challenge_method") != Some("S256") {
        return back("invalid_request", "`code_challenge_method` must be `S256`.");
    }
    let asked_for = match field("resource") {
        Some(resource) if addresses.is_this_resource(resource) => addresses.mcp(),
        Some(_) => return back("invalid_target", "`resource` is not the address of this MCP server."),
        None => addresses.mcp(),
    };

    let ask = Ask::Login(LoginAsk {
        client: client.id.clone(),
        app: clean_name(&client.name).unwrap_or_else(|| NAMELESS_APP.to_string()),
        return_to: return_to.clone(),
        asked_for,
        state: state.map(str::to_string),
        challenge: challenge.to_string(),
    });
    let lifetime = seconds(settings.login.request_ttl_s);
    match remote.approvals().open(ask, lifetime, remote.now()) {
        // Nothing is written to the log here: anyone can open requests, and
        // the log must not grow with them. `tenawa pending` shows them.
        Ok(Opened::Waits { ticket, .. }) => {
            let to = format!("{}?ticket={ticket}", addresses.endpoint(WAIT_PATH));
            Reply::go(303, to).with("cache-control", "no-store")
        }
        Ok(Opened::Full) => {
            Reply::html(503, page::busy(lang)).with("retry-after", "60").with("cache-control", "no-store")
        }
        Ok(Opened::TooManyOfAsker) => {
            Reply::html(429, page::busy_app(lang)).with("retry-after", "60").with("cache-control", "no-store")
        }
        Err(_) => cannot(
            500,
            "tenawa failed on its own side on this computer.",
            "이 컴퓨터의 tenawa 쪽에서 문제가 생겼습니다.",
        ),
    }
}

/// `GET /oauth/wait?ticket=...`: the page of one waiting request. It shows
/// the number until the person has decided, and then sends the browser
/// back to the app, once.
pub fn wait(remote: &Remote, addresses: &Addresses, settings: &Settings, query: &str) -> Reply {
    let lang = Lang::of(settings);
    let asked = fields(query.as_bytes()).unwrap_or_default();
    let ticket = asked.get("ticket").map(String::as_str);
    let now = remote.now();
    let page = match ticket {
        Some(ticket) => remote.approvals().page(ticket, &addresses.mcp(), now),
        None => Ok(Page::Gone),
    };
    let reply = match page {
        Ok(Page::Wait(waiting)) => {
            // (Only a login has a page: the list hands none out for
            // anything else.)
            let app = match &waiting.ask {
                Ask::Login(login) => login.app.clone(),
                Ask::Join(join) => join.host.clone(),
            };
            let look_again =
                format!("{}?ticket={}", addresses.endpoint(WAIT_PATH), ticket.unwrap_or_default());
            let seconds = waiting.expires_at.signed_duration_since(now).num_seconds().max(0);
            let minutes = (seconds + 59) / 60;
            Reply::html(200, page::waiting(lang, &app, &shown(&waiting.number), &look_again, minutes))
        }
        Ok(Page::Leave { to }) => Reply::go(302, to),
        Ok(Page::Left(outcome)) => Reply::html(200, page::left(lang, outcome)),
        Ok(Page::Gone) => Reply::html(410, page::gone(lang)),
        Err(_) => Reply::html(
            500,
            page::cannot_begin(
                lang,
                lang.pick(
                    "tenawa failed on its own side on this computer.",
                    "이 컴퓨터의 tenawa 쪽에서 문제가 생겼습니다.",
                ),
            ),
        ),
    };
    reply.with("cache-control", "no-store")
}

/// The tokens as the app gets them (RFC 6749, section 5.1). `issued` is
/// the moment they were issued at.
fn granted(tokens: &LoginTokens, issued: DateTime<Utc>) -> Reply {
    let expires_in = tokens.access_expires_at.signed_duration_since(issued).num_seconds().max(0);
    Reply::json(
        200,
        json!({
            "access_token": tokens.access.expose(),
            "token_type": "Bearer",
            "expires_in": expires_in,
            "refresh_token": tokens.refresh.expose(),
        }),
    )
    .with("cache-control", "no-store")
    .with("pragma", "no-cache")
}

/// How long the tokens of a login live, by the settings.
pub fn lifetimes(settings: &Settings) -> TokenLifetimes {
    TokenLifetimes {
        access: seconds(settings.login.access_ttl_s),
        refresh: seconds(settings.login.refresh_ttl_s),
        retry_grace: TimeDelta::seconds(RETRY_GRACE_S),
    }
}

/// `POST /oauth/token`: exchange an authorization code for tokens, or
/// renew them with a refresh token.
pub fn token(remote: &Remote, addresses: &Addresses, settings: &Settings, body: &[u8]) -> Reply {
    let Some(asked) = fields(body) else {
        return refusal(400, "invalid_request", "The request is not a form tenawa can read.");
    };
    let field = |key: &str| asked.get(key).map(String::as_str);
    let now = remote.now();

    // Who asks. A registered app is counted by itself; everything else
    // shares one bound.
    let client = match field("client_id") {
        Some(id) => match remote.store().login_client(id) {
            Ok(client) => client,
            Err(error) => {
                remote.store_failure(&error);
                return own_failure();
            }
        },
        None => None,
    };
    if let Err(retry_after_s) =
        remote.limits().token_try(client.as_ref().map(|client| client.id.as_str()), now)
    {
        return slow_down(retry_after_s, "Too many token requests; try again later.");
    }
    let Some(client) = client else {
        return refusal(400, "invalid_client", "`client_id` is not an app registered here.");
    };
    if field("resource").is_some_and(|resource| !addresses.is_this_resource(resource)) {
        return refusal(400, "invalid_target", "`resource` is not the address of this MCP server.");
    }
    let invalid_grant = || refusal(400, "invalid_grant", "The code or token is not valid (any more).");

    match field("grant_type") {
        Some("authorization_code") => {
            let (Some(code), Some(verifier)) = (field("code"), field("code_verifier")) else {
                return refusal(400, "invalid_request", "`code` and `code_verifier` are required.");
            };
            let return_to = field("redirect_uri");
            match remote.approvals().redeem(code, &client.id, verifier, return_to, now) {
                Redeemed::Connection(connection) => {
                    match remote.store().issue_login_tokens(
                        &connection.id,
                        &client.id,
                        lifetimes(settings),
                        now,
                    ) {
                        Ok(Some(tokens)) => {
                            remote.say(&format!("connection {} collected its login", connection.id));
                            granted(&tokens, now)
                        }
                        // Revoked between the approval and now.
                        Ok(None) => invalid_grant(),
                        Err(error) => {
                            remote.store_failure(&error);
                            own_failure()
                        }
                    }
                }
                Redeemed::Replayed { connection } => {
                    remote.revoke_quietly(&connection);
                    remote.say(&format!(
                        "connection {connection} was removed: its authorization code was presented a second time"
                    ));
                    invalid_grant()
                }
                Redeemed::Refused => invalid_grant(),
            }
        }
        Some("refresh_token") => {
            let Some(presented) = field("refresh_token") else {
                return refusal(400, "invalid_request", "`refresh_token` is required.");
            };
            match remote.store().renew_login_tokens(presented, &client.id, lifetimes(settings), now) {
                Ok(Renewal::Renewed { tokens, .. }) => granted(&tokens, now),
                Ok(Renewal::Refused) => invalid_grant(),
                Ok(Renewal::Reused { connection }) => {
                    remote.say(&format!(
                        "connection {} was removed: a refresh token that had been replaced was presented again",
                        connection.id
                    ));
                    invalid_grant()
                }
                Err(error) => {
                    remote.store_failure(&error);
                    own_failure()
                }
            }
        }
        _ => refusal(
            400,
            "unsupported_grant_type",
            "Only `authorization_code` and `refresh_token` are supported.",
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_address_to_return_to_is_https_or_the_apps_own_computer() {
        for good in [
            "https://chat.example/back",
            "https://chat.example:8443/back?x=1&y=2",
            "https://chat.example",
            "http://localhost:53211/callback",
            "http://127.0.0.1:53211/callback",
            "http://127.0.0.1/callback",
            "http://[::1]:53211/callback",
        ] {
            assert!(is_return_address(good), "{good}");
        }
        let long = format!("https://chat.example/{}", "p".repeat(MAX_ADDRESS_CHARS));
        let cases = [
            ("another scheme", "ftp://chat.example/back"),
            ("an app's own scheme", "myapp://back"),
            ("a script", "javascript:alert(1)"),
            ("data", "data:text/html,x"),
            ("no scheme", "chat.example/back"),
            ("plain http to another computer", "http://chat.example/back"),
            (
                "plain http to a name that only starts like this computer",
                "http://localhost.evil.example/back",
            ),
            ("plain http with this computer as the user name", "http://localhost@evil.example/back"),
            ("a fragment", "https://chat.example/back#frag"),
            ("a user name", "https://user@chat.example/back"),
            ("a password", "https://user:pw@chat.example/back"),
            ("no host", "https:///back"),
            ("a host of dots", "https://.../back"),
            ("a port that is none", "https://chat.example:abc/back"),
            ("an empty port", "https://chat.example:/back"),
            ("a port too long", "https://chat.example:123456/back"),
            ("a blank", "https://chat.example/ba ck"),
            ("a line break", "https://chat.example/back\nLocation: x"),
            ("a backslash", "https://chat.example\\@evil.example/back"),
            ("markup", "https://chat.example/<script>"),
            ("a quote", "https://chat.example/\"x"),
            ("not ASCII", "https://chät.example/back"),
            ("too long", long.as_str()),
            ("nothing", ""),
        ];
        for (what, bad) in cases {
            assert!(!is_return_address(bad), "{what}: {bad}");
        }
        let longest = format!("https://chat.example/{}", "p".repeat(MAX_ADDRESS_CHARS - 21));
        assert_eq!(longest.len(), MAX_ADDRESS_CHARS);
        assert!(is_return_address(&longest));
    }

    #[test]
    fn a_form_has_each_field_once_and_not_too_many() {
        let read = fields(b"a=1&b=two+words&c=%26").unwrap();
        assert_eq!(read.get("b").map(String::as_str), Some("two words"));
        assert_eq!(read.get("c").map(String::as_str), Some("&"));
        assert_eq!(fields(b"").unwrap().len(), 0);
        assert_eq!(fields(b"a=1&a=2"), None, "a field given twice");
        let many = |count: usize| (0..count).map(|index| format!("f{index}=x")).collect::<Vec<_>>().join("&");
        assert_eq!(fields(many(MAX_FIELDS).as_bytes()).unwrap().len(), MAX_FIELDS);
        assert_eq!(fields(many(MAX_FIELDS + 1).as_bytes()), None);
    }

    #[test]
    fn the_descriptions_name_no_outside_identity_provider_and_no_client_secret() {
        let addresses = Addresses::new(&Settings::default(), "127.0.0.1:4100".parse().unwrap());
        let resource = resource_metadata(&addresses);
        let login = server_metadata(&addresses);
        let (Body::Json(resource), Body::Json(login)) = (&resource.body, &login.body) else {
            panic!("no JSON");
        };
        // This server is its own authorization server, and the only one.
        assert_eq!(resource["authorization_servers"], json!([addresses.mcp()]));
        assert_eq!(login["issuer"], addresses.mcp());
        assert_eq!(login["token_endpoint_auth_methods_supported"], json!(["none"]));
        assert_eq!(login["code_challenge_methods_supported"], json!(["S256"]), "no `plain`");
        assert_eq!(login["grant_types_supported"], json!(["authorization_code", "refresh_token"]));
        let text = format!("{resource}{login}").to_lowercase();
        for foreign in ["google", "github", "accounts.", "openid", "client_secret", "password"] {
            assert!(!text.contains(foreign), "`{foreign}` in {text}");
        }
    }
}
