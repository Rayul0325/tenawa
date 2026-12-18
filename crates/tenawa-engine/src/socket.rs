//! The real client: this computer's engine over its Unix socket.
//!
//! Every call opens its own short connection (connect, greet, ask), so there
//! is no shared state to repair after a drop: the next call simply connects
//! again. A subscription and an attach stream each own one connection for
//! their lifetime; the subscription reconnects and subscribes again by itself.
//!
//! Nothing here starts, stops or restarts an engine. "Down" is detected by
//! failing to connect, never by running an engine command.

use crate::attach::{AttachBackend, AttachCommand, AttachEnd, AttachEvent, AttachRequest, Attachment};
use crate::changes::{Change, ChangeStream, SnapshotCause, SubscribeOptions, Translator};
use crate::engine::{BoxFuture, Engine, callable};
use crate::error::EngineError;
use crate::types::{Terminal, is_local_address};
use crate::wire::OwnedWriteHalf;
use crate::wire::{
    KIND_CLOSE, KIND_CREDIT, KIND_DATA, KIND_FOCUS, KIND_RESIZE, Line, RPC_CHANNEL, encode_frame,
    parse_message, read_frame, reply_result, request_text,
};
use serde_json::Value;
use std::mem::{Discriminant, discriminant};
use std::path::{Path, PathBuf};
use std::time::Duration;
use tokio::io::{AsyncRead, AsyncWriteExt};
use tokio::sync::mpsc;
use tokio::time::{Instant, timeout};

/// How long a call waits for the engine's answer unless told otherwise. Long
/// enough for a send that waits for a person's unfinished draft (60 s).
pub const DEFAULT_CALL_TIMEOUT: Duration = Duration::from_secs(75);
/// How long connecting and greeting the engine may take.
pub const DEFAULT_CONNECT_TIMEOUT: Duration = Duration::from_secs(5);

/// The id of the one request an attach connection makes.
const ATTACH_REQUEST_ID: u64 = 2;

/// This computer's engine, reached over its socket. Cheap to create and to
/// clone: it holds no connection.
#[derive(Debug, Clone)]
pub struct SocketEngine {
    socket: PathBuf,
    call_timeout: Duration,
    connect_timeout: Duration,
}

impl SocketEngine {
    /// A client for the engine listening on `socket` (see
    /// [`crate::socket_path_from`]). Nothing is connected yet.
    pub fn new(socket: impl Into<PathBuf>) -> SocketEngine {
        SocketEngine {
            socket: socket.into(),
            call_timeout: DEFAULT_CALL_TIMEOUT,
            connect_timeout: DEFAULT_CONNECT_TIMEOUT,
        }
    }

    /// The limit for calls that name none.
    #[must_use]
    pub fn with_call_timeout(mut self, limit: Duration) -> SocketEngine {
        self.call_timeout = limit;
        self
    }

    /// The limit for connecting and greeting.
    #[must_use]
    pub fn with_connect_timeout(mut self, limit: Duration) -> SocketEngine {
        self.connect_timeout = limit;
        self
    }

    /// The engine socket this client talks to.
    pub fn socket(&self) -> &Path {
        &self.socket
    }

    /// Connect and greet within `budget` (and the connect limit). Until the
    /// greeting is answered nothing was asked of the engine, so running out
    /// of time here is "down", not "timeout".
    async fn open(&self, framed: bool, budget: Duration) -> Result<Line, EngineError> {
        let limit = self.connect_timeout.min(budget);
        let greeted = async {
            let mut line = Line::connect(&self.socket).await?;
            line.hello(framed).await?;
            Ok(line)
        };
        match timeout(limit, greeted).await {
            Ok(result) => result,
            Err(_) => Err(EngineError::down(format!(
                "{}: no answer to the greeting within {limit:?}",
                self.socket.display()
            ))),
        }
    }

