//! The inside channel: how the command line and stdio MCP reach the service.
//!
//! It is a Unix socket in the tenawa data folder ([`socket_path`]). The
//! folder and the socket can be entered by the owner's account only, and
//! the channel is never a network port: whoever can connect is the owner,
//! which is why a request needs no key and is trusted to say which inside
//! caller it is.
//!
//! # The wire
//!
//! One JSON object per line in each direction. A connection carries any
//! number of requests, one after the other.
//!
//! - request: `{"op": <name>, "params": <object>}`
//! - answer: `{"ok": true, "result": <object>}` or
//!   `{"ok": false, "error": {"error": <code>, "message": <sentence>, ...}}`
//!
//! # A service that is ending
//!
//! A connection the service accepted is never closed without a word to a
//! request that is on its way. When the service stops or starts over, a
//! request that arrives on such a connection is not run: it is answered
//! with a `server_unreachable` error whose `message` says that the request
//! was not run, and with `service` beside the code (`stopping` or
//! `starting_over`, [`Ending`]), so that a client can tell this from there
//! being no service. Every complete request line that is on the connection
//! then is answered so, one answer line each, and then the connection is
//! closed. A connection that sends nothing is closed after a short wait.
//! [`Client::request_through_restart`] asks once more after a refusal
//! that says the service starts over.
//!
//! The operations are a table ([`Op`]) the assembly fills; this crate
//! brings `call` (run a tool), `hide`, `unhide` and `status`. A later layer
//! adds its own by adding one [`Op`] to the assembly.
//!
//! When the service cannot be reached, [`Client::request`] answers
//! `server_unreachable`.

use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::future::Future;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;
use tenawa_core::names::Dirs;
use tenawa_core::{CallerKind, ErrorCode, ToolError, ToolResult};
use tenawa_tools::Caller;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
#[cfg(unix)]
use tokio::net::UnixStream;
#[cfg(windows)]
use tokio::net::windows::named_pipe::NamedPipeClient;

// The Windows client: what it says when it cannot reach the service, the check of the pipe before
// the first byte, and (Windows only) the opening of the pipe. The Unix client above and below is
// not touched by it.
mod pipe;

/// The socket's file name inside the data folder.
pub const SOCKET_FILE: &str = "service.sock";

/// The operation that runs a tool.
pub const OP_CALL: &str = "call";

/// How long connecting to the service may take.
const CONNECT_LIMIT: Duration = Duration::from_secs(3);

/// How long a command waits before it asks again after the service said it
/// is starting over (the service puts itself together anew within about a
/// second).
pub const RESTART_WAIT: Duration = Duration::from_secs(2);

/// The key, beside `server_unreachable`, with which a refusal says what the
/// service is doing: [`Ending`].
const ENDING_KEY: &str = "service";

/// Where the inside channel of these folders is.
pub fn socket_path(dirs: &Dirs) -> PathBuf {
    dirs.data.join(SOCKET_FILE)
}

/// A boxed future, so that operations can be kept in a table.
pub type BoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

/// One operation of the inside channel: its name and what it does with the
/// request's `params`.
#[derive(Clone)]
pub struct Op {
    pub name: &'static str,
    run: Arc<dyn Fn(Value) -> BoxFuture<'static, ToolResult> + Send + Sync>,
    /// Whether a request of this operation is given up when the client's
    /// connection closes while it is being answered (see
    /// [`Op::ends_with_its_client`]).
    ends_with_its_client: bool,
}

impl Op {
    /// The operation `name`, answered by `run`.
    pub fn new<F, Fut>(name: &'static str, run: F) -> Op
    where
        F: Fn(Value) -> Fut + Send + Sync + 'static,
        Fut: Future<Output = ToolResult> + Send + 'static,
    {
        Op { name, run: Arc::new(move |params| Box::pin(run(params))), ends_with_its_client: false }
    }

    /// A request of this operation only waits for something to tell the
    /// client, and does nothing in the meantime that the client would want
    /// finished: when the client's connection closes before the answer is
    /// ready, the request is dropped on the spot (and whatever it holds,
    /// such as a name it waits under, is let go) instead of being answered
    /// to a client that is gone. Every other operation is answered to its
    /// end, whether the client is still there or not.
    #[must_use]
    pub fn ends_with_its_client(mut self) -> Op {
        self.ends_with_its_client = true;
        self
    }
}

impl std::fmt::Debug for Op {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.debug_struct("Op").field("name", &self.name).finish_non_exhaustive()
    }
}

