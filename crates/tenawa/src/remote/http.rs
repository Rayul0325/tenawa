//! The listener of the remote entrance and the way every request takes.
//!
//! # Where it listens
//!
//! On `127.0.0.1` and nowhere else: [`loopback`] is the only place an
//! address to listen on is made, and it takes nothing but a port. The
//! settings can choose that port, and whether the entrance listens at all
//! ([`wanted`]); nothing more. On a computer that is joined to a main
//! computer the entrance stays closed: outside callers connect to the main
//! computer.
//!
//! # The way of a request
//!
//! 0. The settings as they are at this moment must not close the entrance
//!    ([`closed_by_choice`]): 503 otherwise.
//! 1. Its `Host` must be the outside address's or one of this computer's
//!    own names, and its `Origin`, when a browser page sent it, one of the
//!    entrance's own or one the owner allowed: 403 otherwise. (A page of
//!    another site that points its name at `127.0.0.1` gets nowhere.)
//! 2. Its path leads to a route ([`Addresses::route`]): 404 otherwise.
//! 3. The login's endpoints answer without a token, within their bounds.
//!    The address of the line of joined computers ([`super::link`]) takes
//!    a message with the key of a joined computer, or a small one without
//!    a key that asks to join.
//!    The address of the stream of a transfer on that line
//!    ([`super::link::stream`]) takes the key of a joined computer and the
//!    number of a transfer that was ordered on it: both are settled before the
//!    body is read, and the body is bound by the transfer's own size and time,
//!    not by [`BODY_TIME`].
//!    The address of a file link ([`super::files`]) is its own key: its
//!    ticket is looked up, and what it opens is a page (`GET`, which uses
//!    nothing up), the file as a stream (`POST`, on a download link), or the
//!    receiving of a file (`PUT`, on an upload link: its body is read piece by
//!    piece, not collected, and is not bound by [`BODY_TIME`]). Its pages have
//!    headers of their own ([`file_page`]); an address that opens nothing is
//!    counted, and refused past a bound.
//! 4. The MCP address needs a bearer token that the store knows as a key or
//!    as the access token of an approved login: HTTP 401 otherwise, with
//!    the `WWW-Authenticate` header that names the description of this
//!    resource, so that an app can find out how to log in. Only then is the
//!    body read, the caller attached and the request handed to the MCP
//!    server.
//!
//! Nothing of a request is written to the log: no address, no header, no
//! body.

use super::Remote;
use super::address::{Addresses, Route};
use super::files::{self, Served};
use super::limits::{
    ANSWER_AFTER_LIFE, BODY_TIME, CONNECTION_LIFE, HEAD_TIME, MAX_BEARER_CHARS, MAX_CONNECTIONS,
    MAX_HEAD_BYTES, MAX_MCP_BYTES, MAX_REGISTER_BYTES, MAX_TOKEN_BYTES,
};
use super::link;
use super::login::{self, Body, Reply};
use super::page;
use super::server::{Admitted, RemoteServer, caller_for, unauthorized};
use crate::assemble::longest_call;
use crate::job::{Shutdown, finish_calls};
use crate::upkeep::Log;
use bytes::Bytes;
use http::header::{
    ALLOW, AUTHORIZATION, CACHE_CONTROL, CONNECTION, CONTENT_DISPOSITION, CONTENT_TYPE, HOST, HeaderName,
    ORIGIN, RETRY_AFTER, WWW_AUTHENTICATE,
};
use http::request::Parts;
use http::{HeaderMap, HeaderValue, Method, Request, Response, StatusCode};
use http_body_util::combinators::BoxBody;
use http_body_util::{BodyExt, Full, LengthLimitError, Limited};
use hyper::body::Incoming;
use hyper::server::conn::http1;
use hyper::service::service_fn;
use hyper_util::rt::{TokioIo, TokioTimer};
use rmcp::transport::streamable_http_server::session::never::NeverSessionManager;
use rmcp::transport::streamable_http_server::{StreamableHttpServerConfig, StreamableHttpService};
use std::convert::Infallible;
use std::net::{Ipv4Addr, SocketAddr};
use std::sync::Arc;
use std::time::Duration;
use tenawa_store::{Role, Settings};
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::net::TcpListener;
use tokio::sync::Semaphore;
use tokio::task::JoinSet;

/// How often what has run out is forgotten.
const SWEEP_EVERY: Duration = Duration::from_secs(20);
/// How long to wait before trying again to listen.
const LISTEN_AGAIN: Duration = Duration::from_secs(15);
/// How often a closed entrance looks whether it is wanted now.
pub const LOOK_AGAIN: Duration = Duration::from_secs(2);
/// How often a listening entrance looks whether the settings close it.
/// (Requests are refused from the first one after the change; this is
/// only how long the port stays open.)
pub const CHECK_EVERY: Duration = Duration::from_secs(2);
/// How long requests in flight get to finish on shutdown.
const SHUTDOWN_GRACE: Duration = Duration::from_secs(5);

/// The header that carries the name of a file that is uploaded, written the
/// way `encodeURIComponent` does.
const FILE_NAME: HeaderName = HeaderName::from_static("x-file-name");

/// The header that carries the number of the transfer a joined computer
/// dials the stream of (no ticket and nothing made from one: see
/// [`tenawa_link::TRANSFER_HEADER`]).
const TRANSFER: HeaderName = HeaderName::from_static(tenawa_link::TRANSFER_HEADER);

/// What every answer of the entrance is.
pub type Answer = Response<BoxBody<Bytes, Infallible>>;

