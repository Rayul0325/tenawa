//! The attach stream: the raw channel to one terminal. Screen output comes
//! out, input goes in, window size changes are forwarded, and the end says
//! why the stream is over (the program's exit code included).

use crate::error::EngineError;
use crate::types::Terminal;
use serde_json::{Map, Value, json};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;
use tokio::sync::mpsc;
use tokio::task::AbortHandle;

/// What to attach to and how.
#[derive(Debug, Clone, PartialEq)]
pub struct AttachRequest {
    /// The terminal (`t7` or a name) on this computer.
    pub terminal: String,
    /// The viewer's size in cells.
    pub cols: u16,
    pub rows: u16,
    /// Scrollback lines to show first.
    pub history: u32,
    /// Watch only: never type or resize.
    pub observe: bool,
    /// Further `terminal.attach` arguments, passed unchanged.
    pub extra: Map<String, Value>,
    /// How long to wait for the engine to open the stream (`None`: the
    /// client's default).
    pub timeout: Option<Duration>,
}

impl AttachRequest {
    pub fn new(terminal: impl Into<String>, cols: u16, rows: u16) -> AttachRequest {
        AttachRequest {
            terminal: terminal.into(),
            cols,
            rows,
            history: 0,
            observe: false,
            extra: Map::new(),
            timeout: None,
        }
    }

    /// The arguments of `terminal.attach` for this request.
    pub fn to_params(&self) -> Value {
        let mut params = Map::new();
        params.insert("terminal".to_string(), json!(self.terminal));
        params.insert("cols".to_string(), json!(self.cols));
        params.insert("rows".to_string(), json!(self.rows));
        if self.history > 0 {
            params.insert("history".to_string(), json!(self.history));
        }
        if self.observe {
            params.insert("observe".to_string(), json!(true));
        }
        params.extend(self.extra.clone());
        Value::Object(params)
    }
}

/// Why an attach stream is over.
#[derive(Debug, Clone, PartialEq)]
pub enum AttachEnd {
    /// The engine closed the stream and said why: the program ended
    /// (`reason: exited` with its `exit_code`) or was lost. Words unchanged.
    Closed { reason: Option<String>, exit_code: Option<i64>, signal: Option<i64>, raw: Value },
    /// This side detached; the program keeps running.
    Detached,
    /// The connection to the engine was lost before it said why.
    Lost { error: EngineError },
}

impl AttachEnd {
    /// The program's exit code, when the engine reported one.
    pub fn exit_code(&self) -> Option<i64> {
        match self {
            AttachEnd::Closed { exit_code, .. } => *exit_code,
            _ => None,
        }
    }

    /// Read the engine's CLOSE payload: JSON with the reason, or empty after
    /// a detach.
    pub(crate) fn from_close(payload: &[u8]) -> AttachEnd {
        if payload.iter().all(u8::is_ascii_whitespace) {
            return AttachEnd::Detached;
        }
        let raw: Value = serde_json::from_slice(payload).unwrap_or(Value::Null);
        AttachEnd::Closed {
            reason: raw.get("reason").and_then(Value::as_str).map(str::to_string),
            exit_code: raw.get("exit_code").and_then(Value::as_i64),
            signal: raw.get("signal").and_then(Value::as_i64),
            raw,
        }
    }
}

/// What comes out of an attach stream.
#[derive(Debug, Clone, PartialEq)]
pub enum AttachEvent {
    /// Raw terminal output (the first one paints the current screen).
    Output(Vec<u8>),
    /// The terminal's grid changed (sent to observers that asked for it).
    Resize { cols: u16, rows: u16 },
    /// The stream is over.
    End(AttachEnd),
}

/// What goes into an attach stream.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AttachCommand {
    /// Raw input bytes for the program.
    Input(Vec<u8>),
    /// The viewer's window is now this size.
    Resize { cols: u16, rows: u16 },
    /// The viewer gained or lost focus.
    Focus(bool),
    /// Leave the stream; the program keeps running.
    Detach,
    /// The consumer took this many output bytes (flow control; sent by
    /// [`Attachment::next`] itself, never by callers).
    Consumed(u32),
}

/// The input side of an attach stream. Cheap to clone and to move to another
/// task.
#[derive(Debug, Clone)]
pub struct AttachInput {
    commands: mpsc::Sender<AttachCommand>,
    /// Set once the consumer has seen the end of the stream.
    ended: Arc<AtomicBool>,
}