/// The operations the service answers, by name.
#[derive(Debug, Clone, Default)]
pub struct Ops {
    by_name: BTreeMap<&'static str, Op>,
}

impl Ops {
    /// A table of these operations. Of two with one name the later wins.
    pub fn new(ops: impl IntoIterator<Item = Op>) -> Ops {
        Ops { by_name: ops.into_iter().map(|op| (op.name, op)).collect() }
    }

    /// The names of the operations.
    pub fn names(&self) -> Vec<&'static str> {
        self.by_name.keys().copied().collect()
    }

    /// Answer one request line with one answer line (without the line break).
    pub async fn answer(&self, line: &str) -> String {
        answer_line(self.run(line).await)
    }

    /// Whether the request in `line` is of an operation that is given up
    /// when its client's connection closes ([`Op::ends_with_its_client`]).
    /// A line that names no operation is not: it is answered at once.
    pub fn ends_with_its_client(&self, line: &str) -> bool {
        let Ok(request) = serde_json::from_str::<Value>(line) else { return false };
        let name = request.get("op").and_then(Value::as_str).unwrap_or_default();
        self.by_name.get(name).is_some_and(|op| op.ends_with_its_client)
    }

    async fn run(&self, line: &str) -> ToolResult {
        let request: Value = serde_json::from_str(line)
            .map_err(|_| invalid("A request on the inside channel must be one JSON object per line."))?;
        let name = request.get("op").and_then(Value::as_str).unwrap_or_default();
        let Some(op) = self.by_name.get(name) else {
            let shown: String = name.chars().take(64).collect();
            return Err(invalid(format!("The service has no operation named `{shown}`.")));
        };
        let params = request.get("params").cloned().unwrap_or_else(|| json!({}));
        (op.run)(params).await
    }
}

/// One answer line (without the line break) for what an operation came to.
pub fn answer_line(result: ToolResult) -> String {
    let answer = match result {
        Ok(result) => json!({"ok": true, "result": result}),
        Err(error) => json!({"ok": false, "error": error.to_json()}),
    };
    answer.to_string()
}

/// What the service is doing when it refuses a request in words.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Ending {
    /// The service stops.
    Stopping,
    /// The service puts itself together anew and goes on.
    StartingOver,
}

impl Ending {
    fn word(self) -> &'static str {
        match self {
            Ending::Stopping => "stopping",
            Ending::StartingOver => "starting_over",
        }
    }
}

/// The refusal of a request that the service did not run because it is
/// ending: the code of a service that cannot be reached, and a word beside
/// it (`service`) that tells a command this from there being no service.
pub fn refusal(ending: Ending) -> ToolError {
    let why = match ending {
        Ending::StartingOver => {
            "The tenawa service is putting itself together anew because this computer's place among the computers changed; this request was not run. Send it again in a moment."
        }
        Ending::Stopping => "The tenawa service is stopping; this request was not run.",
    };
    ToolError::new(ErrorCode::ServerUnreachable, why).with(ENDING_KEY, json!(ending.word()))
}

/// What a `server_unreachable` error says the service is doing, when it
/// is a refusal ([`refusal`]). `None` for every other error, and for
/// `server_unreachable` when there is no service or it went away.
pub fn ending(error: &ToolError) -> Option<Ending> {
    if error.code != ErrorCode::ServerUnreachable {
        return None;
    }
    match error.extra.get(ENDING_KEY).and_then(Value::as_str) {
        Some("stopping") => Some(Ending::Stopping),
        Some("starting_over") => Some(Ending::StartingOver),
        _ => None,
    }
}

/// The inside caller a request names: `cli` or `stdio`, nothing else. An
/// outside connection can never be claimed on this channel.
pub fn inside_caller(word: &str) -> ToolResult<Caller> {
    if word == CallerKind::Cli.as_str() {
        Ok(Caller::cli())
    } else if word == CallerKind::Stdio.as_str() {
        Ok(Caller::stdio())
    } else {
        Err(invalid("The inside channel serves the callers `cli` and `stdio` only."))
    }
}