/// The one address the entrance ever listens on: this computer only,
/// whatever the settings say. They choose the port and nothing else.
pub fn loopback(port: u16) -> SocketAddr {
    SocketAddr::from((Ipv4Addr::LOCALHOST, port))
}

/// The job `remote`: listen while the entrance is wanted, answer, and end
/// when the service shuts down. Whether it is wanted is looked at again
/// and again: an entrance that is no longer wanted stops listening, and
/// one that is wanted again listens again.
pub async fn run(remote: Arc<Remote>, mut shutdown: Shutdown) {
    let entrance = Arc::new(Entrance::new(remote.clone()));
    loop {
        let Some(listener) = listen(&remote, &mut shutdown).await else { return };
        if !serve(&remote, &entrance, listener, &mut shutdown).await {
            return;
        }
    }
}

/// Answer on `listener` until the service shuts down (`false`) or the
/// settings close the entrance (`true`: a joined computer, or switched
/// off). Either way the listener is gone when this returns, and the
/// requests in flight have finished and answered.
async fn serve(
    remote: &Arc<Remote>,
    entrance: &Arc<Entrance>,
    listener: TcpListener,
    shutdown: &mut Shutdown,
) -> bool {
    // The connections of this time of listening end with it.
    let (close, closing) = Shutdown::new();
    let slots = Arc::new(Semaphore::new(MAX_CONNECTIONS));
    let mut connections = JoinSet::new();
    let mut sweep = tokio::time::interval(SWEEP_EVERY);
    let mut check = tokio::time::interval(CHECK_EVERY);
    let go_on = loop {
        // A connection is taken only when there is room for it: beyond the
        // bound they wait in the operating system's queue, not in memory.
        let next = async {
            let slot = slots.clone().acquire_owned().await.ok()?;
            Some((slot, listener.accept().await))
        };
        tokio::select! {
            () = shutdown.raised() => break false,
            _ = sweep.tick() => remote.sweep(),
            _ = check.tick() => {
                if remote.settings().is_ok_and(|settings| closed_by_choice(&settings).is_some()) {
                    break true;
                }
            }
            Some(_) = connections.join_next(), if !connections.is_empty() => {}
            next = next => match next {
                Some((slot, Ok((stream, _)))) => {
                    let (entrance, closing) = (entrance.clone(), closing.clone());
                    connections.spawn(async move {
                        converse(stream, entrance, closing).await;
                        drop(slot);
                    });
                }
                Some((_, Err(_))) => tokio::time::sleep(Duration::from_millis(200)).await,
                None => break false,
            },
        }
    };
    drop(listener);
    remote.set_bound(None);
    // Joined computers cannot get through now. That is not counted against
    // them until the entrance has decided what it does next (`listen`): at
    // once when it was closed by the settings, and by the service as it is
    // put together next when this one starts over.
    remote.entrance_closed();
    close.raise();
    let_go(connections, shutdown, remote.log()).await;
    go_on
}

/// What becomes of the connections of a listener that closed: no new
/// request is taken on any of them, and the calls in flight finish and
/// answer.
///
/// - The service stops: they get [`SHUTDOWN_GRACE`], and the service waits
///   for them that long.
/// - The service goes on (it puts itself together anew, or only the
///   entrance closed): they get as long as a call may take, on their own,
///   and nobody waits for them. The port is free at once.
async fn let_go(connections: JoinSet<()>, shutdown: &Shutdown, log: Log) {
    let stopping = shutdown.is_raised() && !shutdown.starts_over();
    if stopping {
        finish_calls(connections, SHUTDOWN_GRACE, None).await;
    } else {
        tokio::spawn(finish_calls(connections, longest_call(), Some(log)));
    }
}

/// Why the settings by themselves keep the entrance closed, if they do: a
/// computer joined to a main computer, or `remote.enabled = false`. This
/// is asked at every request and every few seconds while listening, and,
/// with the connection still being there, while a call of a connection is
/// open (`server::still_admitted`).
pub fn closed_by_choice(settings: &Settings) -> Option<Wanted> {
    if settings.role == Some(Role::Member) {
        return Some(Wanted::ClosedOnMember);
    }
    (settings.remote.enabled == Some(false)).then_some(Wanted::SwitchedOff)
}

/// Whether the entrance is to listen, by the settings and by whether any
/// connection exists.
///
/// - A computer joined to a main computer: never. Outside callers connect
///   to the main computer.
/// - `remote.enabled` chosen: as chosen.
/// - Not chosen: when there is something to serve, which is an outside
///   address or a connection. Until then nothing listens.
pub fn wanted(settings: &Settings, has_connections: bool) -> Wanted {
    if let Some(closed) = closed_by_choice(settings) {
        return closed;
    }
    let told_to = settings.remote.enabled == Some(true);
    if told_to || settings.outside.is_some() || has_connections {
        Wanted::Open
    } else {
        Wanted::NothingToServe
    }
}

/// What [`wanted`] says.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Wanted {
    Open,
    ClosedOnMember,
    SwitchedOff,
    NothingToServe,
}

impl Wanted {
    /// Why the entrance stays closed, for the service's log.
    fn why_closed(self) -> &'static str {
        match self {
            Wanted::Open => "",
            Wanted::ClosedOnMember => {
                "the remote MCP entrance stays closed: this computer is joined to a main computer, and outside callers connect there"
            }
            Wanted::SwitchedOff => {
                "the remote MCP entrance stays closed: `remote.enabled` is false in the settings"
            }
            Wanted::NothingToServe => {
                "the remote MCP entrance is closed until there is something to serve: an outside address, a key or an approved login"
            }
        }
    }
}