impl AttachInput {
    /// Type raw bytes into the program.
    pub async fn write(&self, bytes: &[u8]) -> Result<(), EngineError> {
        self.send(AttachCommand::Input(bytes.to_vec())).await
    }

    /// Tell the program its window is now this size.
    pub async fn resize(&self, cols: u16, rows: u16) -> Result<(), EngineError> {
        self.send(AttachCommand::Resize { cols, rows }).await
    }

    /// Tell the program the viewer gained or lost focus.
    pub async fn focus(&self, focused: bool) -> Result<(), EngineError> {
        self.send(AttachCommand::Focus(focused)).await
    }

    /// Leave the stream. The program keeps running; the stream then ends with
    /// [`AttachEnd::Detached`].
    pub async fn detach(&self) -> Result<(), EngineError> {
        self.send(AttachCommand::Detach).await
    }

    async fn send(&self, command: AttachCommand) -> Result<(), EngineError> {
        if self.ended.load(Ordering::SeqCst) {
            return Err(EngineError::StreamEnded);
        }
        self.commands.send(command).await.map_err(|_| EngineError::StreamEnded)
    }
}

/// One open attach stream.
#[derive(Debug)]
pub struct Attachment {
    terminal: Terminal,
    raw: Value,
    input: AttachInput,
    events: mpsc::Receiver<AttachEvent>,
    ended: Option<AttachEnd>,
    tasks: Vec<AbortHandle>,
}

/// The far side of an [`Attachment`]: what an engine implementation holds to
/// feed output in and take commands out.
#[derive(Debug)]
pub struct AttachBackend {
    /// Deliver output and the end of the stream to the consumer.
    pub events: mpsc::Sender<AttachEvent>,
    /// What the consumer typed, resized or asked for, and how much output
    /// it has taken ([`AttachCommand::Consumed`]).
    pub commands: mpsc::Receiver<AttachCommand>,
}

impl Attachment {
    /// A stream and its far side. `terminal` and `raw` are the engine's
    /// answer to `terminal.attach`.
    pub fn open(terminal: Terminal, raw: Value) -> (Attachment, AttachBackend) {
        let (command_sender, commands) = mpsc::channel(64);
        let (event_sender, events) = mpsc::channel(64);
        let attachment = Attachment {
            terminal,
            raw,
            input: AttachInput { commands: command_sender, ended: Arc::new(AtomicBool::new(false)) },
            events,
            ended: None,
            tasks: Vec::new(),
        };
        (attachment, AttachBackend { events: event_sender, commands })
    }

    pub(crate) fn own_tasks(&mut self, tasks: Vec<AbortHandle>) {
        self.tasks = tasks;
    }

    /// The terminal as it was when the stream opened.
    pub fn terminal(&self) -> &Terminal {
        &self.terminal
    }

    /// The engine's whole answer to `terminal.attach`, unchanged.
    pub fn raw(&self) -> &Value {
        &self.raw
    }

    /// A handle for typing, resizing and detaching, usable from another task.
    pub fn input(&self) -> AttachInput {
        self.input.clone()
    }

    /// Type raw bytes into the program.
    pub async fn write(&self, bytes: &[u8]) -> Result<(), EngineError> {
        self.input.write(bytes).await
    }

    /// Tell the program its window is now this size.
    pub async fn resize(&self, cols: u16, rows: u16) -> Result<(), EngineError> {
        self.input.resize(cols, rows).await
    }

    /// Leave the stream; the program keeps running.
    pub async fn detach(&self) -> Result<(), EngineError> {
        self.input.detach().await
    }

    /// The next piece of output, or the end. After the end, every call
    /// returns that same end again.
    pub async fn next(&mut self) -> AttachEvent {
        if let Some(end) = &self.ended {
            return AttachEvent::End(end.clone());
        }
        let event = self.events.recv().await.unwrap_or_else(|| {
            AttachEvent::End(AttachEnd::Lost { error: EngineError::down("the attach stream stopped") })
        });
        match &event {
            AttachEvent::Output(bytes) => {
                // The consumer has these bytes now: let the engine send more.
                let taken = u32::try_from(bytes.len()).unwrap_or(u32::MAX);
                let _ = self.input.commands.send(AttachCommand::Consumed(taken)).await;
            }
            AttachEvent::Resize { .. } => {}
            AttachEvent::End(end) => {
                self.ended = Some(end.clone());
                self.input.ended.store(true, Ordering::SeqCst);
            }
        }
        event
    }

    /// Read to the end of the stream, dropping the output, and say why it
    /// ended (the exit code is in [`AttachEnd::Closed`]).
    pub async fn wait(&mut self) -> AttachEnd {
        loop {
            if let AttachEvent::End(end) = self.next().await {
                return end;
            }
        }
    }
}