/// How far one request came, for a caller that puts a limit of its own around it
/// ([`Client::request_telling`]).
#[derive(Debug, Default)]
pub struct Progress {
    /// The connection was made: from then on the request may have reached a service.
    pub sent: AtomicBool,
    /// One whole answer was read: a line that ended and says what an answer says.
    pub answered: AtomicBool,
}

impl Progress {
    fn clear(&self) {
        self.sent.store(false, Ordering::SeqCst);
        self.answered.store(false, Ordering::SeqCst);
    }
}

/// The client side of the inside channel.
#[derive(Debug, Clone)]
pub struct Client {
    socket: PathBuf,
    /// The data folder, where the name of the service's pipe is kept (Windows: the pipe's name is
    /// not a path in it).
    #[cfg(windows)]
    data_dir: PathBuf,
    /// How long [`Client::request_through_restart`] waits before it asks again.
    restart_wait: Duration,
}

impl Client {
    /// The client for the service of these folders.
    pub fn new(dirs: &Dirs) -> Client {
        Client::at(socket_path(dirs))
    }

    /// The client for the service listening on `socket`.
    pub fn at(socket: impl Into<PathBuf>) -> Client {
        let socket = socket.into();
        Client {
            #[cfg(windows)]
            data_dir: socket.parent().map(Path::to_path_buf).unwrap_or_default(),
            socket,
            restart_wait: RESTART_WAIT,
        }
    }

    /// The same client, waiting `wait` (instead of [`RESTART_WAIT`]) in
    /// [`Client::request_through_restart`].
    #[must_use]
    pub fn waiting(mut self, wait: Duration) -> Client {
        self.restart_wait = wait;
        self
    }

    /// The socket this client talks to.
    pub fn socket(&self) -> &Path {
        &self.socket
    }

    /// Whether a service answers on the socket right now.
    pub async fn reachable(&self) -> bool {
        self.connect().await.is_ok()
    }

    /// Run one tool as `caller` (an inside caller) and return what the
    /// dispatcher answered.
    pub async fn call(&self, caller: &Caller, tool: &str, input: Value) -> ToolResult {
        let params = json!({"caller": caller.kind().as_str(), "tool": tool, "input": input});
        self.request(OP_CALL, params).await
    }

    /// Ask the service for one operation. `server_unreachable` when there is
    /// no service, or when it went away before it answered.
    pub async fn request(&self, op: &str, params: Value) -> ToolResult {
        self.request_marking(op, params, &Progress::default()).await
    }

    /// [`Client::request`], which also marks in `progress` how far it came.
    async fn request_marking(&self, op: &str, params: Value, progress: &Progress) -> ToolResult {
        progress.clear();
        let stream = self.connect().await?;
        progress.sent.store(true, Ordering::SeqCst);
        let (read, mut write) = halves(stream);
        let request = json!({"op": op, "params": params});
        write.write_all(format!("{request}\n").as_bytes()).await.map_err(|_| went_away())?;
        let mut answer = String::new();
        let read = BufReader::new(read).read_line(&mut answer).await;
        if !matches!(read, Ok(count) if count > 0) {
            return Err(went_away());
        }
        progress.answered.store(is_a_whole_answer(&answer), Ordering::SeqCst);
        read_answer(&answer)
    }

    /// Like [`Client::request`], but a request that the service refused
    /// because it was starting over (the refusal says it was not run) is
    /// asked once more after a short wait: the service is back within about
    /// a second. The answer to the second ask is the answer, a refusal too.
    pub async fn request_through_restart(&self, op: &str, params: Value) -> ToolResult {
        self.request_telling(op, params, &Progress::default()).await
    }

