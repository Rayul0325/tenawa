//! Where the line of joined computers arrives, and the desk where a
//! computer's request to join waits for a person.
//!
//! The line arrives at the same loopback listener as everything else, at
//! `<address>/link` ([`super::address::LINK_PATH`]): one `POST` per
//! message. It is not an MCP address and no outside caller gets anything
//! here:
//!
//! - a message with a bearer token is read only when that token is the key
//!   of a `member` connection (HTTP 401 otherwise, before the body is
//!   read), and is then handed to the hub, which checks the key again for
//!   what it does;
//! - a message without a token can only ask to join, or ask where such a
//!   request stands: its body is small ([`MAX_JOIN_BYTES`]), the number of
//!   requests is bounded, and nothing is made until a person approves.
//!
//! A file crosses the line at `<address>/link/file`
//! ([`super::address::LINK_FILE_PATH`]): one `POST` per transfer, dialled by
//! the joined computer ([`stream`]). Who sends it is settled before a byte of
//! the body is read, by the same rule as for a message (the key of a `member`
//! connection in the store as it is now: the leniency for a computer that was
//! removed and still owes an answer is not used here), and the hub takes the
//! stream only for a transfer that was ordered on that very computer and is
//! open now, once. Its bounds are the transfer's own, not [`BODY_TIME`]: the
//! size the transfer declared (at most 64 MiB) and the time it has left.
//!
//! On a computer that is itself joined to a main computer this address
//! does not exist (the entrance is closed there altogether).

use super::Remote;
use super::approvals::{Ask, Collected, JoinAsk, Opened, shown};
use super::limits::{MAX_JOIN_BYTES, seconds};
use bytes::Bytes;
use http_body_util::BodyExt;
use hyper::body::{Body, Frame};
use serde_json::Value;
use std::convert::Infallible;
use std::pin::Pin;
use std::sync::Arc;
use std::task::{Context, Poll};
use tenawa_core::{ErrorCode, ToolError};
use tenawa_link::wire::refused;
use tenawa_link::{
    Entrance, JoinAnswer, JoinDesk, JoinTicket, MAX_PACKET_BYTES, Packet, Pieces, Seat, SendError, host_name,
};
use tenawa_store::{ConnectionKind, Secret};
use tenawa_tools::rfc3339;

/// How many bytes of a message are read: what a joined computer sends
/// (its key was checked) may be large, what anybody may send is small.
pub fn body_limit(is_member: bool) -> usize {
    if is_member { MAX_PACKET_BYTES } else { MAX_JOIN_BYTES }
}

/// Whether `token` is the key of a joined computer, or of one that was
/// removed a moment ago and still owes the answer to a call that had been
/// handed to it (the hub takes that answer and nothing else from it).
pub fn is_member_key(remote: &Remote, token: &str) -> bool {
    let known = remote.store().authenticate(token, remote.now());
    matches!(known, Ok(Some(connection)) if connection.kind == ConnectionKind::Member)
        || remote.link().is_some_and(|hub| hub.awaits_answers_of(token))
}

/// Answer one message of the line: `(HTTP status, wrapped answer)`.
pub async fn answer(remote: &Remote, token: Option<&str>, body: &[u8]) -> (u16, Value) {
    let Some(hub) = remote.link() else {
        let closed = ToolError::new(ErrorCode::Unsupported, "This computer takes no joined computers.");
        return (404, refused(&closed));
    };
    let Ok(body) = serde_json::from_slice::<Value>(body) else {
        let unreadable = ToolError::new(ErrorCode::InvalidInput, "The message must be one JSON object.");
        return (400, refused(&unreadable));
    };
    let wrapped = hub.receive(Packet { key: token.map(Secret::new), body }).await;
    let status = match wrapped.get("error").and_then(|error| error.get("error")).and_then(Value::as_str) {
        None => 200,
        Some("unauthorized") => 401,
        Some("slow_down") => 429,
        Some(_) => 400,
    };
    (status, wrapped)
}

/// What the entrance says to a joined computer that dialled the stream of a
/// transfer.
pub enum Streamed {
    /// A short answer, with its status. What it says is the same for every
    /// transfer that cannot be had.
    Said { status: u16, text: &'static str },
    /// The file goes down: the body of the answer is what these pieces give,
    /// until they end or `until` has come.
    Give(GiveBody),
}

/// The body of the answer to a stream that goes down: the pieces of the
/// transfer, until they end, break or the time of the transfer is over. A
/// stream that breaks ends here like one that ended; the end the joined
/// computer says afterwards holds how many bytes it got ([`tenawa_link::wire::Up::Ended`]),
/// and whoever opened the transfer judges that.
pub struct GiveBody {
    pieces: Pieces,
    until: Pin<Box<tokio::time::Sleep>>,
}

impl Body for GiveBody {
    type Data = Bytes;
    type Error = Infallible;

