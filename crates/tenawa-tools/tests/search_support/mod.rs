//! Helpers for the tests of `find_conversations` and `accounts`: a desk with
//! a scratch home folder, synthetic conversation logs (every line is made
//! up; nothing is copied from a real log), a stand-in for the layer that
//! joins several computers, a fake limits address and a tiny local HTTP
//! server.
#![allow(dead_code)]

use crate::common::{HOST, START, Scratch, at};
use serde_json::{Value, json};
use std::collections::VecDeque;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::SystemTime;
use tenawa_agents::{AgentSet, USER_DIR_NAME};
use tenawa_core::{ErrorCode, ToolError, ToolResult};
use tenawa_engine::Engine;
use tenawa_engine::fake::FakeEngine;
use tenawa_session::Audience;
use tenawa_store::Store;
use tenawa_tools::search::{self, FetchError, LimitsFetch, Setup};
use tenawa_tools::{
    BoxFuture, Caller, ComputerSessions, Computers, Dispatcher, HiddenSessions, ManualClock, ThisComputer,
    ToolContext, ToolSet,
};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

/// One computer with a scratch home folder and the two search tools.
pub struct Desk {
    pub scratch: Scratch,
    pub store: Store,
    pub engine: FakeEngine,
    pub clock: Arc<ManualClock>,
    pub context: ToolContext,
    pub home: PathBuf,
    pub fetch: Arc<FakeFetch>,
}

impl Desk {
    /// With the built-in agent definitions.
    pub fn new() -> Desk {
        Desk::with_agents(&[])
    }

    /// With the built-in definitions plus these user files (`(file name, text)`).
    /// `{home}` in a text stands for the scratch home folder.
    pub fn with_agents(files: &[(&str, &str)]) -> Desk {
        let scratch = Scratch::new();
        let home = scratch.root.join("home");
        fs::create_dir_all(&home).unwrap();
        let dirs = scratch.dirs();
        // The store makes its folders itself, before anything is written into them: on Windows a folder that an
        // elevated process makes belongs to the Administrators group, and the store refuses it.
        let store = Store::open(&dirs).unwrap();
        let user_dir = dirs.config.join(USER_DIR_NAME);
        fs::create_dir_all(&user_dir).unwrap();
        // With forward slashes: a backslash begins an escape in a TOML string, and Windows takes both.
        let in_definition = home.to_string_lossy().replace('\\', "/");
        for (name, text) in files {
            fs::write(user_dir.join(name), text.replace("{home}", &in_definition)).unwrap();
        }
        let agents = AgentSet::load(&user_dir);
        assert!(agents.rejected().is_empty(), "{:?}", agents.rejected());
        let engine = FakeEngine::new();
        let clock = Arc::new(ManualClock::new(at(START)));
        let shared: Arc<dyn Engine> = Arc::new(engine.clone());
        let context = ToolContext::new(shared, store.clone(), agents, HOST, clock.clone());
        Desk { scratch, store, engine, clock, context, home, fetch: Arc::new(FakeFetch::default()) }
    }

    /// How the tools are set up here: the scratch home and the fake limits address.
    pub fn setup(&self) -> Setup {
        Setup::new().home(&self.home).fetch(self.fetch.clone())
    }

    /// A dispatcher that knows this computer only.
    pub fn dispatcher(&self) -> Dispatcher {
        self.dispatcher_with(self.setup())
    }

    pub fn dispatcher_with(&self, setup: Setup) -> Dispatcher {
        Dispatcher::new(self.context.clone(), ToolSet::new(search::tools_with(setup)).unwrap())
    }

    /// A dispatcher that reaches the computers of `fleet` as well.
    pub fn dispatcher_over(&self, fleet: Arc<Fleet>) -> Dispatcher {
        let context = self.context.clone().with_computers(fleet);
        Dispatcher::new(context, ToolSet::new(search::tools_with(self.setup())).unwrap())
    }

