//! Helpers for the tests of the remote entrance: a small HTTP client that
//! plays the outside app (registration, authorization with PKCE, waiting on
//! the page, tokens, MCP calls), the inside channel for the test's own
//! questions, and a search for secrets in files and output.
//!
//! The HTTP and MCP parts also build on Windows, where the inside channel is no Unix socket and the
//! tests of the service ask it through the command line.
//!
//! The client talks to `127.0.0.1` only. When the service advertises an
//! outside address, the client keeps the address's host in the `Host`
//! header, the way a tunnel in front of the service would.
#![allow(dead_code, clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
#[cfg(unix)]
use std::io::{BufRead, BufReader};
use std::io::{Read, Write};
use std::net::{SocketAddr, TcpStream};
#[cfg(unix)]
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};
use tenawa_testkit::EngineSpace;

/// How long a test waits for something that should happen promptly.
pub const PATIENCE: Duration = Duration::from_secs(20);

/// How long a connect is tried again while this computer has no local port to give.
const PORTS_COME_BACK: Duration = Duration::from_secs(2);

/// `connect`, tried again while it answers that no local address can be given (`AddrNotAvailable`: seen when
/// several full checks ran side by side, 2026-12-26). Nothing was sent then, so the service saw nothing of the
/// try. Every other error, and this one after [`PORTS_COME_BACK`], is the answer.
pub fn with_a_port<T>(mut connect: impl FnMut() -> std::io::Result<T>) -> std::io::Result<T> {
    let until = Instant::now() + PORTS_COME_BACK;
    loop {
        match connect() {
            Err(error) if error.kind() == std::io::ErrorKind::AddrNotAvailable && Instant::now() < until => {
                std::thread::sleep(Duration::from_millis(200));
            }
            answer => return answer,
        }
    }
}

/// The outside address the tests configure. Nothing ever connects to it.
pub const OUTSIDE: &str = "https://tenawa.test";

/// Settings for a test service without an outside address: `more` (keys of
/// the top first, then tables), and the entrance switched on, on a port the
/// operating system chooses.
pub fn settings(more: &str) -> String {
    format!("{more}\n[remote]\nport = 0\nenabled = true\n")
}

/// Settings with the outside address configured, which by itself makes the
/// entrance listen (on a port the operating system chooses).
pub fn outside_settings(more: &str) -> String {
    format!("{more}\n[remote]\nport = 0\n\n[outside]\naddress = \"{OUTSIDE}\"\nmade_by = \"manual\"\n")
}

/// Ask the service of the space for one operation of the inside channel.
#[cfg(unix)]
pub fn inside(space: &EngineSpace, op: &str, params: Value) -> Value {
    let mut stream = UnixStream::connect(space.data_dir().join("service.sock")).unwrap();
    stream.set_read_timeout(Some(PATIENCE)).unwrap();
    stream.write_all(format!("{}\n", json!({"op": op, "params": params})).as_bytes()).unwrap();
    let mut line = String::new();
    BufReader::new(stream).read_line(&mut line).unwrap();
    serde_json::from_str(&line).unwrap_or_else(|error| panic!("no answer to `{op}` ({error}): `{line}`"))
}

/// Where the remote entrance of the space's service listens.
#[cfg(unix)]
pub fn entrance(space: &EngineSpace) -> SocketAddr {
    let started = Instant::now();
    loop {
        let answer = inside(space, "remote", json!({}));
        if let Some(listening) = answer["result"]["listening"].as_str() {
            return listening.parse().unwrap();
        }
        assert!(started.elapsed() < PATIENCE, "the remote entrance never listened: {answer}");
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// One HTTP answer.
#[derive(Clone)]
pub struct Answer {
    pub status: u16,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
}

/// An answer in a failure text: its status, its headers, the length of its body and the body as text, all of it
/// with keys, tokens and tickets hidden. (A body printed as byte numbers would pass every scrub.)
impl std::fmt::Debug for Answer {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let hide = tenawa_testkit::scrub::Hide::for_a_public_log_of_this_process();
        write!(
            formatter,
            "status {} headers {} body of {} bytes: {}",
            self.status,
            hide.text(&format!("{:?}", self.headers)),
            self.body.len(),
            hide.text(&self.text())
        )
    }
}

impl Answer {
    /// The value of a header (names compare without case).
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers.iter().find(|(key, _)| key.eq_ignore_ascii_case(name)).map(|(_, value)| value.as_str())
    }

    pub fn text(&self) -> String {
        String::from_utf8_lossy(&self.body).into_owned()
    }

    /// The body as JSON. An event stream gives the data of its last event.
    pub fn json(&self) -> Value {
        let text = self.text();
        if self.header("content-type").is_some_and(|kind| kind.starts_with("text/event-stream")) {
            let data = text.lines().rev().find_map(|line| line.strip_prefix("data:")).unwrap_or_default();
            return serde_json::from_str(data.trim())
                .unwrap_or_else(|error| panic!("no JSON ({error}) in `{text}`"));
        }
        serde_json::from_str(&text)
            .unwrap_or_else(|error| panic!("no JSON ({error}) in status {} `{text}`", self.status))
    }
}

