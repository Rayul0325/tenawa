#![cfg(unix)]
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
//! The HTTPS line against a real TLS listener on loopback: what is carried,
//! what is trusted, and what each failure is called.

use serde_json::{Value, json};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{SocketAddr, TcpListener};
use std::sync::mpsc::{Receiver, channel};
use std::time::{Duration, Instant};
use tenawa_link::{HttpsTransport, MAX_PACKET_BYTES, Packet, Transport, TransportError, pieces};
use tenawa_store::Secret;
use tenawa_testkit::tls::TlsFront;

/// One request as the plain listener behind the front got it.
#[derive(Debug)]
struct Got {
    head: String,
    body: Value,
}

/// What the listener answers with.
#[derive(Clone)]
enum Reply {
    Json(String),
    /// "Go to this address instead."
    Elsewhere(String),
    /// Never answers.
    Silence,
    /// Takes the request and closes the connection without a word.
    Hangup,
}

/// A plain HTTP listener on loopback that answers every request the same
/// way and hands the test what it got.
fn listener(reply: Reply) -> (SocketAddr, Receiver<Got>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();
    let (sender, got) = channel();
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { return };
            let (sender, reply) = (sender.clone(), reply.clone());
            std::thread::spawn(move || {
                let mut reader = BufReader::new(stream.try_clone().unwrap());
                let (mut head, mut length) = (String::new(), 0usize);
                loop {
                    let mut line = String::new();
                    if reader.read_line(&mut line).unwrap_or(0) == 0 || line == "\r\n" {
                        break;
                    }
                    if let Some(value) = line.to_ascii_lowercase().strip_prefix("content-length:") {
                        length = value.trim().parse().unwrap_or(0);
                    }
                    head.push_str(&line);
                }
                let mut body = vec![0; length];
                if reader.read_exact(&mut body).is_err() {
                    return;
                }
                let _ = sender.send(Got { head, body: serde_json::from_slice(&body).unwrap_or(Value::Null) });
                match reply {
                    Reply::Json(text) => {
                        let _ = write!(
                            stream,
                            "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{text}",
                            text.len()
                        );
                    }
                    Reply::Elsewhere(to) => {
                        let _ = write!(
                            stream,
                            "HTTP/1.1 307 Temporary Redirect\r\nlocation: {to}\r\ncontent-length: 0\r\nconnection: close\r\n\r\n"
                        );
                    }
                    Reply::Silence => std::thread::sleep(Duration::from_secs(30)),
                    Reply::Hangup => {}
                }
            });
        }
    });
    (address, got)
}

/// A scratch folder that is gone when the test ends, however it ends.
struct Scratch(std::path::PathBuf);