    /// [`Client::request_through_restart`] for a caller that puts a limit of its own around the call: when it
    /// gives the call up, or gets an error, `progress` says whether the request may have reached a service and
    /// whether an answer was read whole. A try that was refused because the service was starting over counts
    /// as not sent: it was not run.
    pub async fn request_telling(&self, op: &str, params: Value, progress: &Progress) -> ToolResult {
        match self.request_marking(op, params.clone(), progress).await {
            Err(error) if ending(&error) == Some(Ending::StartingOver) => {
                progress.clear();
                tokio::time::sleep(self.restart_wait).await;
                self.request_marking(op, params, progress).await
            }
            answered => answered,
        }
    }

    #[cfg(unix)]
    async fn connect(&self) -> ToolResult<UnixStream> {
        match tokio::time::timeout(CONNECT_LIMIT, UnixStream::connect(&self.socket)).await {
            Ok(Ok(stream)) => Ok(stream),
            _ => Err(ToolError::new(
                ErrorCode::ServerUnreachable,
                "The tenawa service on this computer cannot be reached; start it with `tenawa serve`.",
            )),
        }
    }

    /// On Windows the service is reached over a named pipe whose name is a value kept in the data
    /// folder; the pipe is checked before anything is written to it (see [`pipe`]).
    #[cfg(windows)]
    async fn connect(&self) -> ToolResult<NamedPipeClient> {
        pipe::connect(&self.data_dir, CONNECT_LIMIT).await
    }
}

/// The two halves of a connection to the service.
#[cfg(unix)]
fn halves(stream: UnixStream) -> (tokio::net::unix::OwnedReadHalf, tokio::net::unix::OwnedWriteHalf) {
    stream.into_split()
}

#[cfg(windows)]
fn halves(
    stream: NamedPipeClient,
) -> (tokio::io::ReadHalf<NamedPipeClient>, tokio::io::WriteHalf<NamedPipeClient>) {
    tokio::io::split(stream)
}

/// Whether `line` is one whole answer: it ended with its line break, and it is an answer that
/// [`read_answer`] takes as the service's own words.
fn is_a_whole_answer(line: &str) -> bool {
    let Ok(answer) = serde_json::from_str::<Value>(line) else { return false };
    line.ends_with('\n')
        && match answer.get("ok").and_then(Value::as_bool) {
            Some(true) => answer.get("result").is_some(),
            Some(false) => answer.get("error").and_then(ToolError::from_json).is_some(),
            None => false,
        }
}

/// What an answer line says.
fn read_answer(line: &str) -> ToolResult {
    let unreadable =
        || ToolError::new(ErrorCode::Internal, "The tenawa service answered with something unreadable.");
    let answer: Value = serde_json::from_str(line).map_err(|_| unreadable())?;
    match answer.get("ok").and_then(Value::as_bool) {
        Some(true) => answer.get("result").cloned().ok_or_else(unreadable),
        Some(false) => Err(answer.get("error").and_then(ToolError::from_json).unwrap_or_else(unreadable)),
        None => Err(unreadable()),
    }
}

fn went_away() -> ToolError {
    ToolError::new(
        ErrorCode::ServerUnreachable,
        "The tenawa service went away before it answered; the call may or may not have run.",
    )
}

fn invalid(message: impl Into<String>) -> ToolError {
    ToolError::new(ErrorCode::InvalidInput, message)
}

#[cfg(test)]
#[cfg(unix)]
mod tests {
    use super::*;
    use crate::cli::testing::Scratch;

    fn echo() -> Ops {
        Ops::new([
            Op::new("echo", |params| async move { Ok(json!({"got": params})) }),
            Op::new("fail", |_| async {
                Err(ToolError::new(ErrorCode::NotFound, "Nothing there.").with("candidates", json!([])))
            }),
        ])
    }

    async fn answer(ops: &Ops, line: &str) -> Value {
        serde_json::from_str(&ops.answer(line).await).unwrap()
    }