    async fn call_once(&self, method: &str, params: Value, limit: Duration) -> Result<Value, EngineError> {
        callable(method)?;
        let started = Instant::now();
        let mut line = self.open(false, limit).await?;
        let remaining = limit.saturating_sub(started.elapsed());
        match timeout(remaining, line.request(method, &params)).await {
            Ok(result) => result,
            Err(_) => Err(EngineError::Timeout { method: method.to_string(), limit }),
        }
    }

    /// Keep one subscription alive until the consumer goes away.
    async fn follow(self, options: SubscribeOptions, sender: mpsc::Sender<Change>) {
        let mut had_snapshot = false;
        let mut announced: Option<Discriminant<EngineError>> = None;
        loop {
            let error = match self.follow_once(&options, &sender, &mut had_snapshot, &mut announced).await {
                Ok(()) => return,
                Err(error) => error,
            };
            // Say that the engine is unreachable once, not once per attempt.
            if announced != Some(discriminant(&error)) {
                announced = Some(discriminant(&error));
                if sender.send(Change::Disconnected { error }).await.is_err() {
                    return;
                }
            }
            tokio::time::sleep(options.retry_every).await;
        }
    }

    /// One connection's worth of a subscription. `Ok` when the consumer is
    /// gone; `Err` when the connection is (so the caller tries again).
    async fn follow_once(
        &self,
        options: &SubscribeOptions,
        sender: &mpsc::Sender<Change>,
        had_snapshot: &mut bool,
        announced: &mut Option<Discriminant<EngineError>>,
    ) -> Result<(), EngineError> {
        let mut line = self.open(false, self.connect_timeout).await?;
        let subscribed = timeout(self.connect_timeout, line.request("events.subscribe", &options.params))
            .await
            .map_err(|_| EngineError::down("no answer to events.subscribe"))??;
        let mut translator = Translator::default();
        let cause = if *had_snapshot { SnapshotCause::Reconnected } else { SnapshotCause::Initial };
        let snapshot = translator.snapshot(&subscribed, cause)?;
        *had_snapshot = true;
        *announced = None;
        if sender.send(snapshot).await.is_err() {
            return Ok(());
        }
        loop {
            let message = timeout(options.silence_limit, line.next_message())
                .await
                .map_err(|_| EngineError::down(format!("silent for {:?}", options.silence_limit)))??;
            if let Some(change) = translator.notification(&message)?
                && sender.send(change).await.is_err()
            {
                return Ok(());
            }
        }
    }

    async fn attach_once(&self, request: AttachRequest) -> Result<Attachment, EngineError> {
        if !is_local_address(&request.terminal) {
            return Err(EngineError::NotLocal { terminal: request.terminal });
        }
        let limit = request.timeout.unwrap_or(self.call_timeout);
        let started = Instant::now();
        let (mut reader, mut writer) = self.open(true, limit).await?.into_halves();
        let text = request_text(ATTACH_REQUEST_ID, "terminal.attach", &request.to_params());
        writer
            .write_all(&encode_frame(RPC_CHANNEL, KIND_DATA, text.as_bytes()))
            .await
            .map_err(|error| EngineError::down(format!("connection lost: {error}")))?;
        let remaining = limit.saturating_sub(started.elapsed());
        let answer = match timeout(remaining, attach_reply(&mut reader)).await {
            Ok(result) => result?,
            Err(_) => return Err(EngineError::Timeout { method: "terminal.attach".to_string(), limit }),
        };
        let channel = answer
            .get("channel")
            .and_then(Value::as_u64)
            .and_then(|channel| u32::try_from(channel).ok())
            .ok_or_else(|| EngineError::Protocol("terminal.attach answered without a channel".to_string()))?;
        let terminal = Terminal::from_raw(answer.get("terminal").cloned().unwrap_or(Value::Null))?;

        let (mut attachment, AttachBackend { events, commands }) = Attachment::open(terminal, answer);
        let reading = tokio::spawn(read_stream(reader, channel, events));
        let writing = tokio::spawn(write_stream(writer, channel, commands));
        // Dropping the attachment ends both, which closes the connection.
        attachment.own_tasks(vec![reading.abort_handle(), writing.abort_handle()]);
        Ok(attachment)
    }
}