impl Scratch {
    fn new(name: &str) -> Scratch {
        let root = std::env::temp_dir().join(format!("tenawa-link-https-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        Scratch(root)
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn packet() -> Packet {
    Packet { key: Some(Secret::new("tnw_the_join_key")), body: json!({"kind": "hello"}) }
}

const LIMIT: Duration = Duration::from_secs(20);

/// A front in a scratch folder, or `None` (said) where none can be made.
fn front(name: &str) -> Option<(TlsFront, Scratch)> {
    if !TlsFront::available() {
        let said = "`openssl` is not installed, so no test certificate can be made";
        let _ = writeln!(std::io::stderr(), "SKIPPED: {name}: {said}");
        return None;
    }
    let folder = Scratch::new(name);
    Some((TlsFront::start(&folder.0).unwrap(), folder))
}

#[tokio::test]
async fn a_message_is_carried_encrypted_with_the_key_and_the_answer_comes_back() {
    let Some((front, _folder)) = front("carried") else { return };
    let wrapped = json!({"ok": true, "reply": {"kind": "done"}});
    let (address, requests) = listener(Reply::Json(wrapped.to_string()));
    front.forward_to(address);
    let line = HttpsTransport::new(&format!("{}/base/", front.address()), Some(&front.ca_file())).unwrap();

    assert_eq!(line.carry(packet(), LIMIT).await, Ok(wrapped));
    let got = requests.recv_timeout(LIMIT).unwrap();
    assert!(got.head.starts_with("POST /base/link HTTP/1.1"), "{}", got.head);
    assert!(got.head.to_ascii_lowercase().contains("authorization: bearer tnw_the_join_key"), "{}", got.head);
    assert_eq!(got.body, json!({"kind": "hello"}));
    // Without a key (asking to join) no key is sent.
    line.carry(Packet { key: None, body: json!({"kind": "join_ask", "host": "mb"}) }, LIMIT).await.unwrap();
    let second = requests.recv_timeout(LIMIT).unwrap();
    assert!(!second.head.to_ascii_lowercase().contains("authorization"), "{}", second.head);
}

#[tokio::test]
async fn a_certificate_that_is_not_trusted_here_gets_nothing() {
    let Some((front, _folder)) = front("untrusted") else { return };
    let (address, got) = listener(Reply::Json(json!({"ok": true, "reply": {"kind": "done"}}).to_string()));
    front.forward_to(address);
    // The authorities this computer trusts anyway do not know the front's;
    // neither does an authority that issued something else.
    for authorities in [None, Some(front.other_ca_file())] {
        let line = HttpsTransport::new(&front.address(), authorities.as_deref()).unwrap();
        assert_eq!(line.carry(packet(), LIMIT).await, Err(TransportError::Untrusted), "{authorities:?}");
    }
    assert!(
        got.recv_timeout(Duration::from_millis(300)).is_err(),
        "nothing was sent: not the key, not the message"
    );
}

#[tokio::test]
async fn each_failure_is_called_what_it_is() {
    let Some((front, _folder)) = front("failures") else { return };
    let trusted = |address: &str| HttpsTransport::new(address, Some(&front.ca_file())).unwrap();

    // Something that is no tenawa answers.
    let (address, _got) = listener(Reply::Json("<html>a login page</html>".to_string()));
    front.forward_to(address);
    assert_eq!(
        trusted(&front.address()).carry(packet(), LIMIT).await,
        Err(TransportError::Broken("HTTP status 200".to_string()))
    );

    // Being sent somewhere else is not followed: the key goes to the main
    // address and nowhere it points to.
    let (elsewhere, went_there) =
        listener(Reply::Json(json!({"ok": true, "reply": {"kind": "done"}}).to_string()));
    let (address, _got) = listener(Reply::Elsewhere(format!("http://{elsewhere}/link")));
    front.forward_to(address);
    assert_eq!(
        trusted(&front.address()).carry(packet(), LIMIT).await,
        Err(TransportError::Broken("HTTP status 307".to_string()))
    );
    assert!(went_there.recv_timeout(Duration::from_millis(300)).is_err(), "the redirect was followed");

    // An answer beyond the bound is not read to its end.
    let huge =
        json!({"ok": true, "reply": {"kind": "done"}, "pad": "x".repeat(MAX_PACKET_BYTES)}).to_string();
    let (address, _got) = listener(Reply::Json(huge));
    front.forward_to(address);
    assert_eq!(
        trusted(&front.address()).carry(packet(), LIMIT).await,
        Err(TransportError::Broken("the answer is too large".to_string()))
    );
    // A message beyond the bound is not sent at all.
    let large = Packet { key: None, body: json!({"pad": "x".repeat(MAX_PACKET_BYTES)}) };
    assert_eq!(
        trusted(&front.address()).carry(large, LIMIT).await,
        Err(TransportError::Broken("the message is too large".to_string()))
    );

    // Nobody answers within the limit.
    let (address, _got) = listener(Reply::Silence);
    front.forward_to(address);
    let started = Instant::now();
    let silent = trusted(&front.address()).carry(packet(), Duration::from_millis(600)).await;
    assert_eq!(silent, Err(TransportError::Silent));
    assert!(started.elapsed() < Duration::from_secs(10), "the limit holds: {:?}", started.elapsed());

    // The message arrived, and the connection broke before an answer came:
    // that is not "nobody is there".
    let (address, got) = listener(Reply::Hangup);
    front.forward_to(address);
    assert_eq!(trusted(&front.address()).carry(packet(), LIMIT).await, Err(TransportError::Cut));
    assert!(got.recv_timeout(LIMIT).is_ok(), "it had arrived");

    // Nobody is there.
    front.cut(true);
    assert_eq!(trusted(&front.address()).carry(packet(), LIMIT).await, Err(TransportError::Unreachable));
}

// ---- the stream of a transfer ------------------------------------------------------

/// What the plain listener behind the front does with a request for a stream.
#[derive(Clone)]
enum Stream {
    /// Takes the whole body, and answers 200.
    Takes,
    /// Takes nothing and answers with this status.
    Refuses(u16),
    /// Answers 200 with this file as the body.
    Gives(Vec<u8>),
    /// Answers 200 and promises this file, and goes away after its first half.
    GivesHalf(Vec<u8>),
}

/// A request as the listener got it: its head and the bytes of its body.
struct Taken {
    head: String,
    body: Vec<u8>,
}

/// The body of a request that is chunked or has a length.
fn read_body(reader: &mut BufReader<std::net::TcpStream>, head: &str) -> Option<Vec<u8>> {
    let lower = head.to_ascii_lowercase();
    let mut body = Vec::new();
    if lower.contains("transfer-encoding: chunked") {
        loop {
            let mut size = String::new();
            reader.read_line(&mut size).ok()?;
            let size = usize::from_str_radix(size.trim(), 16).ok()?;
            let mut chunk = vec![0; size];
            reader.read_exact(&mut chunk).ok()?;
            let mut end = [0u8; 2];
            reader.read_exact(&mut end).ok()?;
            if size == 0 {
                return Some(body);
            }
            body.extend_from_slice(&chunk);
        }
    }
    let length = lower
        .lines()
        .find_map(|line| line.strip_prefix("content-length:").and_then(|value| value.trim().parse().ok()))
        .unwrap_or(0usize);
    body.resize(length, 0);
    reader.read_exact(&mut body).ok()?;
    Some(body)
}

fn streaming_listener(behaviour: Stream) -> (SocketAddr, Receiver<Taken>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();
    let (sender, got) = channel();
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { return };
            let (sender, behaviour) = (sender.clone(), behaviour.clone());
            std::thread::spawn(move || {
                let mut reader = BufReader::new(stream.try_clone().unwrap());
                let mut head = String::new();
                loop {
                    let mut line = String::new();
                    if reader.read_line(&mut line).unwrap_or(0) == 0 || line == "\r\n" {
                        break;
                    }
                    head.push_str(&line);
                }
                let Some(body) = read_body(&mut reader, &head) else { return };
                let _ = sender.send(Taken { head, body });
                match behaviour {
                    Stream::Takes => {
                        let _ = write!(
                            stream,
                            "HTTP/1.1 200 OK\r\ncontent-length: 2\r\nconnection: close\r\n\r\nok"
                        );
                    }
                    Stream::Refuses(status) => {
                        let _ = write!(
                            stream,
                            "HTTP/1.1 {status} No\r\ncontent-length: 0\r\nconnection: close\r\n\r\n"
                        );
                    }
                    Stream::Gives(file) => {
                        let _ = write!(
                            stream,
                            "HTTP/1.1 200 OK\r\ncontent-length: {}\r\nconnection: close\r\n\r\n",
                            file.len()
                        );
                        let _ = stream.write_all(&file);
                    }
                    Stream::GivesHalf(file) => {
                        let _ = write!(
                            stream,
                            "HTTP/1.1 200 OK\r\ncontent-length: {}\r\nconnection: close\r\n\r\n",
                            file.len()
                        );
                        let _ = stream.write_all(&file[..file.len() / 2]);
                    }
                }
            });
        }
    });
    (address, got)
}

fn pattern(n: usize) -> Vec<u8> {
    (0..n).map(|at| (at.wrapping_mul(31).wrapping_add(at >> 8)) as u8).collect()
}

fn key() -> Secret {
    Secret::new("tnw_the_join_key")
}

#[tokio::test]
async fn a_file_goes_up_as_the_body_of_one_request_over_real_tls() {
    let Some((front, _folder)) = front("stream-up") else { return };
    let (address, requests) = streaming_listener(Stream::Takes);
    front.forward_to(address);
    let line = HttpsTransport::new(&format!("{}/base/", front.address()), Some(&front.ca_file())).unwrap();

    let file = pattern(3 * 1024 * 1024 + 17);
    assert!(file.len() > MAX_PACKET_BYTES - 1024 * 1024, "a file the size of a message and more");
    let (mut sink, body) = pieces();
    let sent = file.clone();
    let writing = tokio::spawn(async move {
        for piece in sent.chunks(64 * 1024) {
            sink.send(bytes::Bytes::copy_from_slice(piece)).await.unwrap();
        }
        sink.finish();
    });
    assert_eq!(line.send_stream(&key(), "9f2c41aa", body, LIMIT).await, Ok(()));
    writing.await.unwrap();
    let got = requests.recv_timeout(LIMIT).unwrap();
    assert!(got.head.starts_with("POST /base/link/file HTTP/1.1"), "{}", got.head);
    let lower = got.head.to_ascii_lowercase();
    assert!(lower.contains("authorization: bearer tnw_the_join_key"), "{}", got.head);
    assert!(lower.contains("x-tenawa-transfer: 9f2c41aa"), "{}", got.head);
    assert!(got.body == file, "the body of the request is the file ({} of {})", got.body.len(), file.len());
}

#[tokio::test]
async fn a_file_comes_down_as_the_body_of_the_answer_to_one_request_over_real_tls() {
    let Some((front, _folder)) = front("stream-down") else { return };
    let file = pattern(2 * 1024 * 1024 + 5);
    let (address, requests) = streaming_listener(Stream::Gives(file.clone()));
    front.forward_to(address);
    let line = HttpsTransport::new(&front.address(), Some(&front.ca_file())).unwrap();

    let mut body = line.take_stream(&key(), "77aa", LIMIT).await.unwrap();
    let mut got = Vec::new();
    while let Some(piece) = body.next().await {
        got.extend_from_slice(&piece.unwrap());
    }
    assert!(got == file, "the body of the answer is the file ({} of {})", got.len(), file.len());
    let request = requests.recv_timeout(LIMIT).unwrap();
    assert!(request.head.starts_with("POST /link/file HTTP/1.1"), "{}", request.head);
    let lower = request.head.to_ascii_lowercase();
    assert!(lower.contains("authorization: bearer tnw_the_join_key"), "{}", request.head);
    assert!(lower.contains("x-tenawa-transfer: 77aa"), "{}", request.head);
    assert!(request.body.is_empty(), "nothing is sent up for a file that comes down");
}

#[tokio::test]
async fn a_stream_that_is_refused_or_breaks_is_called_what_it_is() {
    let Some((front, _folder)) = front("stream-failures") else { return };
    let trusted = || HttpsTransport::new(&front.address(), Some(&front.ca_file())).unwrap();

    // Refused: no such transfer for this computer.
    let (address, _got) = streaming_listener(Stream::Refuses(404));
    front.forward_to(address);
    let (sink, body) = pieces();
    sink.finish();
    assert_eq!(
        trusted().send_stream(&key(), "x", body, LIMIT).await,
        Err(TransportError::Broken("HTTP status 404".to_string()))
    );
    assert_eq!(
        trusted().take_stream(&key(), "x", LIMIT).await.unwrap_err(),
        TransportError::Broken("HTTP status 404".to_string())
    );

    // A file that is cut short is a stream that breaks: the pieces end in an error.
    let file = pattern(256 * 1024);
    let (address, _got) = streaming_listener(Stream::GivesHalf(file.clone()));
    front.forward_to(address);
    let mut body = trusted().take_stream(&key(), "x", LIMIT).await.unwrap();
    let mut total = 0;
    let broke = loop {
        match body.next().await {
            Some(Ok(piece)) => total += piece.len(),
            Some(Err(error)) => break Some(error),
            None => break None,
        }
    };
    assert!(
        broke.is_some(),
        "a stream that ends short is not a stream that ended ({total} of {})",
        file.len()
    );
    assert!(total < file.len());
}