impl Drop for Attachment {
    fn drop(&mut self) {
        for task in &self.tasks {
            task.abort();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn request_arguments() {
        let request = AttachRequest::new("t7", 120, 40);
        assert_eq!(request.to_params(), json!({"terminal": "t7", "cols": 120, "rows": 40}));
        let mut request = AttachRequest { history: 50, observe: true, ..request };
        request.extra.insert("resumed".to_string(), json!(true));
        assert_eq!(
            request.to_params(),
            json!({"terminal": "t7", "cols": 120, "rows": 40, "history": 50, "observe": true, "resumed": true})
        );
    }

    #[test]
    fn the_engine_close_reason_is_kept_as_sent() {
        let end = AttachEnd::from_close(
            br#"{"exit_code":7,"finished_ms":1794876317066,"reason":"exited","signal":null}"#,
        );
        assert_eq!(end.exit_code(), Some(7));
        let AttachEnd::Closed { reason, signal, raw, .. } = end else { panic!("not closed") };
        assert_eq!(reason.as_deref(), Some("exited"));
        assert_eq!(signal, None);
        assert_eq!(raw["finished_ms"], json!(1_794_876_317_066u64));

        let lost = AttachEnd::from_close(br#"{"exit_code":null,"reason":"holder_lost","signal":null}"#);
        assert!(matches!(&lost, AttachEnd::Closed { reason: Some(reason), .. } if reason == "holder_lost"));
        assert_eq!(lost.exit_code(), None);
        assert_eq!(AttachEnd::from_close(b""), AttachEnd::Detached);
        assert_eq!(AttachEnd::Detached.exit_code(), None);
    }

    /// The next thing the consumer asked for (flow-control notes aside).
    async fn next_command(backend: &mut AttachBackend) -> Option<AttachCommand> {
        loop {
            match backend.commands.recv().await {
                Some(AttachCommand::Consumed(_)) => {}
                other => return other,
            }
        }
    }

    #[tokio::test]
    async fn output_comes_out_input_goes_in_and_the_end_repeats() {
        let terminal = Terminal::from_raw(json!({"address": "t1"})).unwrap();
        let (mut attachment, mut backend) = Attachment::open(terminal, json!({"channel": 1}));
        assert_eq!(attachment.terminal().address, "t1");
        assert_eq!(attachment.raw(), &json!({"channel": 1}));
        backend.events.send(AttachEvent::Output(b"hello".to_vec())).await.unwrap();
        backend.events.send(AttachEvent::Resize { cols: 80, rows: 24 }).await.unwrap();
        backend.events.send(AttachEvent::End(AttachEnd::Detached)).await.unwrap();

        assert_eq!(attachment.next().await, AttachEvent::Output(b"hello".to_vec()));
        attachment.write(b"ls\n").await.unwrap();
        attachment.resize(100, 40).await.unwrap();
        let input = attachment.input();
        input.focus(true).await.unwrap();
        attachment.detach().await.unwrap();
        assert_eq!(next_command(&mut backend).await, Some(AttachCommand::Input(b"ls\n".to_vec())));
        assert_eq!(next_command(&mut backend).await, Some(AttachCommand::Resize { cols: 100, rows: 40 }));
        assert_eq!(next_command(&mut backend).await, Some(AttachCommand::Focus(true)));
        assert_eq!(next_command(&mut backend).await, Some(AttachCommand::Detach));

        assert_eq!(attachment.next().await, AttachEvent::Resize { cols: 80, rows: 24 });
        assert_eq!(attachment.wait().await, AttachEnd::Detached);
        assert_eq!(attachment.next().await, AttachEvent::End(AttachEnd::Detached));
        // Once the end was seen, input is refused even though the far side still listens.
        assert_eq!(attachment.write(b"late").await, Err(EngineError::StreamEnded));
        assert_eq!(input.resize(1, 1).await, Err(EngineError::StreamEnded));
    }

    #[tokio::test]
    async fn input_after_the_far_side_is_gone_is_stream_ended() {
        let terminal = Terminal::from_raw(json!({"address": "t1"})).unwrap();
        let (mut attachment, backend) = Attachment::open(terminal, Value::Null);
        drop(backend);
        assert_eq!(attachment.write(b"x").await, Err(EngineError::StreamEnded));
        assert!(matches!(attachment.next().await, AttachEvent::End(AttachEnd::Lost { .. })));
    }
}
