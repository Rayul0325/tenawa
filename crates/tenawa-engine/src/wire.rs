//! The engine's wire protocol: JSON-RPC 2.0, one message per line; after
//! `hello` with `framed: true`, frames of
//! `[channel u32 LE][kind u8][len u32 LE][payload]`.
//!
//! Written from the engine's public API description (`hc schema` and the API
//! notes that accompany it). Nothing here comes from engine code.

use crate::error::{EngineError, refusal_from};
use serde_json::{Value, json};
use std::path::Path;
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncReadExt, AsyncWriteExt, BufReader};
#[cfg(unix)]
use tokio::net::UnixStream;
#[cfg(unix)]
pub(crate) use tokio::net::unix::{OwnedReadHalf, OwnedWriteHalf};

// Windows: the engine's named pipe, opened by `crate::pipe` only after the
// pipe has passed the rule of `crate::pipe_trust`.
#[cfg(windows)]
pub(crate) type OwnedReadHalf = tokio::io::ReadHalf<tokio::net::windows::named_pipe::NamedPipeClient>;
#[cfg(windows)]
pub(crate) type OwnedWriteHalf = tokio::io::WriteHalf<tokio::net::windows::named_pipe::NamedPipeClient>;

/// The protocol generation tenawa speaks.
pub(crate) const GENERATION: u64 = 1;
/// The engine never sends a frame payload larger than this.
pub(crate) const MAX_FRAME: usize = 16 * 1024 * 1024;
/// The channel that carries JSON-RPC in framed mode.
pub(crate) const RPC_CHANNEL: u32 = 0;

pub(crate) const KIND_DATA: u8 = 0;
pub(crate) const KIND_CREDIT: u8 = 1;
pub(crate) const KIND_CLOSE: u8 = 2;
pub(crate) const KIND_RESIZE: u8 = 3;
pub(crate) const KIND_FOCUS: u8 = 4;

const HEADER: usize = 9;

/// One frame of a framed connection.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Frame {
    pub channel: u32,
    pub kind: u8,
    pub payload: Vec<u8>,
}

/// The bytes of one frame.
pub(crate) fn encode_frame(channel: u32, kind: u8, payload: &[u8]) -> Vec<u8> {
    let mut bytes = Vec::with_capacity(HEADER + payload.len());
    bytes.extend_from_slice(&channel.to_le_bytes());
    bytes.push(kind);
    bytes.extend_from_slice(&u32::try_from(payload.len()).unwrap_or(u32::MAX).to_le_bytes());
    bytes.extend_from_slice(payload);
    bytes
}

/// Read one frame. `Ok(None)` when the connection ended between frames.
pub(crate) async fn read_frame<R: AsyncRead + Unpin>(reader: &mut R) -> Result<Option<Frame>, EngineError> {
    let mut header = [0u8; HEADER];
    let mut filled = 0;
    while filled < HEADER {
        let read = reader.read(&mut header[filled..]).await.map_err(lost)?;
        if read == 0 {
            return if filled == 0 {
                Ok(None)
            } else {
                Err(EngineError::down("connection ended inside a frame"))
            };
        }
        filled += read;
    }
    let channel = u32::from_le_bytes([header[0], header[1], header[2], header[3]]);
    let kind = header[4];
    let len = u32::from_le_bytes([header[5], header[6], header[7], header[8]]) as usize;
    if len > MAX_FRAME {
        return Err(EngineError::Protocol(format!("frame of {len} bytes is over the 16 MiB limit")));
    }
    let mut payload = vec![0u8; len];
    reader.read_exact(&mut payload).await.map_err(lost)?;
    Ok(Some(Frame { channel, kind, payload }))
}

/// The JSON text of one request.
pub(crate) fn request_text(id: u64, method: &str, params: &Value) -> String {
    let params = if params.is_null() { json!({}) } else { params.clone() };
    json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params}).to_string()
}

/// The `result` of a JSON-RPC reply, or the engine's refusal.
pub(crate) fn reply_result(mut reply: Value) -> Result<Value, EngineError> {
    if let Some(error) = reply.get("error") {
        return Err(EngineError::Refused(refusal_from(error)));
    }
    match reply.get_mut("result") {
        Some(result) => Ok(result.take()),
        None => Err(EngineError::Protocol("a reply with neither result nor error".to_string())),
    }
}

pub(crate) fn parse_message(bytes: &[u8]) -> Result<Value, EngineError> {
    serde_json::from_slice(bytes).map_err(|error| EngineError::Protocol(format!("not JSON: {error}")))
}

fn lost(error: std::io::Error) -> EngineError {
    EngineError::down(format!("connection lost: {error}"))
}

#[cfg(unix)]
async fn open(socket: &Path) -> Result<(OwnedReadHalf, OwnedWriteHalf), EngineError> {
    let stream = UnixStream::connect(socket)
        .await
        .map_err(|error| EngineError::down(format!("{}: {error}", socket.display())))?;
    Ok(stream.into_split())
}

#[cfg(windows)]
async fn open(socket: &Path) -> Result<(OwnedReadHalf, OwnedWriteHalf), EngineError> {
    Ok(tokio::io::split(crate::pipe::connect(socket).await?))
}

/// A connection in plain mode: one JSON message per line.
pub(crate) struct Line {
    reader: BufReader<OwnedReadHalf>,
    writer: OwnedWriteHalf,
    next_id: u64,
}