/// Start listening, as soon as the entrance is wanted. `None` when the
/// service shuts down first.
async fn listen(remote: &Remote, shutdown: &mut Shutdown) -> Option<TcpListener> {
    let mut said = None;
    loop {
        let has_connections = remote.store().connections().is_ok_and(|connections| !connections.is_empty());
        let mut wait = LISTEN_AGAIN;
        if let Ok(settings) = remote.settings() {
            let wanted = wanted(&settings, has_connections);
            if wanted == Wanted::Open {
                let address = loopback(settings.remote.port);
                match TcpListener::bind(address).await {
                    Ok(listener) => {
                        let bound = listener.local_addr().unwrap_or(address);
                        // Said before it is known as listening: whoever
                        // learns the address finds this line in the log.
                        remote.say(&format!("remote MCP entrance listening on {bound} (this computer only)"));
                        remote.set_bound(Some(bound));
                        remote.entrance_decided(true);
                        return Some(listener);
                    }
                    Err(error) => remote
                        .problem(format!("The remote MCP entrance cannot listen on {address}: {error}.")),
                }
            } else {
                // Said once, not at every look.
                if said != Some(wanted) {
                    remote.say(wanted.why_closed());
                    said = Some(wanted);
                }
                wait = LOOK_AGAIN;
            }
        }
        // Not listening for now, whatever the reason: a joined computer
        // that does not get through is counted as out of reach again.
        remote.entrance_decided(false);
        tokio::select! {
            go_on = shutdown.pause(wait) => if !go_on { return None },
            () = remote.told_to_look_again() => {}
        }
    }
}

/// One connection: answer its requests until the client leaves, the
/// connection has lived its time, or the service shuts down. A request
/// that is being answered is answered to its end, within
/// [`ANSWER_AFTER_LIFE`]: after that the connection is dropped.
pub async fn converse<S>(stream: S, entrance: Arc<Entrance>, mut shutdown: Shutdown)
where
    S: AsyncRead + AsyncWrite + Unpin + Send + 'static,
{
    let service = service_fn(move |request: Request<Incoming>| {
        let entrance = entrance.clone();
        async move { Ok::<_, Infallible>(entrance.answer(request).await) }
    });
    let mut builder = http1::Builder::new();
    builder.timer(TokioTimer::new()).header_read_timeout(HEAD_TIME).max_buf_size(MAX_HEAD_BYTES);
    let connection = builder.serve_connection(TokioIo::new(stream), service);
    tokio::pin!(connection);
    let ended_by_itself = tokio::select! {
        _ = connection.as_mut() => true,
        () = shutdown.raised() => false,
        () = tokio::time::sleep(CONNECTION_LIFE) => false,
    };
    if !ended_by_itself {
        connection.as_mut().graceful_shutdown();
        // The answer under way gets a bounded time more, and then the
        // connection is dropped, whoever reads (or does not read) what it is
        // sending: a client that never reads an answer does not keep it open.
        let _ = tokio::time::timeout(ANSWER_AFTER_LIFE, connection).await;
    }
}

/// What answers the requests of the entrance.
pub struct Entrance {
    remote: Arc<Remote>,
    mcp: StreamableHttpService<RemoteServer, NeverSessionManager>,
}

impl std::fmt::Debug for Entrance {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.debug_struct("Entrance").finish_non_exhaustive()
    }
}

fn full(bytes: impl Into<Bytes>) -> BoxBody<Bytes, Infallible> {
    Full::new(bytes.into()).boxed()
}

/// An answer of `status` with these headers and this body. Headers that
/// cannot be sent are left out.
fn answer(status: StatusCode, headers: &[(HeaderName, &str)], body: impl Into<Bytes>) -> Answer {
    let mut response = Response::new(full(body));
    *response.status_mut() = status;
    let sent = response.headers_mut();
    sent.insert(HeaderName::from_static("x-content-type-options"), HeaderValue::from_static("nosniff"));
    for (name, value) in headers {
        if let Ok(value) = HeaderValue::from_str(value) {
            sent.insert(name.clone(), value);
        }
    }
    response
}

/// One plain sentence.
fn plain(status: StatusCode, sentence: &str) -> Answer {
    answer(status, &[(CONTENT_TYPE, "text/plain; charset=utf-8")], sentence.to_string())
}