    /// Three computers: this one, `mb` and `air`.
    pub fn fleet(&self) -> Arc<Fleet> {
        Arc::new(Fleet {
            this: self.context.this_computer().clone(),
            answers: Mutex::new(Vec::new()),
            handed: Mutex::new(Vec::new()),
        })
    }

    /// Where the built-in `claude` definition keeps its logs.
    pub fn claude_dir(&self) -> PathBuf {
        self.home.join(".claude").join("projects")
    }

    /// Where the built-in `codex` definition keeps its logs.
    pub fn codex_dir(&self) -> PathBuf {
        self.home.join(".codex").join("sessions")
    }

    /// A Claude conversation of one prompt and one reply, both at `time`,
    /// run in `/work/<session>`.
    pub fn claude_talk(&self, session: &str, time: &str, prompt: &str, reply: &str) -> PathBuf {
        claude_talk_in(&self.claude_dir(), session, time, prompt, reply)
    }

    /// A Codex conversation of one prompt and one reply, both at `time`,
    /// run in `/work/<session>`.
    pub fn codex_talk(&self, session: &str, time: &str, prompt: &str, reply: &str) -> PathBuf {
        let cwd = format!("/work/{session}");
        let lines = [
            codex_meta(time, session, &cwd),
            codex_message(time, "user", "<environment_context>\n  <cwd>/elsewhere</cwd>"),
            codex_message(time, "user", prompt),
            codex_message(time, "assistant", reply),
        ];
        let name = format!("rollout-{}-{session}.jsonl", time.replace(':', "-"));
        write_log(&self.codex_dir().join("2026/03/01").join(name), &lines, time)
    }

    /// The settings file with this text.
    pub fn settings(&self, text: &str) {
        fs::write(self.store.settings_path(), text).unwrap();
    }

    /// The history file as it is on disk.
    pub fn history_file(&self) -> String {
        fs::read_to_string(self.store.data_dir().join("history.jsonl")).unwrap_or_default()
    }
}

/// A path as it stands inside a JSON text. The backslashes of Windows are doubled there, so a look for the path as the
/// system writes it would find nothing whatever the text holds. Where a path has none it is the path.
pub fn in_json(path: &Path) -> String {
    let quoted = Value::from(path.to_string_lossy().into_owned()).to_string();
    quoted[1..quoted.len() - 1].to_string()
}

/// A Claude conversation in the log folder `dir`.
pub fn claude_talk_in(dir: &Path, session: &str, time: &str, prompt: &str, reply: &str) -> PathBuf {
    let cwd = format!("/work/{session}");
    let lines = [claude_user(time, session, &cwd, prompt), claude_reply(time, session, &cwd, reply)];
    let project = format!("-work-{session}");
    write_log(&dir.join(project).join(format!("{session}.jsonl")), &lines, time)
}

/// A user prompt in Claude Code's format.
pub fn claude_user(time: &str, session: &str, cwd: &str, text: &str) -> String {
    json!({"type": "user", "timestamp": time, "sessionId": session, "cwd": cwd, "isSidechain": false,
        "message": {"role": "user", "content": text}})
    .to_string()
}

/// A reply in Claude Code's format.
pub fn claude_reply(time: &str, session: &str, cwd: &str, text: &str) -> String {
    json!({"type": "assistant", "timestamp": time, "sessionId": session, "cwd": cwd, "isSidechain": false,
        "message": {"role": "assistant", "content": [{"type": "text", "text": text}]}})
    .to_string()
}

/// The first record of a Codex log.
pub fn codex_meta(time: &str, id: &str, cwd: &str) -> String {
    json!({"timestamp": time, "type": "session_meta", "payload": {"id": id, "timestamp": time, "cwd": cwd}})
        .to_string()
}

/// A message in Codex's format.
pub fn codex_message(time: &str, role: &str, text: &str) -> String {
    let kind = if role == "assistant" { "output_text" } else { "input_text" };
    json!({"timestamp": time, "type": "response_item", "payload": {"type": "message", "role": role,
        "content": [{"type": kind, "text": text}]}})
    .to_string()
}