/// The HTTP client of the tests: one connection per request.
#[derive(Debug, Clone)]
pub struct Http {
    /// Where the entrance listens.
    pub address: SocketAddr,
    /// The `Host` the requests name.
    pub host: String,
}

impl Http {
    /// A client that names the entrance's own loopback address.
    pub fn to(address: SocketAddr) -> Http {
        Http { address, host: address.to_string() }
    }

    /// A client that names the host of the outside address, like a tunnel.
    pub fn through_tunnel(address: SocketAddr) -> Http {
        Http { address, host: OUTSIDE.trim_start_matches("https://").to_string() }
    }

    /// The path of an address the service advertised, checked to be one of
    /// this client's host.
    pub fn path_of(&self, advertised: &str) -> String {
        for origin in [format!("https://{}", self.host), format!("http://{}", self.host)] {
            if let Some(path) = advertised.strip_prefix(&origin) {
                return if path.is_empty() { "/".to_string() } else { path.to_string() };
            }
        }
        panic!("`{advertised}` is not an address of {}", self.host);
    }

    /// Send raw bytes and read everything that comes back.
    pub fn raw(&self, bytes: &[u8]) -> Vec<u8> {
        let mut stream = with_a_port(|| TcpStream::connect_timeout(&self.address, PATIENCE)).unwrap();
        stream.set_read_timeout(Some(PATIENCE)).unwrap();
        stream.set_write_timeout(Some(PATIENCE)).unwrap();
        // The service may answer and hang up before everything is sent.
        let _ = stream.write_all(bytes);
        let mut answer = Vec::new();
        let _ = stream.read_to_end(&mut answer);
        answer
    }

    /// One request, answered.
    pub fn request(&self, method: &str, path: &str, headers: &[(&str, &str)], body: &[u8]) -> Answer {
        let mut head = format!("{method} {path} HTTP/1.1\r\nConnection: close\r\n");
        if !headers.iter().any(|(name, _)| name.eq_ignore_ascii_case("host")) {
            head.push_str(&format!("Host: {}\r\n", self.host));
        }
        for (name, value) in headers {
            head.push_str(&format!("{name}: {value}\r\n"));
        }
        if !body.is_empty() || method == "POST" {
            head.push_str(&format!("Content-Length: {}\r\n", body.len()));
        }
        head.push_str("\r\n");
        let mut bytes = head.into_bytes();
        bytes.extend_from_slice(body);
        parse(&self.raw(&bytes)).unwrap_or_else(|| panic!("no HTTP answer to {method} {path}"))
    }

    pub fn get(&self, path: &str) -> Answer {
        self.request("GET", path, &[], b"")
    }

    pub fn post_json(&self, path: &str, body: &Value) -> Answer {
        self.request("POST", path, &[("Content-Type", "application/json")], body.to_string().as_bytes())
    }

    pub fn post_form(&self, path: &str, fields: &[(&str, &str)]) -> Answer {
        let body = form(fields);
        self.request("POST", path, &[("Content-Type", "application/x-www-form-urlencoded")], body.as_bytes())
    }
}

/// Fields as a form or a query.
pub fn form(fields: &[(&str, &str)]) -> String {
    let mut encoded = form_urlencoded::Serializer::new(String::new());
    for (key, value) in fields {
        encoded.append_pair(key, value);
    }
    encoded.finish()
}

/// The value of `key` in the query of an address.
pub fn query_value(address: &str, key: &str) -> Option<String> {
    let (_, query) = address.split_once('?')?;
    form_urlencoded::parse(query.as_bytes())
        .find(|(name, _)| name == key)
        .map(|(_, value)| value.into_owned())
}