/// A [`Reply`] of the login as an HTTP answer. A page gets the headers
/// that keep it from loading, sending or being framed by anything.
fn replied(reply: Reply) -> Answer {
    let status = StatusCode::from_u16(reply.status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
    let mut headers: Vec<(HeaderName, &str)> = Vec::new();
    let body = match &reply.body {
        Body::Json(value) => {
            headers.push((CONTENT_TYPE, "application/json"));
            value.to_string()
        }
        Body::Html(page) => {
            headers.push((CONTENT_TYPE, "text/html; charset=utf-8"));
            headers.push((
                HeaderName::from_static("content-security-policy"),
                "default-src 'none'; style-src 'unsafe-inline'; base-uri 'none'; form-action 'none'; frame-ancestors 'none'",
            ));
            headers.push((HeaderName::from_static("x-frame-options"), "DENY"));
            headers.push((HeaderName::from_static("referrer-policy"), "no-referrer"));
            page.clone()
        }
        Body::Empty => String::new(),
    };
    for (name, value) in &reply.headers {
        if let Ok(name) = HeaderName::from_bytes(name.as_bytes()) {
            headers.push((name, value));
        }
    }
    answer(status, &headers, body)
}

/// A page of a file link. It has headers of its own, not the ones of the
/// pages of the login: its button posts to this same address
/// (`form-action 'self'`), and the browser then names this address as the
/// origin of that request (`referrer-policy: same-origin`; with
/// `no-referrer` it would send `Origin: null`, which the entrance refuses on
/// every route). There is no script on it.
fn file_page(status: u16, html: String) -> Answer {
    let status = StatusCode::from_u16(status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
    answer(status, &file_page_headers(FILE_PAGE_POLICY), html)
}

/// The content security policy of the pages of a file link that have no script.
const FILE_PAGE_POLICY: &str = "default-src 'none'; style-src 'unsafe-inline'; form-action 'self'; base-uri 'none'; frame-ancestors 'none'";

/// The headers of a page of a file link, with this content security policy.
fn file_page_headers(policy: &str) -> Vec<(HeaderName, &str)> {
    vec![
        (CONTENT_TYPE, "text/html; charset=utf-8"),
        (HeaderName::from_static("content-security-policy"), policy),
        (HeaderName::from_static("referrer-policy"), "same-origin"),
        (HeaderName::from_static("x-frame-options"), "DENY"),
        (CACHE_CONTROL, "no-store"),
    ]
}

/// The page of an upload link: the headers of the pages of a file link, and
/// the permission for its one script, by the hash of the script's text
/// (`script_source`: `'sha256-…'`), and for connections to the page's own
/// address (the script sends the file there) and nowhere else.
fn upload_page(page: page::UploadPage) -> Answer {
    let policy = format!("{FILE_PAGE_POLICY}; script-src {}; connect-src 'self'", page.script_source);
    answer(StatusCode::OK, &file_page_headers(&policy), page.html)
}

/// A short plain answer of a file link that does not leave the connection
/// open: what was refused or came of it may have been decided before the body
/// of the request was read.
fn said_plain(status: u16, text: &'static str) -> Answer {
    let status = StatusCode::from_u16(status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
    let mut said =
        answer(status, &[(CONTENT_TYPE, "text/plain; charset=utf-8"), (CACHE_CONTROL, "no-store")], text);
    if status != StatusCode::CREATED {
        said.headers_mut().insert(CONNECTION, HeaderValue::from_static("close"));
    }
    said
}

/// What the file links decided, as an HTTP answer.
fn served(served: Served) -> Answer {
    match served {
        Served::Page { status, html } => file_page(status, html),
        Served::UploadPage(page) => upload_page(page),
        Served::Said { status, text } => said_plain(status, text),
        Served::Wait { retry_after_s } => {
            let wait = retry_after_s.to_string();
            answer(
                StatusCode::TOO_MANY_REQUESTS,
                &[
                    (CONTENT_TYPE, "text/plain; charset=utf-8"),
                    (CACHE_CONTROL, "no-store"),
                    (RETRY_AFTER, &wait),
                ],
                "Too many requests came with an address that opens nothing. Try again later.",
            )
        }
        Served::Busy => answer(
            StatusCode::SERVICE_UNAVAILABLE,
            &[(CONTENT_TYPE, "text/plain; charset=utf-8"), (CACHE_CONTROL, "no-store"), (RETRY_AFTER, "5")],
            "Files are being sent at the most that this computer sends at once. Press the button again in a moment.",
        ),
        // The length is the body's own (`FileBody::size_hint`): the connection
        // promises exactly that many bytes, and cuts the answer when fewer come.
        Served::File(download) => sent_file(&download.name, download.body.boxed()),
        Served::FarFile(download) => sent_file(&download.name, download.body.boxed()),
    }
}

/// The answer that is a file: `body` under the headers of a download of `name`.
fn sent_file(name: &str, body: BoxBody<Bytes, Infallible>) -> Answer {
    let disposition = files::content_disposition(name);
    let mut sent = Response::new(body);
    let headers = sent.headers_mut();
    headers.insert(CONTENT_TYPE, HeaderValue::from_static("application/octet-stream"));
    if let Ok(value) = HeaderValue::from_str(&disposition) {
        headers.insert(CONTENT_DISPOSITION, value);
    }
    headers.insert(HeaderName::from_static("x-content-type-options"), HeaderValue::from_static("nosniff"));
    headers.insert(CACHE_CONTROL, HeaderValue::from_static("no-store"));
    sent
}

/// The bearer token of a request, when it carries one that could be one.
fn bearer(headers: &HeaderMap) -> Option<&str> {
    let value = headers.get(AUTHORIZATION)?.to_str().ok()?;
    let (scheme, token) = value.split_once(' ')?;
    let token = token.trim();
    (scheme.eq_ignore_ascii_case("bearer")
        && !token.is_empty()
        && token.len() <= MAX_BEARER_CHARS
        && token.bytes().all(|byte| byte.is_ascii_graphic()))
    .then_some(token)
}

/// The whole body of a request, when it comes within its bounds.
async fn body_of(body: Incoming, most: usize) -> Result<Bytes, Box<Answer>> {
    let closing = |status, sentence| {
        let mut refused = plain(status, sentence);
        refused.headers_mut().insert(CONNECTION, HeaderValue::from_static("close"));
        Box::new(refused)
    };
    match tokio::time::timeout(BODY_TIME, Limited::new(body, most).collect()).await {
        Ok(Ok(whole)) => Ok(whole.to_bytes()),
        Ok(Err(error)) if error.downcast_ref::<LengthLimitError>().is_some() => {
            Err(closing(StatusCode::PAYLOAD_TOO_LARGE, "The request body is too large."))
        }
        Ok(Err(_)) => Err(closing(StatusCode::BAD_REQUEST, "The request body could not be read.")),
        Err(_) => Err(closing(StatusCode::REQUEST_TIMEOUT, "The request body took too long.")),
    }
}

impl Entrance {
    /// The entrance over the service's shared state.
    pub fn new(remote: Arc<Remote>) -> Entrance {
        let dispatcher = remote.dispatcher().clone();
        // No sessions: nothing is kept between two requests, so every
        // request is admitted anew. `Host` and `Origin` are checked here,
        // for every route, before anything reaches the MCP server.
        let config = StreamableHttpServerConfig::default()
            .with_legacy_session_mode(false)
            .with_json_response(true)
            .disable_allowed_hosts();
        let mcp = StreamableHttpService::new(
            move || Ok(RemoteServer::new(dispatcher.clone())),
            Arc::new(NeverSessionManager::default()),
            config,
        );
        Entrance { remote, mcp }
    }

    /// Answer one request. See the module documentation.
    pub async fn answer(&self, request: Request<Incoming>) -> Answer {
        let (parts, body) = request.into_parts();
        let (Ok(settings), Some(bound)) = (self.remote.settings(), self.remote.bound()) else {
            return plain(
                StatusCode::SERVICE_UNAVAILABLE,
                "tenawa cannot answer on this computer right now.",
            );
        };
        // Asked at every request: a computer that joined a main computer,
        // or whose entrance was switched off, takes nothing from this
        // moment on, whatever is still listening.
        if closed_by_choice(&settings).is_some() {
            return plain(StatusCode::SERVICE_UNAVAILABLE, "The remote entrance of this computer is closed.");
        }
        let addresses = Addresses::new(&settings, bound);

        let host = parts.headers.get(HOST).and_then(|host| host.to_str().ok());
        if !host.is_some_and(|host| addresses.host_allowed(host)) {
            return plain(StatusCode::FORBIDDEN, "This address is not served here.");
        }
        // For `tenawa doctor`: a request by the outside address's name came
        // in, whatever it asks for or whoever sends it. Only the time is kept.
        if host.is_some_and(|host| addresses.names_outside(host)) {
            self.remote.outside_request();
        }
        if let Some(origin) = parts.headers.get(ORIGIN)
            && !origin.to_str().is_ok_and(|origin| addresses.origin_allowed(origin))
        {
            return plain(StatusCode::FORBIDDEN, "Requests from this web page are not taken here.");
        }
        let Some(route) = addresses.route(parts.uri.path()) else {
            return plain(StatusCode::NOT_FOUND, "There is nothing at this address.");
        };

        let remote = &*self.remote;
        let query = parts.uri.query().unwrap_or_default();
        let wrong_method = |allowed: &str| {
            let mut refused =
                plain(StatusCode::METHOD_NOT_ALLOWED, "This address does not take this method.");
            if let Ok(allowed) = HeaderValue::from_str(allowed) {
                refused.headers_mut().insert(ALLOW, allowed);
            }
            refused
        };
        match (route, &parts.method) {
            (Route::Mcp, _) => self.mcp(parts, body, &addresses).await,
            (Route::ResourceMetadata, &Method::GET) => replied(login::resource_metadata(&addresses)),
            (Route::ServerMetadata, &Method::GET) => replied(login::server_metadata(&addresses)),
            (Route::Authorize, &Method::GET) => {
                replied(login::authorize(remote, &addresses, &settings, query))
            }
            (Route::Wait, &Method::GET) => replied(login::wait(remote, &addresses, &settings, query)),
            (Route::Register, &Method::POST) => match body_of(body, MAX_REGISTER_BYTES).await {
                Ok(body) => replied(login::register(remote, &body)),
                Err(refused) => *refused,
            },
            (Route::Token, &Method::POST) => match body_of(body, MAX_TOKEN_BYTES).await {
                Ok(body) => replied(login::token(remote, &addresses, &settings, &body)),
                Err(refused) => *refused,
            },
            (Route::Link, &Method::POST) => self.link(&parts, body).await,
            (Route::LinkFile, &Method::POST) => self.link_file(&parts, body).await,
            (Route::File, &Method::GET) => {
                let ticket = files::ticket_of(query);
                served(files::get(remote, &settings, &addresses, ticket.as_deref()).await)
            }
            (Route::File, &Method::POST) => {
                let ticket = files::ticket_of(query);
                served(files::press(&self.remote, &settings, ticket.as_deref()).await)
            }
            (Route::File, &Method::PUT) => {
                let ticket = files::ticket_of(query);
                let name = parts.headers.get(FILE_NAME).and_then(|name| name.to_str().ok());
                served(files::put(&self.remote, &settings, ticket.as_deref(), name, body).await)
            }
            (Route::File, _) => wrong_method("GET, POST, PUT"),
            (Route::Register | Route::Token | Route::Link | Route::LinkFile, _) => wrong_method("POST"),
            _ => wrong_method("GET"),
        }
    }

    /// The line of joined computers: one message, one answer. A message
    /// that carries a token is read only when the token is the key of a
    /// joined computer; one without can only ask to join, and is small.
    async fn link(&self, parts: &Parts, body: Incoming) -> Answer {
        let json = |status: u16, value: &serde_json::Value| {
            let status = StatusCode::from_u16(status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
            answer(status, &[(CONTENT_TYPE, "application/json")], value.to_string())
        };
        let token = bearer(&parts.headers);
        let is_member = token.is_some_and(|token| link::is_member_key(&self.remote, token));
        if (token.is_some() || parts.headers.contains_key(AUTHORIZATION)) && !is_member {
            let refusal = tenawa_link::wire::refused(&unauthorized());
            return json(401, &refusal);
        }
        let body = match body_of(body, link::body_limit(is_member)).await {
            Ok(body) => body,
            Err(refused) => return *refused,
        };
        let (status, wrapped) = link::answer(&self.remote, token, &body).await;
        json(status, &wrapped)
    }

    /// The stream of one transfer of a file, dialled by a joined computer. The
    /// key and the transfer are looked at before the body is touched; the body
    /// is read piece by piece into the transfer (or the answer is written
    /// piece by piece from it), bound by the transfer's own size and time and
    /// not by [`BODY_TIME`].
    async fn link_file(&self, parts: &Parts, body: Incoming) -> Answer {
        let token = bearer(&parts.headers);
        let transfer = parts.headers.get(TRANSFER).and_then(|value| value.to_str().ok());
        match link::stream(&self.remote, token, transfer, body).await {
            link::Streamed::Said { status, text } => said_plain(status, text),
            link::Streamed::Give(body) => {
                let mut sent = Response::new(body.boxed());
                let headers = sent.headers_mut();
                headers.insert(CONTENT_TYPE, HeaderValue::from_static("application/octet-stream"));
                headers.insert(CACHE_CONTROL, HeaderValue::from_static("no-store"));
                headers.insert(
                    HeaderName::from_static("x-content-type-options"),
                    HeaderValue::from_static("nosniff"),
                );
                sent
            }
        }
    }

    /// The MCP address: admit the caller by its bearer token, then hand the
    /// request to the MCP server.
    async fn mcp(&self, mut parts: Parts, body: Incoming, addresses: &Addresses) -> Answer {
        // Without a valid token nothing works. The header says where an
        // app learns how to log in (RFC 9728, section 5.1).
        let refuse = |presented: bool| {
            let metadata = addresses.resource_metadata();
            let challenge = match presented {
                true => format!("Bearer error=\"invalid_token\", resource_metadata=\"{metadata}\""),
                false => format!("Bearer resource_metadata=\"{metadata}\""),
            };
            answer(
                StatusCode::UNAUTHORIZED,
                &[(CONTENT_TYPE, "application/json"), (WWW_AUTHENTICATE, &challenge)],
                unauthorized().to_json().to_string(),
            )
        };
        let Some(token) = bearer(&parts.headers) else {
            return refuse(parts.headers.contains_key(AUTHORIZATION));
        };
        let connection = match self.remote.store().authenticate(token, self.remote.now()) {
            Ok(Some(connection)) => connection,
            Ok(None) => return refuse(true),
            Err(error) => {
                self.remote.store_failure(&error);
                return plain(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "tenawa failed on its own side on this computer.",
                );
            }
        };
        let Some(caller) = caller_for(&connection) else {
            return refuse(true);
        };
        self.remote.touch(&connection);
        let body = match body_of(body, MAX_MCP_BYTES).await {
            Ok(body) => body,
            Err(refused) => return *refused,
        };
        parts.extensions.insert(Admitted(caller));
        self.mcp.handle(Request::from_parts(parts, Full::new(body))).await
    }
}

#[cfg(test)]
mod tests {
    use super::super::tests::bench;
    use super::*;
    use serde_json::{Value, json};
    use tenawa_core::Level;
    use tenawa_store::{AddressSource, OutsideAddress};
    use tenawa_tools::Caller;

    #[tokio::test(start_paused = true)]
    async fn requests_in_flight_outlive_a_service_that_goes_on_and_get_a_moment_when_it_stops() {
        use std::sync::atomic::{AtomicBool, Ordering};
        // One request that takes a minute and a half, when the listener closes.
        let in_flight = || {
            let answered = Arc::new(AtomicBool::new(false));
            let mut connections = JoinSet::new();
            let done = answered.clone();
            connections.spawn(async move {
                tokio::time::sleep(Duration::from_secs(90)).await;
                done.store(true, Ordering::SeqCst);
            });
            (connections, answered)
        };
        let log = || Log::to(std::io::sink(), Arc::new(tenawa_tools::SystemClock));
        let later = Duration::from_secs(120);

        // The service puts itself together anew: nobody waits, and it is answered.
        let (trigger, shutdown) = Shutdown::new();
        trigger.raise_to_start_over();
        let (connections, answered) = in_flight();
        let started = tokio::time::Instant::now();
        let_go(connections, &shutdown, log()).await;
        assert_eq!(started.elapsed(), Duration::ZERO, "the port is free at once");
        tokio::time::sleep(later).await;
        assert!(answered.load(Ordering::SeqCst), "the request in flight got its answer");

        // Only the entrance closed (the settings switched it off): the same.
        let (_trigger, shutdown) = Shutdown::new();
        let (connections, answered) = in_flight();
        let_go(connections, &shutdown, log()).await;
        tokio::time::sleep(later).await;
        assert!(answered.load(Ordering::SeqCst));

        // The service stops: it waits a moment for them, and no longer.
        let (trigger, shutdown) = Shutdown::new();
        trigger.raise();
        let (connections, answered) = in_flight();
        let started = tokio::time::Instant::now();
        let_go(connections, &shutdown, log()).await;
        assert_eq!(started.elapsed(), SHUTDOWN_GRACE);
        tokio::time::sleep(later).await;
        assert!(!answered.load(Ordering::SeqCst), "a stopping service lets it go");
    }

    #[test]
    fn the_entrance_listens_when_there_is_something_to_serve_or_when_it_is_told_to() {
        let outside = Some(OutsideAddress {
            address: "https://box.example.ts.net".to_string(),
            made_by: AddressSource::Manual,
        });
        let plain = Settings::default();
        // Merely installed: nothing to serve, nothing listens.
        assert_eq!(wanted(&plain, false), Wanted::NothingToServe);
        assert_eq!(wanted(&plain, true), Wanted::Open, "a connection exists");
        let reachable = Settings { outside: outside.clone(), ..Settings::default() };
        assert_eq!(wanted(&reachable, false), Wanted::Open, "an outside address is configured");

        // Chosen in the settings: as chosen, whatever else there is.
        let mut chosen = Settings::default();
        chosen.remote.enabled = Some(true);
        assert_eq!(wanted(&chosen, false), Wanted::Open);
        chosen.remote.enabled = Some(false);
        chosen.outside = outside.clone();
        assert_eq!(wanted(&chosen, true), Wanted::SwitchedOff);

        // A joined computer never, not even when told to.
        let mut joined = Settings { role: Some(Role::Member), outside, ..Settings::default() };
        joined.remote.enabled = Some(true);
        assert_eq!(wanted(&joined, true), Wanted::ClosedOnMember);
        let main = Settings { role: Some(Role::Main), ..Settings::default() };
        assert_eq!(wanted(&main, true), Wanted::Open);
        // What closes an entrance that already listens: the role and the
        // switch, not the mere absence of something to serve.
        assert_eq!(closed_by_choice(&joined), Some(Wanted::ClosedOnMember));
        assert_eq!(closed_by_choice(&chosen), Some(Wanted::SwitchedOff));
        for open in [&plain, &reachable, &main] {
            assert_eq!(closed_by_choice(open), None);
        }
        for closed in [Wanted::ClosedOnMember, Wanted::SwitchedOff, Wanted::NothingToServe] {
            assert!(closed.why_closed().contains("closed"), "{closed:?}");
        }
    }

    /// One MCP request handed to the MCP server directly, as `admitted`.
    async fn handed_on(
        entrance: &Entrance,
        method: &str,
        params: Value,
        admitted: Option<Admitted>,
    ) -> Value {
        let mut params = params;
        params["_meta"] = json!({
            "io.modelcontextprotocol/protocolVersion": "2026-07-28",
            "io.modelcontextprotocol/clientInfo": {"name": "test", "version": "0"},
            "io.modelcontextprotocol/clientCapabilities": {},
        });
        let body = json!({"jsonrpc": "2.0", "id": 1, "method": method, "params": params}).to_string();
        let mut request = Request::builder()
            .method(Method::POST)
            .uri("/")
            .header("host", "127.0.0.1:4100")
            .header("content-type", "application/json")
            .header("accept", "application/json, text/event-stream")
            .header("mcp-protocol-version", "2026-07-28")
            .header("mcp-method", method);
        if let Some(name) = params.get("name").and_then(Value::as_str) {
            request = request.header("mcp-name", name);
        }
        let mut request = request.body(Full::new(Bytes::from(body))).unwrap();
        if let Some(admitted) = admitted {
            request.extensions_mut().insert(admitted);
        }
        let answer = entrance.mcp.handle(request).await;
        let bytes = answer.into_body().collect().await.unwrap().to_bytes();
        serde_json::from_slice(&bytes)
            .unwrap_or_else(|_| panic!("no JSON: {}", String::from_utf8_lossy(&bytes)))
    }

    #[tokio::test]
    async fn the_mcp_server_does_nothing_for_a_request_nobody_was_admitted_for() {
        let bench = bench("not-admitted", "");
        let entrance = Entrance::new(bench.remote.clone());
        let call = json!({"name": "overview", "arguments": {}});

        // Should a request ever get past the entrance without a caller:
        // no tool list, no call.
        let listed = handed_on(&entrance, "tools/list", json!({}), None).await;
        assert!(listed["result"].is_null() && listed["error"].is_object(), "{listed}");
        assert!(!listed.to_string().contains("overview"), "{listed}");
        let called = handed_on(&entrance, "tools/call", call.clone(), None).await;
        assert_eq!(called["result"]["isError"], true, "{called}");
        assert_eq!(called["result"]["structuredContent"]["error"], "unauthorized", "{called}");

        // As an admitted caller the same requests work.
        let admitted = || Some(Admitted(Caller::connection("bot", Level::View)));
        let listed = handed_on(&entrance, "tools/list", json!({}), admitted()).await;
        let names: Vec<&str> = listed["result"]["tools"]
            .as_array()
            .unwrap()
            .iter()
            .map(|tool| tool["name"].as_str().unwrap())
            .collect();
        assert!(names.contains(&"overview") && !names.contains(&"say"), "{names:?}");
        let called = handed_on(&entrance, "tools/call", call, admitted()).await;
        assert_eq!(called["result"]["isError"], false, "{called}");
    }

    #[test]
    fn the_entrance_listens_on_this_computer_only() {
        for port in [0, 1, 8362, u16::MAX] {
            let address = loopback(port);
            assert!(address.ip().is_loopback(), "{address}");
            assert_eq!(address.ip().to_string(), "127.0.0.1");
            assert_eq!(address.port(), port);
        }
    }

    #[test]
    fn a_bearer_token_is_read_from_its_header_only_when_it_could_be_one() {
        let with = |value: &str| {
            let mut headers = HeaderMap::new();
            headers.insert(AUTHORIZATION, HeaderValue::from_str(value).unwrap());
            headers
        };
        assert_eq!(bearer(&with("Bearer tnw_abc")), Some("tnw_abc"));
        assert_eq!(bearer(&with("bearer tnw_abc")), Some("tnw_abc"), "the scheme has no case");
        assert_eq!(bearer(&with("Bearer   tnw_abc  ")), Some("tnw_abc"));
        for not_one in ["Bearer", "Bearer ", "Basic dXNlcjpwYXNz", "tnw_abc", "Bearer a b", "Token tnw_abc"] {
            assert_eq!(bearer(&with(not_one)), None, "{not_one}");
        }
        let long = format!("Bearer {}", "a".repeat(MAX_BEARER_CHARS));
        assert!(bearer(&with(&long)).is_some());
        let too_long = format!("Bearer {}", "a".repeat(MAX_BEARER_CHARS + 1));
        assert_eq!(bearer(&with(&too_long)), None);
        assert_eq!(bearer(&HeaderMap::new()), None);
    }

    #[test]
    fn a_page_is_sent_with_the_headers_that_shut_it_in() {
        let page = replied(Reply::html(200, "<!doctype html>".to_string()).with("cache-control", "no-store"));
        let header = |name: &str| page.headers().get(name).unwrap().to_str().unwrap().to_string();
        assert_eq!(header("content-type"), "text/html; charset=utf-8");
        assert!(header("content-security-policy").starts_with("default-src 'none'"));
        assert!(header("content-security-policy").contains("frame-ancestors 'none'"));
        assert_eq!(header("x-frame-options"), "DENY");
        assert_eq!(header("referrer-policy"), "no-referrer");
        assert_eq!(header("cache-control"), "no-store");
        assert_eq!(header("x-content-type-options"), "nosniff");

        let sent_on = replied(Reply::go(302, "https://chat.example/back?code=x".to_string()));
        assert_eq!(sent_on.status(), StatusCode::FOUND);
        assert_eq!(sent_on.headers().get("location").unwrap(), "https://chat.example/back?code=x");
    }

    #[test]
    fn a_page_of_a_file_link_is_sent_with_headers_of_its_own() {
        let page = file_page(200, "<!doctype html>".to_string());
        let header = |name: &str| page.headers().get(name).unwrap().to_str().unwrap().to_string();
        assert_eq!(page.status(), StatusCode::OK);
        assert_eq!(header("content-type"), "text/html; charset=utf-8");
        // Its button posts to this address, and the browser then names this
        // address as the origin of the request, which the entrance takes.
        assert_eq!(
            header("content-security-policy"),
            "default-src 'none'; style-src 'unsafe-inline'; form-action 'self'; base-uri 'none'; frame-ancestors 'none'"
        );
        assert_eq!(header("referrer-policy"), "same-origin");
        assert_eq!(header("x-frame-options"), "DENY");
        assert_eq!(header("cache-control"), "no-store");
        assert_eq!(header("x-content-type-options"), "nosniff");
        assert_eq!(file_page(404, String::new()).status(), StatusCode::NOT_FOUND);
    }

    #[test]
    fn too_many_wrong_addresses_are_answered_429_with_the_time_to_wait_and_a_full_house_503() {
        let wait = served(Served::Wait { retry_after_s: 40 });
        assert_eq!(wait.status(), StatusCode::TOO_MANY_REQUESTS);
        assert_eq!(wait.headers().get("retry-after").unwrap(), "40");
        assert_eq!(wait.headers().get("cache-control").unwrap(), "no-store");

        let busy = served(Served::Busy);
        assert_eq!(busy.status(), StatusCode::SERVICE_UNAVAILABLE);
        assert_eq!(busy.headers().get("retry-after").unwrap(), "5");
        assert_eq!(busy.headers().get("cache-control").unwrap(), "no-store");
    }

    #[test]
    fn the_page_of_an_upload_is_sent_with_the_headers_of_a_file_page_and_a_connection_to_itself_only() {
        let page = upload_page(page::UploadPage {
            html: "<!doctype html>".to_string(),
            script_source: "'sha256-abc'".to_string(),
        });
        let header =
            |answer: &Answer, name: &str| answer.headers().get(name).unwrap().to_str().unwrap().to_string();
        let plain = file_page(200, "<!doctype html>".to_string());
        assert_eq!(page.status(), StatusCode::OK);
        // The headers of the pages of a file link, and a connection to this page's own address.
        let policy = header(&page, "content-security-policy");
        assert!(policy.starts_with(&header(&plain, "content-security-policy")), "{policy}");
        assert!(policy.ends_with("; connect-src 'self'"), "{policy}");
        for name in
            ["content-type", "referrer-policy", "x-frame-options", "cache-control", "x-content-type-options"]
        {
            assert_eq!(header(&page, name), header(&plain, name), "{name}");
        }
    }

    #[test]
    fn a_short_answer_of_a_file_link_is_plain_and_never_cached_and_ends_the_connection_unless_it_says_created()
     {
        for (status, close) in [(201, false), (400, true), (413, true), (503, true)] {
            let said = served(Served::Said { status, text: "a sentence" });
            assert_eq!(said.status().as_u16(), status);
            assert_eq!(said.headers().get("content-type").unwrap(), "text/plain; charset=utf-8");
            assert_eq!(said.headers().get("cache-control").unwrap(), "no-store");
            assert_eq!(said.headers().get("x-content-type-options").unwrap(), "nosniff");
            assert_eq!(
                said.headers().get("connection").is_some_and(|value| value == "close"),
                close,
                "{status}"
            );
        }
    }
}