/// Codex's record of the account limits as they stood at `time`.
pub fn codex_limits(time: &str, limits: Value) -> String {
    json!({"timestamp": time, "type": "event_msg", "payload": {"type": "token_count", "rate_limits": limits}})
        .to_string()
}

/// Write a log file and set when it was last modified.
pub fn write_log(path: &Path, lines: &[String], modified: &str) -> PathBuf {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    let mut text = lines.join("\n");
    text.push('\n');
    fs::write(path, text).unwrap();
    let file = fs::File::options().write(true).open(path).unwrap();
    file.set_modified(SystemTime::from(at(modified))).unwrap();
    path.to_path_buf()
}

/// One call handed over to another computer.
#[derive(Debug, Clone, PartialEq)]
pub struct Handed {
    pub host: String,
    pub caller: String,
    pub tool: String,
    pub input: Value,
}

/// What another computer does with a call.
#[derive(Clone)]
pub enum Answer {
    /// It answers with this.
    Says(ToolResult),
    /// It never answers.
    Silent,
}

/// Three computers: `studio` (this one), `mb` and `air`. What `mb` and `air`
/// answer is set per tool; without an answer set they are not reachable.
pub struct Fleet {
    this: Arc<ThisComputer>,
    answers: Mutex<Vec<(String, String, Answer)>>,
    handed: Mutex<Vec<Handed>>,
}

pub fn unavailable(host: &str) -> ToolError {
    ToolError::new(ErrorCode::HostUnavailable, format!("{host} is asleep or switched off."))
}

impl Fleet {
    /// From now on `host` answers calls of `tool` with `answer`.
    pub fn answer(&self, host: &str, tool: &str, answer: Answer) {
        let mut answers = self.answers.lock().unwrap();
        answers.retain(|(known_host, known_tool, _)| !(known_host == host && known_tool == tool));
        answers.push((host.to_string(), tool.to_string(), answer));
    }

    pub fn says(&self, host: &str, tool: &str, result: Value) {
        self.answer(host, tool, Answer::Says(Ok(result)));
    }

    /// The calls handed over so far.
    pub fn handed(&self) -> Vec<Handed> {
        self.handed.lock().unwrap().clone()
    }
}

impl Computers for Fleet {
    fn this_host(&self) -> &str {
        self.this.host()
    }

    fn hosts(&self) -> Vec<String> {
        vec![HOST.to_string(), "mb".to_string(), "air".to_string()]
    }

    fn sessions<'a>(
        &'a self,
        audience: Audience,
        host: Option<&'a str>,
    ) -> BoxFuture<'a, Vec<ComputerSessions>> {
        Box::pin(async move {
            let mut answers = Vec::new();
            if host.is_none_or(|host| host == HOST) {
                answers.push(ComputerSessions {
                    host: HOST.to_string(),
                    sessions: self.this.sessions(audience).await,
                });
            }
            for other in ["mb", "air"] {
                if host.is_none_or(|host| host == other) {
                    answers.push(ComputerSessions {
                        host: other.to_string(),
                        sessions: Err(unavailable(other)),
                    });
                }
            }
            answers
        })
    }

    fn hidden(&self) -> BoxFuture<'_, ToolResult<HiddenSessions>> {
        Box::pin(async move {
            let mut hidden = HiddenSessions::new();
            hidden.add_now(HOST, self.this.hidden()?);
            Ok(hidden)
        })
    }

    fn run<'a>(
        &'a self,
        host: &'a str,
        caller: &'a Caller,
        tool: &'a str,
        input: Value,
    ) -> BoxFuture<'a, ToolResult> {
        Box::pin(async move {
            self.handed.lock().unwrap().push(Handed {
                host: host.to_string(),
                caller: caller.name().to_string(),
                tool: tool.to_string(),
                input,
            });
            let answer = self
                .answers
                .lock()
                .unwrap()
                .iter()
                .find(|(known_host, known_tool, _)| known_host == host && known_tool == tool)
                .map(|(_, _, answer)| answer.clone());
            match answer {
                Some(Answer::Says(result)) => result,
                Some(Answer::Silent) => std::future::pending().await,
                None if host == HOST => Err(ToolError::new(
                    ErrorCode::Internal,
                    format!("{tool} was handed over to this computer itself"),
                )),
                None => Err(unavailable(host)),
            }
        })
    }
}