/// Read an HTTP answer: status, headers, and the body with a chunked
/// transfer undone. `None` when the bytes are no answer.
pub fn parse(bytes: &[u8]) -> Option<Answer> {
    let end = bytes.windows(4).position(|window| window == b"\r\n\r\n")?;
    let head = std::str::from_utf8(&bytes[..end]).ok()?;
    let mut lines = head.split("\r\n");
    let status = lines.next()?.split(' ').nth(1)?.parse().ok()?;
    let headers: Vec<(String, String)> = lines
        .filter_map(|line| line.split_once(':'))
        .map(|(name, value)| (name.trim().to_string(), value.trim().to_string()))
        .collect();
    let rest = &bytes[end + 4..];
    let chunked = headers
        .iter()
        .any(|(name, value)| name.eq_ignore_ascii_case("transfer-encoding") && value.contains("chunked"));
    let body = if chunked { unchunk(rest) } else { rest.to_vec() };
    Some(Answer { status, headers, body })
}

fn unchunk(mut bytes: &[u8]) -> Vec<u8> {
    let mut body = Vec::new();
    while let Some(line_end) = bytes.windows(2).position(|window| window == b"\r\n") {
        let size = std::str::from_utf8(&bytes[..line_end]).ok().and_then(|line| {
            usize::from_str_radix(line.split(';').next().unwrap_or_default().trim(), 16).ok()
        });
        let Some(size) = size.filter(|size| *size > 0) else { break };
        let start = line_end + 2;
        if bytes.len() < start + size {
            body.extend_from_slice(&bytes[start..]);
            break;
        }
        body.extend_from_slice(&bytes[start..start + size]);
        bytes = bytes.get(start + size + 2..).unwrap_or_default();
    }
    body
}

/// A code verifier of the right shape and its `S256` challenge.
pub fn pkce(seed: &str) -> (String, String) {
    let seed: String = seed.chars().map(|c| if c.is_ascii_alphanumeric() { c } else { '-' }).collect();
    let verifier: String =
        format!("{seed}-verifier-0123456789-abcdefghijklmnopqrstuvwxyz-ABCDEF").chars().take(64).collect();
    let challenge = URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes()));
    (verifier, challenge)
}

/// What the page of a waiting request did when it was looked at.
#[derive(Debug, Clone)]
pub enum Looked {
    /// It still shows this confirmation number (digits and dash).
    Waiting(String),
    /// It sent the browser on to this address.
    SentOn(String),
    /// Anything else.
    Other(Answer),
}

/// The tokens an app got.
#[derive(Debug, Clone)]
pub struct Tokens {
    pub access: String,
    pub refresh: String,
    pub expires_in: i64,
}

/// An outside app: registered, and able to go through the login.
#[derive(Debug, Clone)]
pub struct App {
    pub http: Http,
    /// The MCP address the service told the app (also issuer and resource).
    pub mcp_address: String,
    pub metadata: Value,
    pub client_id: String,
    pub redirect: String,
    pub verifier: String,
    pub challenge: String,
    pub state: String,
}

impl App {
    /// Find out how to log in, the way an app does: from the 401 of the MCP
    /// address to the description of the resource to the description of
    /// the login. Returns `(resource description, login description)`.
    pub fn discover(http: &Http) -> (Value, Value) {
        let refused = http.request("POST", "/", &[("Content-Type", "application/json")], b"{}");
        assert_eq!(refused.status, 401, "{}", refused.text());
        let challenge = refused.header("www-authenticate").expect("no WWW-Authenticate header");
        let described_at = challenge
            .split("resource_metadata=\"")
            .nth(1)
            .and_then(|rest| rest.split('"').next())
            .unwrap_or_else(|| panic!("no resource_metadata in `{challenge}`"));
        let resource = http.get(&http.path_of(described_at));
        assert_eq!(resource.status, 200, "{}", resource.text());
        let resource = resource.json();
        let issuer = resource["authorization_servers"][0].as_str().unwrap().to_string();
        let issuer_path = http.path_of(&issuer);
        let well_known =
            format!("/.well-known/oauth-authorization-server{}", issuer_path.trim_end_matches('/'));
        let login = http.get(&well_known);
        assert_eq!(login.status, 200, "{}", login.text());
        (resource, login.json())
    }

    /// Discover and register an app named `name` that returns to `redirect`.
    pub fn register(http: &Http, name: &str, redirect: &str) -> App {
        let (resource, metadata) = App::discover(http);
        let registration = http.post_json(
            &http.path_of(metadata["registration_endpoint"].as_str().unwrap()),
            &json!({"client_name": name, "redirect_uris": [redirect], "token_endpoint_auth_method": "none",
                "grant_types": ["authorization_code", "refresh_token"], "response_types": ["code"]}),
        );
        assert_eq!(registration.status, 201, "{}", registration.text());
        let (verifier, challenge) = pkce(name);
        App {
            http: http.clone(),
            mcp_address: resource["resource"].as_str().unwrap().to_string(),
            metadata,
            client_id: registration.json()["client_id"].as_str().unwrap().to_string(),
            redirect: redirect.to_string(),
            verifier,
            challenge,
            state: format!("state-of-{name}"),
        }
    }