    #[tokio::test]
    async fn a_request_is_answered_by_the_operation_it_names() {
        let ops = echo();
        assert_eq!(ops.names(), ["echo", "fail"]);
        assert_eq!(
            answer(&ops, r#"{"op":"echo","params":{"a":1}}"#).await,
            json!({"ok": true, "result": {"got": {"a": 1}}})
        );
        // Without params: an empty object.
        assert_eq!(answer(&ops, r#"{"op":"echo"}"#).await, json!({"ok": true, "result": {"got": {}}}));
        assert_eq!(
            answer(&ops, r#"{"op":"fail"}"#).await,
            json!({"ok": false, "error": {"error": "not_found", "message": "Nothing there.", "candidates": []}})
        );
    }

    #[tokio::test]
    async fn an_unknown_operation_and_an_unreadable_line_are_invalid_input() {
        let ops = echo();
        for line in [r#"{"op":"approve"}"#, r#"{"params":{}}"#, "not json", "[1]"] {
            let answer = answer(&ops, line).await;
            assert_eq!(answer["ok"], false, "{line}");
            assert_eq!(answer["error"]["error"], "invalid_input", "{line}");
        }
    }

    #[test]
    fn only_inside_callers_can_be_named() {
        assert_eq!(inside_caller("cli").unwrap(), Caller::cli());
        assert_eq!(inside_caller("stdio").unwrap(), Caller::stdio());
        for other in ["connection", "bot", "", "CLI"] {
            assert_eq!(inside_caller(other).unwrap_err().code, ErrorCode::InvalidInput, "{other}");
        }
    }

    #[test]
    fn answers_are_read_back_as_results_and_errors() {
        assert_eq!(read_answer(r#"{"ok":true,"result":{"a":1}}"#).unwrap(), json!({"a": 1}));
        let error =
            read_answer(r#"{"ok":false,"error":{"error":"slow_down","message":"m","retry_after_s":3}}"#)
                .unwrap_err();
        assert_eq!((error.code, error.message.as_str()), (ErrorCode::SlowDown, "m"));
        assert_eq!(error.extra.get("retry_after_s"), Some(&json!(3)));
        for bad in ["", "nope", r#"{"ok":true}"#, r#"{"ok":false}"#, r#"{"result":{}}"#] {
            assert_eq!(read_answer(bad).unwrap_err().code, ErrorCode::Internal, "{bad}");
        }
    }

    #[tokio::test]
    async fn no_service_is_server_unreachable() {
        let nowhere = std::env::temp_dir().join(format!("tenawa-no-service-{}.sock", std::process::id()));
        let client = Client::at(&nowhere);
        assert!(!client.reachable().await);
        let error = client.call(&Caller::cli(), "overview", json!({})).await.unwrap_err();
        assert_eq!(error.code, ErrorCode::ServerUnreachable);
    }

    #[tokio::test]
    async fn a_service_that_hangs_up_before_answering_is_server_unreachable() {
        let folder = std::env::temp_dir().join(format!("tenawa-hangup-{}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        let socket = folder.join("s.sock");
        let _ = std::fs::remove_file(&socket);
        let listener = tokio::net::UnixListener::bind(&socket).unwrap();
        let accepted = tokio::spawn(async move {
            let (stream, _) = listener.accept().await.unwrap();
            let mut line = String::new();
            let _ = BufReader::new(stream).read_line(&mut line).await;
            line
        });
        let error = Client::at(&socket).request("status", json!({})).await.unwrap_err();
        assert_eq!(error.code, ErrorCode::ServerUnreachable);
        assert_eq!(
            serde_json::from_str::<Value>(&accepted.await.unwrap()).unwrap(),
            json!({"op": "status", "params": {}})
        );
        let _ = std::fs::remove_dir_all(&folder);
    }

    /// A stand-in service on `socket` (see `async_stand_in`): the last
    /// answer is given again and again.
    fn stand_in(socket: &Path, answers: Vec<String>) -> Arc<std::sync::atomic::AtomicUsize> {
        crate::cli::testing::async_stand_in(socket, answers.into_iter().map(Some).collect(), true)
    }

    /// A socket's path in a folder of its own. The folder is emptied when it is made and removed when it is
    /// dropped, so hold it as long as the socket is used: a later run can have this one's process number, and
    /// a socket file left behind would stand in the way of its stand-in.
    fn scratch_socket(name: &str) -> (PathBuf, Scratch) {
        let scratch = Scratch::new(name);
        (scratch.0.join("s.sock"), scratch)
    }

    #[test]
    fn a_refusal_says_what_the_service_is_doing_beside_the_unchanged_code_and_nothing_else_does() {
        for ending_is in [Ending::Stopping, Ending::StartingOver] {
            let refused = refusal(ending_is);
            assert_eq!(refused.code, ErrorCode::ServerUnreachable);
            assert!(refused.message.contains("was not run"), "{}", refused.message);
            assert_eq!(ending(&refused), Some(ending_is));
            // What a client reads from the answer line is the same.
            let line = answer_line(Err(refused));
            assert_eq!(ending(&read_answer(&line).unwrap_err()), Some(ending_is));
        }
        // No service, a service that went away, and other errors: no ending.
        assert_eq!(ending(&went_away()), None);
        let no_service = ToolError::new(ErrorCode::ServerUnreachable, "not there");
        assert_eq!(ending(&no_service), None);
        let other = ToolError::new(ErrorCode::Internal, "x").with(ENDING_KEY, json!("stopping"));
        assert_eq!(ending(&other), None, "only server_unreachable says what the service is doing");
    }

    #[tokio::test(start_paused = true)]
    async fn a_request_refused_because_the_service_starts_over_is_asked_once_more_after_the_wait() {
        let (socket, _folder) = scratch_socket("restart");
        let ok = answer_line(Ok(json!({"left": true})));
        let seen = stand_in(&socket, vec![answer_line(Err(refusal(Ending::StartingOver))), ok]);
        let asked = tokio::time::Instant::now();
        let answer = Client::at(&socket).request_through_restart("status", json!({})).await;
        assert_eq!(answer.unwrap(), json!({"left": true}));
        assert_eq!(seen.load(std::sync::atomic::Ordering::SeqCst), 2);
        assert_eq!(asked.elapsed(), RESTART_WAIT);

        // A service that is still starting over answers the second ask: that
        // is the answer, and there is no third.
        let (socket, _twice) = scratch_socket("restart-twice");
        let seen = stand_in(&socket, vec![answer_line(Err(refusal(Ending::StartingOver)))]);
        let answer = Client::at(&socket)
            .waiting(Duration::from_millis(5))
            .request_through_restart("status", json!({}))
            .await;
        assert_eq!(ending(&answer.unwrap_err()), Some(Ending::StartingOver));
        assert_eq!(seen.load(std::sync::atomic::Ordering::SeqCst), 2);
    }

    #[tokio::test(start_paused = true)]
    async fn a_request_refused_because_the_service_stops_is_not_asked_again() {
        let (socket, _folder) = scratch_socket("stop");
        let seen = stand_in(&socket, vec![answer_line(Err(refusal(Ending::Stopping)))]);
        let answer = Client::at(&socket).request_through_restart("status", json!({})).await;
        assert_eq!(ending(&answer.unwrap_err()), Some(Ending::Stopping));
        assert_eq!(seen.load(std::sync::atomic::Ordering::SeqCst), 1);
    }

    #[tokio::test(start_paused = true)]
    async fn a_request_that_failed_in_any_way_but_the_starting_over_refusal_is_not_asked_again() {
        // An end-of-file can follow a request that ran: asked again, it would run twice.
        let ok = answer_line(Ok(json!({"left": true})));
        let other = answer_line(Err(ToolError::new(ErrorCode::NotFound, "nothing there")));
        let stopping = answer_line(Err(refusal(Ending::Stopping)));
        for (name, script, code) in [
            ("closed", vec![None, Some(ok.clone())], ErrorCode::ServerUnreachable),
            ("other", vec![Some(other), Some(ok.clone())], ErrorCode::NotFound),
            ("unreadable", vec![Some("not an answer".to_string()), Some(ok.clone())], ErrorCode::Internal),
            ("stopping", vec![Some(stopping), Some(ok)], ErrorCode::ServerUnreachable),
        ] {
            let (socket, _folder) = scratch_socket(name);
            let seen = crate::cli::testing::async_stand_in(&socket, script, true);
            let answer = Client::at(&socket).request_through_restart("status", json!({})).await;
            assert_eq!(answer.unwrap_err().code, code, "{name}");
            assert_eq!(seen.load(std::sync::atomic::Ordering::SeqCst), 1, "{name}: asked again");
        }
    }
}