    fn poll_frame(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
    ) -> Poll<Option<Result<Frame<Bytes>, Infallible>>> {
        let this = &mut *self;
        if this.until.as_mut().poll(cx).is_ready() {
            return Poll::Ready(None);
        }
        match Pin::new(&mut this.pieces).poll_frame(cx) {
            Poll::Ready(Some(Ok(frame))) => Poll::Ready(Some(Ok(frame))),
            Poll::Ready(Some(Err(_)) | None) => Poll::Ready(None),
            Poll::Pending => Poll::Pending,
        }
    }
}

fn said(status: u16, text: &'static str) -> Streamed {
    Streamed::Said { status, text }
}

/// Answer the stream of a transfer that the joined computer with the bearer
/// `token` dials: `transfer` is what its header named, and `body` the body of
/// its request. The sender is settled (`401`) and the transfer found for it
/// (`404`) before any of the body is read.
pub async fn stream<B>(remote: &Remote, token: Option<&str>, transfer: Option<&str>, mut body: B) -> Streamed
where
    B: Body<Data = Bytes> + Unpin,
{
    let Some(hub) = remote.link() else { return said(404, "This computer takes no joined computers.") };
    let Some(token) = token else { return said(401, "This address takes the key of a joined computer.") };
    // The sender is settled first, by the hub and nowhere else: a request that names no transfer is
    // asked for the transfer "", which nobody has. So a key that is no joined computer's is 401 whether
    // or not the header is there, and 400 is only for a joined computer's key without it.
    let seat = match hub.open_stream(Some(tenawa_store::Secret::new(token)), transfer.unwrap_or("")).await {
        Ok(seat) => seat,
        Err(error) if error.code == ErrorCode::Unauthorized => {
            return said(401, "This address takes the key of a joined computer.");
        }
        Err(_) if transfer.is_none() => return said(400, "The request names no transfer."),
        Err(_) => return said(404, "No such transfer is open for this computer."),
    };
    match seat {
        Seat::Give { pieces, until } => {
            Streamed::Give(GiveBody { pieces, until: Box::pin(tokio::time::sleep_until(until)) })
        }
        Seat::Receive { mut sink, until } => {
            // Everything of the receiving is bound by the time of the transfer: the wait for the body,
            // and the wait for room in the stream when whoever reads it does not read.
            loop {
                let frame = match tokio::time::timeout_at(until, body.frame()).await {
                    Err(_) => {
                        sink.fail(std::io::Error::from(std::io::ErrorKind::TimedOut));
                        return said(408, "The transfer took too long.");
                    }
                    Ok(None) => break,
                    Ok(Some(Err(_))) => {
                        sink.fail(std::io::Error::from(std::io::ErrorKind::UnexpectedEof));
                        return said(400, "The stream broke.");
                    }
                    Ok(Some(Ok(frame))) => frame,
                };
                let Ok(data) = frame.into_data() else { continue };
                let sent = match tokio::time::timeout_at(until, sink.send(data)).await {
                    Err(_) => {
                        sink.fail(std::io::Error::from(std::io::ErrorKind::TimedOut));
                        return said(408, "The transfer took too long.");
                    }
                    Ok(sent) => sent,
                };
                if let Err(error) = sent {
                    return match error {
                        SendError::TooMuch => {
                            sink.fail(std::io::Error::from(error));
                            said(413, "The stream holds more bytes than were declared.")
                        }
                        SendError::Gone | SendError::Cut => said(410, "The transfer is over."),
                    };
                }
            }
            sink.finish();
            said(200, "taken")
        }
    }
}

/// The desk of the main computer: requests to join go into the same list
/// as login requests and are decided by the same commands.
pub struct Desk(pub Arc<Remote>);

impl JoinDesk for Desk {
    fn ask(&self, host: &str) -> Result<JoinTicket, ToolError> {
        let remote = &*self.0;
        let host = host_name(host)?;
        let now = remote.now();
        // Whoever reaches the entrance can ask: bounded like everything
        // else that needs no token.
        if let Err(wait) = remote.limits().join_ask(now) {
            return Err(busy(wait));
        }
        let settings = remote.settings()?;
        taken(remote, host)?;
        let lifetime = seconds(settings.login.request_ttl_s);
        let ask = Ask::Join(JoinAsk { host: host.to_string() });
        match remote.approvals().open(ask, lifetime, now) {
            Ok(Opened::Waits { number, ticket }) => {
                let expires_at = now.checked_add_signed(lifetime).map(rfc3339).unwrap_or_default();
                Ok(JoinTicket { number: shown(&number), ticket: Secret::new(ticket), expires_at })
            }
            Ok(Opened::Full | Opened::TooManyOfAsker) => Err(busy(60)),
            Err(_) => Err(ToolError::new(ErrorCode::Internal, "The main computer failed on its own side.")),
        }
    }

    fn collect(&self, ticket: &Secret) -> Result<JoinAnswer, ToolError> {
        let remote = &*self.0;
        Ok(match remote.approvals().collect_join(ticket.expose(), remote.now()) {
            Collected::Waiting => JoinAnswer::Waiting,
            Collected::Denied => JoinAnswer::Denied,
            Collected::Gone => JoinAnswer::Gone,
            Collected::Approved { key, host } => {
                remote.say(&format!("the joined computer `{host}` collected its key"));
                JoinAnswer::Approved { key, main_host: remote.dispatcher().context().host().to_string() }
            }
        })
    }
}

fn busy(retry_after_s: u64) -> ToolError {
    ToolError::new(
        ErrorCode::SlowDown,
        format!("Too many requests to join are waiting or were made; try again in {retry_after_s} s."),
    )
    .with("retry_after_s", retry_after_s)
}

/// Refuse a name the main computer itself or a joined computer has. Letter
/// case makes no difference: `Studio` is `studio`.
pub fn taken(remote: &Remote, host: &str) -> Result<(), ToolError> {
    let main = remote.dispatcher().context().host();
    let joined = remote.store().connections().map_err(|error| remote.store_failure(&error))?;
    // Two names that differ only in letter case are one name.
    let wanted = host.to_lowercase();
    let is_taken = main.to_lowercase() == wanted
        || joined.iter().any(|connection| {
            connection.kind == ConnectionKind::Member && connection.name.to_lowercase() == wanted
        });
    if is_taken {
        return Err(ToolError::new(
            ErrorCode::InvalidInput,
            format!(
                "A computer named \"{host}\" is there already; join under another name (`tenawa join <address> --host <name>`)."
            ),
        ));
    }
    Ok(())
}