    fn endpoint(&self, name: &str) -> String {
        self.http.path_of(self.metadata[name].as_str().unwrap())
    }

    /// The authorization request with these fields changed or added.
    pub fn authorize_with(&self, changed: &[(&str, &str)]) -> Answer {
        let mut fields: Vec<(&str, &str)> = vec![
            ("response_type", "code"),
            ("client_id", &self.client_id),
            ("redirect_uri", &self.redirect),
            ("code_challenge", &self.challenge),
            ("code_challenge_method", "S256"),
            ("state", &self.state),
            ("resource", &self.mcp_address),
        ];
        for (key, value) in changed {
            fields.retain(|(name, _)| name != key);
            if !value.is_empty() {
                fields.push((key, value));
            }
        }
        self.http.get(&format!("{}?{}", self.endpoint("authorization_endpoint"), form(&fields)))
    }

    /// Open the browser on the authorization address: returns the path of
    /// the page that waits and the confirmation number it shows.
    pub fn open_page(&self) -> (String, String) {
        let sent = self.authorize_with(&[]);
        assert_eq!(sent.status, 303, "{}", sent.text());
        let page = self.http.path_of(sent.header("location").expect("no page to go to"));
        match self.look(&page) {
            Looked::Waiting(number) => (page, number),
            other => panic!("the page does not wait: {other:?}"),
        }
    }

    /// Look at the page of a waiting request, as its own refresh does.
    pub fn look(&self, page: &str) -> Looked {
        let answer = self.http.get(page);
        if matches!(answer.status, 302 | 303) {
            return Looked::SentOn(answer.header("location").unwrap_or_default().to_string());
        }
        let text = answer.text();
        match (
            answer.status,
            text.split("<p class=\"number\">").nth(1).and_then(|rest| rest.split('<').next()),
        ) {
            (200, Some(number)) => Looked::Waiting(number.to_string()),
            _ => Looked::Other(answer),
        }
    }