/// A limits address that answers what the test says and remembers what it
/// was asked for.
#[derive(Default)]
pub struct FakeFetch {
    answers: Mutex<VecDeque<Result<Value, FetchError>>>,
    asked: Mutex<Vec<String>>,
}

impl FakeFetch {
    /// The next fetch gets this.
    pub fn next(&self, answer: Result<Value, FetchError>) {
        self.answers.lock().unwrap().push_back(answer);
    }

    /// The addresses fetched so far.
    pub fn asked(&self) -> Vec<String> {
        self.asked.lock().unwrap().clone()
    }
}

impl LimitsFetch for FakeFetch {
    fn fetch<'a>(&'a self, url: &'a str) -> BoxFuture<'a, Result<Value, FetchError>> {
        Box::pin(async move {
            self.asked.lock().unwrap().push(url.to_string());
            self.answers.lock().unwrap().pop_front().unwrap_or(Err(FetchError::Unreachable))
        })
    }
}

/// A local HTTP server on `127.0.0.1:0` that answers every request with one
/// fixed response and remembers the requests it got.
pub struct Server {
    pub port: u16,
    requests: Arc<Mutex<Vec<String>>>,
    task: tokio::task::JoinHandle<()>,
}

impl Server {
    /// A server that answers with these raw bytes (status line, headers,
    /// empty line, body) and closes. `None`: it accepts and never answers.
    pub async fn raw(response: Option<Vec<u8>>) -> Server {
        let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let requests = Arc::new(Mutex::new(Vec::new()));
        let seen = requests.clone();
        let task = tokio::spawn(async move {
            let mut held = Vec::new();
            loop {
                let Ok((mut stream, _)) = listener.accept().await else { return };
                let mut request = Vec::new();
                let mut buffer = [0_u8; 1024];
                // Read the request head. A TLS hello (it starts with byte 22)
                // is answered at once, in plain HTTP, as a server that does
                // not speak TLS would.
                while !request.windows(4).any(|window| window == b"\r\n\r\n") && request.first() != Some(&22)
                {
                    match stream.read(&mut buffer).await {
                        Ok(0) | Err(_) => break,
                        Ok(read) => request.extend_from_slice(&buffer[..read]),
                    }
                }
                seen.lock().unwrap().push(String::from_utf8_lossy(&request).into_owned());
                match &response {
                    Some(response) => {
                        let _ = stream.write_all(response).await;
                        let _ = stream.shutdown().await;
                    }
                    None => held.push(stream),
                }
            }
        });
        Server { port, requests, task }
    }

    /// A server that answers `status` with this body.
    pub async fn answering(status: &str, content_type: &str, body: &[u8]) -> Server {
        let mut response = format!(
            "HTTP/1.1 {status}\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            body.len()
        )
        .into_bytes();
        response.extend_from_slice(body);
        Server::raw(Some(response)).await
    }

    /// A server that answers with this JSON.
    pub async fn json(value: &Value) -> Server {
        Server::answering("200 OK", "application/json", value.to_string().as_bytes()).await
    }

    /// The address of `path` on this server.
    pub fn url(&self, path: &str) -> String {
        format!("http://127.0.0.1:{}{path}", self.port)
    }

    /// The requests received so far (head only).
    pub fn requests(&self) -> Vec<String> {
        self.requests.lock().unwrap().clone()
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        self.task.abort();
    }
}

/// A port on which nothing listens.
pub async fn closed_port() -> u16 {
    let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
    listener.local_addr().unwrap().port()
}