impl Engine for SocketEngine {
    fn call<'a>(
        &'a self,
        method: &'a str,
        params: Value,
        timeout: Option<Duration>,
    ) -> BoxFuture<'a, Result<Value, EngineError>> {
        Box::pin(self.call_once(method, params, timeout.unwrap_or(self.call_timeout)))
    }

    fn subscribe(&self, options: SubscribeOptions) -> ChangeStream {
        let (sender, mut stream) = ChangeStream::channel(options.capacity);
        let task = tokio::spawn(self.clone().follow(options, sender));
        // Dropping the stream ends the task, which closes the connection.
        stream.own_task(task.abort_handle());
        stream
    }

    fn attach(&self, request: AttachRequest) -> BoxFuture<'_, Result<Attachment, EngineError>> {
        Box::pin(self.attach_once(request))
    }
}

/// The engine's answer to the attach request. Anything else that arrives
/// first (another channel, another reply) is not ours and is skipped.
async fn attach_reply<R: AsyncRead + Unpin>(reader: &mut R) -> Result<Value, EngineError> {
    loop {
        let frame =
            read_frame(reader).await?.ok_or_else(|| EngineError::down("the engine closed the connection"))?;
        if frame.channel != RPC_CHANNEL || frame.kind != KIND_DATA {
            continue;
        }
        let message = parse_message(&frame.payload)?;
        if message.get("id").and_then(Value::as_u64) == Some(ATTACH_REQUEST_ID) {
            return reply_result(message);
        }
    }
}

/// Engine to consumer: output, grid changes and the end of the stream.
async fn read_stream<R: AsyncRead + Unpin>(mut reader: R, channel: u32, events: mpsc::Sender<AttachEvent>) {
    let end = loop {
        let frame = match read_frame(&mut reader).await {
            Ok(Some(frame)) => frame,
            Ok(None) => {
                break AttachEnd::Lost { error: EngineError::down("the engine closed the connection") };
            }
            Err(error) => break AttachEnd::Lost { error },
        };
        if frame.channel != channel {
            continue;
        }
        let event = match (frame.kind, frame.payload.as_slice()) {
            (KIND_DATA, _) => AttachEvent::Output(frame.payload),
            (KIND_RESIZE, [c0, c1, r0, r1, ..]) => AttachEvent::Resize {
                cols: u16::from_le_bytes([*c0, *c1]),
                rows: u16::from_le_bytes([*r0, *r1]),
            },
            (KIND_CLOSE, payload) => break AttachEnd::from_close(payload),
            _ => continue,
        };
        if events.send(event).await.is_err() {
            return;
        }
    };
    let _ = events.send(AttachEvent::End(end)).await;
}

/// Consumer to engine: input, size, focus, detach and flow-control credit.
async fn write_stream(mut writer: OwnedWriteHalf, channel: u32, mut commands: mpsc::Receiver<AttachCommand>) {
    while let Some(command) = commands.recv().await {
        if writer.write_all(&command_frame(channel, command)).await.is_err() {
            return;
        }
    }
}