    /// Look at the page until it sends the browser on; the address it sent
    /// it to.
    pub fn follow(&self, page: &str) -> String {
        let started = Instant::now();
        loop {
            match self.look(page) {
                Looked::SentOn(to) => return to,
                Looked::Waiting(_) => {}
                Looked::Other(answer) => panic!("the page gave up: {} {}", answer.status, answer.text()),
            }
            assert!(started.elapsed() < PATIENCE, "the page never went on");
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    /// The token request for an authorization code, with these fields
    /// changed or added.
    pub fn exchange_with(&self, code: &str, changed: &[(&str, &str)]) -> Answer {
        let mut fields: Vec<(&str, &str)> = vec![
            ("grant_type", "authorization_code"),
            ("code", code),
            ("code_verifier", &self.verifier),
            ("client_id", &self.client_id),
            ("redirect_uri", &self.redirect),
            ("resource", &self.mcp_address),
        ];
        for (key, value) in changed {
            fields.retain(|(name, _)| name != key);
            if !value.is_empty() {
                fields.push((key, value));
            }
        }
        self.http.post_form(&self.endpoint("token_endpoint"), &fields)
    }

    /// Exchange an authorization code for tokens.
    pub fn exchange(&self, code: &str) -> Tokens {
        let answer = self.exchange_with(code, &[]);
        assert_eq!(answer.status, 200, "{}", answer.text());
        tokens_of(&answer)
    }

    /// The token request for a renewal.
    pub fn renew(&self, refresh: &str) -> Answer {
        self.renew_with(refresh, &[])
    }

    /// The token request for a renewal with these fields added.
    pub fn renew_with(&self, refresh: &str, more: &[(&str, &str)]) -> Answer {
        let mut fields =
            vec![("grant_type", "refresh_token"), ("refresh_token", refresh), ("client_id", &self.client_id)];
        fields.extend_from_slice(more);
        self.http.post_form(&self.endpoint("token_endpoint"), &fields)
    }
}

/// The tokens of a successful token answer.
pub fn tokens_of(answer: &Answer) -> Tokens {
    let body = answer.json();
    assert_eq!(body["token_type"], "Bearer", "{body}");
    Tokens {
        access: body["access_token"].as_str().unwrap().to_string(),
        refresh: body["refresh_token"].as_str().unwrap().to_string(),
        expires_in: body["expires_in"].as_i64().unwrap(),
    }
}

/// An MCP client over HTTP with a bearer token, speaking the protocol
/// revision that needs no `initialize` (every request says who asks).
#[derive(Debug, Clone)]
pub struct Mcp {
    pub http: Http,
    pub token: String,
}

pub const PROTOCOL: &str = "2026-07-28";

impl Mcp {
    pub fn new(http: &Http, token: &str) -> Mcp {
        Mcp { http: http.clone(), token: token.to_string() }
    }

    /// One JSON-RPC request, as the raw HTTP answer.
    pub fn send(&self, method: &str, mut params: Value, name: Option<&str>) -> Answer {
        params["_meta"] = json!({
            "io.modelcontextprotocol/protocolVersion": PROTOCOL,
            "io.modelcontextprotocol/clientInfo": {"name": "tenawa-test", "version": "0"},
            "io.modelcontextprotocol/clientCapabilities": {},
        });
        let body = json!({"jsonrpc": "2.0", "id": 1, "method": method, "params": params}).to_string();
        let bearer = format!("Bearer {}", self.token);
        let mut headers = vec![
            ("Content-Type", "application/json"),
            ("Accept", "application/json, text/event-stream"),
            ("MCP-Protocol-Version", PROTOCOL),
            ("Mcp-Method", method),
            ("Authorization", bearer.as_str()),
        ];
        if let Some(name) = name {
            headers.push(("Mcp-Name", name));
        }
        self.http.request("POST", "/", &headers, body.as_bytes())
    }

    /// The names of the listed tools.
    pub fn tools(&self) -> Vec<String> {
        let answer = self.send("tools/list", json!({}), None);
        assert_eq!(answer.status, 200, "{}", answer.text());
        let listed = answer.json();
        let tools = listed["result"]["tools"].as_array().unwrap_or_else(|| panic!("no tool list: {listed}"));
        tools.iter().map(|tool| tool["name"].as_str().unwrap().to_string()).collect()
    }

    /// Call a tool: `(is an error, the structured content)`.
    pub fn call(&self, tool: &str, arguments: Value) -> (bool, Value) {
        let answer = self.send("tools/call", json!({"name": tool, "arguments": arguments}), Some(tool));
        assert_eq!(answer.status, 200, "{}", answer.text());
        let body = answer.json();
        let result = &body["result"];
        assert!(result.is_object(), "no result: {body}");
        (result["isError"] == true, result["structuredContent"].clone())
    }
}

/// Every file below `folders`.
pub fn files_under(folders: &[PathBuf]) -> Vec<PathBuf> {
    let mut files = Vec::new();
    let mut pending: Vec<PathBuf> = folders.to_vec();
    while let Some(folder) = pending.pop() {
        let Ok(entries) = std::fs::read_dir(&folder) else { continue };
        for entry in entries {
            let path = entry.unwrap().path();
            if path.is_dir() {
                pending.push(path);
            } else if path.is_file() {
                files.push(path);
            }
        }
    }
    files
}

/// Whether `needle` is in `haystack`.
pub fn contains(haystack: &[u8], needle: &[u8]) -> bool {
    !needle.is_empty() && haystack.windows(needle.len()).any(|window| window == needle)
}

/// The part of a secret that is random (after its recognizable prefix): if
/// even that is found somewhere, the secret was written there.
pub fn random_part(secret: &str) -> &str {
    let part = secret.rsplit('_').next().unwrap_or(secret);
    assert!(part.len() >= 32, "`{secret}` has no long random part");
    part
}

/// Assert that none of `secrets` is in any file below `folders` or in
/// `output`.
pub fn assert_nowhere(secrets: &[(&str, &str)], folders: &[PathBuf], output: &str) {
    let files = files_under(folders);
    assert!(!files.is_empty(), "there are no files to look through");
    for (what, secret) in secrets {
        let needle = random_part(secret).as_bytes();
        for path in &files {
            let bytes = std::fs::read(path).unwrap_or_default();
            assert!(!contains(&bytes, needle), "{what} was written to {}", path.display());
        }
        assert!(!contains(output.as_bytes(), needle), "{what} is in the service's output:\n{output}");
    }
}

/// The folders tenawa writes into in a space.
pub fn tenawa_folders(space: &EngineSpace) -> Vec<PathBuf> {
    vec![space.config_dir(), space.data_dir()]
}

/// The text of a file, or nothing.
pub fn read(path: &Path) -> String {
    std::fs::read_to_string(path).unwrap_or_default()
}