impl Line {
    /// Connect to the engine socket. Failing to connect is how "the engine is
    /// down" is detected: no engine command is ever run to find out.
    pub(crate) async fn connect(socket: &Path) -> Result<Line, EngineError> {
        let (reader, writer) = open(socket).await?;
        Ok(Line { reader: BufReader::new(reader), writer, next_id: 1 })
    }

    /// Send one request and wait for its reply, skipping anything else.
    pub(crate) async fn request(&mut self, method: &str, params: &Value) -> Result<Value, EngineError> {
        let id = self.next_id;
        self.next_id += 1;
        let mut text = request_text(id, method, params);
        text.push('\n');
        self.writer.write_all(text.as_bytes()).await.map_err(lost)?;
        loop {
            let message = self.next_message().await?;
            if message.get("id").and_then(Value::as_u64) == Some(id) {
                return reply_result(message);
            }
        }
    }

    /// The next JSON message on the line. The end of the connection is `Down`.
    pub(crate) async fn next_message(&mut self) -> Result<Value, EngineError> {
        let mut line = Vec::new();
        let read = self.reader.read_until(b'\n', &mut line).await.map_err(lost)?;
        if read == 0 {
            return Err(EngineError::down("the engine closed the connection"));
        }
        parse_message(&line)
    }

    /// Greet the engine and refuse one that is too old; the engine's answer
    /// comes back unchanged. With `framed`, the connection is in framed mode
    /// once this returns `Ok`.
    pub(crate) async fn hello(&mut self, framed: bool) -> Result<Value, EngineError> {
        let raw = self.request("hello", &json!({"generation": GENERATION, "framed": framed})).await?;
        let version = raw.get("version").and_then(Value::as_str).unwrap_or_default();
        if !tenawa_core::engine::version_supported(version) {
            return Err(EngineError::TooOld {
                version: if version.is_empty() { "unknown".to_string() } else { version.to_string() },
                minimum: tenawa_core::engine::MIN_VERSION.to_string(),
            });
        }
        Ok(raw)
    }

    /// The two halves, for a connection that has switched to framed mode.
    pub(crate) fn into_halves(self) -> (BufReader<OwnedReadHalf>, OwnedWriteHalf) {
        (self.reader, self.writer)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn frames_round_trip() {
        let mut bytes = encode_frame(7, KIND_RESIZE, &[100, 0, 40, 0]);
        bytes.extend(encode_frame(RPC_CHANNEL, KIND_DATA, b"{}"));
        assert_eq!(&bytes[..9], &[7, 0, 0, 0, 3, 4, 0, 0, 0]);
        let mut reader = bytes.as_slice();
        assert_eq!(
            read_frame(&mut reader).await.unwrap(),
            Some(Frame { channel: 7, kind: KIND_RESIZE, payload: vec![100, 0, 40, 0] })
        );
        assert_eq!(
            read_frame(&mut reader).await.unwrap(),
            Some(Frame { channel: 0, kind: KIND_DATA, payload: b"{}".to_vec() })
        );
        assert_eq!(read_frame(&mut reader).await.unwrap(), None);
    }

    #[tokio::test]
    async fn a_frame_cut_short_is_a_lost_connection() {
        let bytes = encode_frame(1, KIND_DATA, b"hello");
        let mut reader = &bytes[..4];
        assert!(read_frame(&mut reader).await.unwrap_err().is_down());
        let mut reader = &bytes[..11];
        assert!(read_frame(&mut reader).await.unwrap_err().is_down());
    }

    #[tokio::test]
    async fn an_oversized_frame_is_refused_before_it_is_read() {
        let mut bytes = Vec::new();
        bytes.extend_from_slice(&1u32.to_le_bytes());
        bytes.push(KIND_DATA);
        bytes.extend_from_slice(&u32::try_from(MAX_FRAME + 1).unwrap().to_le_bytes());
        let mut reader = bytes.as_slice();
        assert!(matches!(read_frame(&mut reader).await, Err(EngineError::Protocol(_))));

        // Exactly at the limit is still a frame (here cut short, so "lost", not "protocol").
        let mut bytes = Vec::new();
        bytes.extend_from_slice(&1u32.to_le_bytes());
        bytes.push(KIND_DATA);
        bytes.extend_from_slice(&u32::try_from(MAX_FRAME).unwrap().to_le_bytes());
        let mut reader = bytes.as_slice();
        assert!(read_frame(&mut reader).await.unwrap_err().is_down());
    }

    #[test]
    fn requests_and_replies() {
        let text = request_text(3, "terminal.get", &json!({"terminal": "t7"}));
        let value: Value = serde_json::from_str(&text).unwrap();
        assert_eq!(
            value,
            json!({"jsonrpc": "2.0", "id": 3, "method": "terminal.get", "params": {"terminal": "t7"}})
        );
        assert!(!text.contains('\n'));
        let empty: Value = serde_json::from_str(&request_text(1, "terminal.list", &Value::Null)).unwrap();
        assert_eq!(empty["params"], json!({}));

        assert_eq!(reply_result(json!({"id": 1, "result": {"a": 1}})).unwrap(), json!({"a": 1}));
        assert_eq!(reply_result(json!({"id": 1, "result": null})).unwrap(), Value::Null);
        let refused = reply_result(json!({"id": 1, "error": {"code": -32000, "message": "no terminal",
            "data": {"kind": "not_found"}}}))
        .unwrap_err();
        assert!(refused.is_not_found());
        assert!(matches!(reply_result(json!({"id": 1})), Err(EngineError::Protocol(_))));
    }
}