/// The frame that carries one command to the engine.
fn command_frame(channel: u32, command: AttachCommand) -> Vec<u8> {
    match command {
        AttachCommand::Input(bytes) => encode_frame(channel, KIND_DATA, &bytes),
        AttachCommand::Resize { cols, rows } => {
            let (cols, rows) = (cols.to_le_bytes(), rows.to_le_bytes());
            encode_frame(channel, KIND_RESIZE, &[cols[0], cols[1], rows[0], rows[1]])
        }
        AttachCommand::Focus(focused) => encode_frame(channel, KIND_FOCUS, &[u8::from(focused)]),
        AttachCommand::Detach => encode_frame(channel, KIND_CLOSE, &[]),
        // The engine sends at most 256 KiB it has no credit for: without this
        // the stream stalls there.
        AttachCommand::Consumed(bytes) => encode_frame(channel, KIND_CREDIT, &bytes.to_le_bytes()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn rpc_frame(message: &Value) -> Vec<u8> {
        encode_frame(RPC_CHANNEL, KIND_DATA, message.to_string().as_bytes())
    }

    #[tokio::test]
    async fn the_attach_answer_is_picked_out_of_whatever_else_arrives() {
        let mut bytes = encode_frame(5, KIND_DATA, b"output of some other stream");
        bytes.extend(encode_frame(RPC_CHANNEL, KIND_CREDIT, &[0, 0, 0, 0]));
        bytes.extend(rpc_frame(&json!({"jsonrpc": "2.0", "id": 99, "result": {"channel": 9}})));
        bytes
            .extend(rpc_frame(&json!({"jsonrpc": "2.0", "id": ATTACH_REQUEST_ID, "result": {"channel": 1}})));
        let mut reader = bytes.as_slice();
        assert_eq!(attach_reply(&mut reader).await.unwrap(), json!({"channel": 1}));

        let refused = rpc_frame(&json!({"jsonrpc": "2.0", "id": ATTACH_REQUEST_ID,
            "error": {"code": -32000, "message": "t2 has finished", "data": {"kind": "finished"}}}));
        assert!(attach_reply(&mut refused.as_slice()).await.unwrap_err().is_finished());
        assert!(attach_reply(&mut [].as_slice()).await.unwrap_err().is_down());
    }

    async fn events_of(bytes: Vec<u8>, channel: u32) -> Vec<AttachEvent> {
        let (sender, mut receiver) = mpsc::channel(16);
        read_stream(bytes.as_slice(), channel, sender).await;
        let mut events = Vec::new();
        while let Some(event) = receiver.recv().await {
            events.push(event);
        }
        events
    }

    #[tokio::test]
    async fn stream_frames_become_events() {
        let mut bytes = encode_frame(3, KIND_DATA, b"first paint");
        bytes.extend(encode_frame(4, KIND_DATA, b"another stream's output"));
        bytes.extend(rpc_frame(&json!({"jsonrpc": "2.0", "method": "event", "params": {}})));
        bytes.extend(encode_frame(3, KIND_RESIZE, &[100, 0, 40, 0]));
        bytes.extend(encode_frame(3, 77, b"a kind from the future"));
        bytes.extend(encode_frame(3, KIND_CLOSE, br#"{"reason":"exited","exit_code":0,"signal":null}"#));
        bytes.extend(encode_frame(3, KIND_DATA, b"never read"));
        let events = events_of(bytes, 3).await;
        assert_eq!(events.len(), 3, "{events:?}");
        assert_eq!(events[0], AttachEvent::Output(b"first paint".to_vec()));
        assert_eq!(events[1], AttachEvent::Resize { cols: 100, rows: 40 });
        assert!(matches!(&events[2], AttachEvent::End(end) if end.exit_code() == Some(0)));
    }

    #[tokio::test]
    async fn a_stream_cut_off_ends_as_lost() {
        let events = events_of(encode_frame(1, KIND_DATA, b"x"), 1).await;
        assert_eq!(events[0], AttachEvent::Output(b"x".to_vec()));
        assert!(matches!(&events[1], AttachEvent::End(AttachEnd::Lost { error }) if error.is_down()));
    }

    #[test]
    fn commands_become_frames() {
        let frame = |command| command_frame(7, command);
        assert_eq!(frame(AttachCommand::Input(b"ls\n".to_vec())), encode_frame(7, KIND_DATA, b"ls\n"));
        assert_eq!(
            frame(AttachCommand::Resize { cols: 300, rows: 40 }),
            encode_frame(7, KIND_RESIZE, &[44, 1, 40, 0])
        );
        assert_eq!(frame(AttachCommand::Focus(true)), encode_frame(7, KIND_FOCUS, &[1]));
        assert_eq!(frame(AttachCommand::Focus(false)), encode_frame(7, KIND_FOCUS, &[0]));
        assert_eq!(frame(AttachCommand::Detach), encode_frame(7, KIND_CLOSE, &[]));
        assert_eq!(frame(AttachCommand::Consumed(70_000)), encode_frame(7, KIND_CREDIT, &[112, 17, 1, 0]));
    }
}
