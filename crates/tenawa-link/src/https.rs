//! The first way the line travels: HTTPS to the main computer's outside
//! address.
//!
//! Every message is one `POST <main address>/link` with the message as its
//! JSON body and the join key as `Authorization: Bearer`. The answer is the
//! wrapped answer as JSON.
//!
//! A file is no message: it is one `POST <main address>/link/file` per
//! transfer, with the same bearer key and the number of the transfer in the
//! header [`TRANSFER_HEADER`] (the number of a transfer is no ticket and is
//! made from none). A file that goes up is the body of the request, and the
//! answer is "taken" or a refusal; a file that comes down is the body of the
//! answer to a request with no body. Neither is held in memory beyond the
//! piece in hand, and neither is bound by [`MAX_PACKET_BYTES`]: the bounds of
//! a stream are the transfer's own (its time, its size).
//!
//! What always holds:
//!
//! - **Only `https://`.** [`HttpsTransport::new`] refuses any other
//!   address before a client exists, and the client itself is built to
//!   refuse anything that is not HTTPS.
//! - **The certificate is always checked**, against the authorities this
//!   computer trusts. There is no way to switch that off. For a main
//!   address whose certificate comes from an authority of the owner's own,
//!   a file with that authority's certificate can be named
//!   (`main_ca_file` in the settings); it is trusted in addition, for this
//!   line only.
//! - No redirect is followed (it could carry the key somewhere else) and
//!   no proxy setting of the environment is read.
//! - Messages and answers are bounded ([`MAX_PACKET_BYTES`]), and every
//!   exchange has a time limit.

use crate::join::main_address;
use crate::stream::{Pieces, pieces};
use crate::wire::MAX_PACKET_BYTES;
use crate::{Packet, Transport, TransportError};
use reqwest::header::CONTENT_TYPE;
use rustls::pki_types::CertificateDer;
use rustls::pki_types::pem::PemObject;
use rustls_platform_verifier::Verifier;
use serde_json::Value;
use std::io;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;
use tenawa_core::{ErrorCode, ToolError};
use tenawa_store::Secret;
use tenawa_tools::BoxFuture;

/// The path of the link below the main computer's address.
pub const LINK_PATH: &str = "/link";
/// The path of the streams of transfers below the main computer's address.
pub const FILE_PATH: &str = "/link/file";
/// The header that carries the number of the transfer a stream is for.
pub const TRANSFER_HEADER: &str = "x-tenawa-transfer";
/// How long making the connection may take.
const CONNECT_LIMIT: Duration = Duration::from_secs(10);

/// See the module documentation.
#[derive(Debug, Clone)]
pub struct HttpsTransport {
    client: reqwest::Client,
    url: String,
    file_url: String,
}

fn invalid(message: impl Into<String>) -> ToolError {
    ToolError::new(ErrorCode::InvalidInput, message)
}

impl HttpsTransport {
    /// The line to the main computer at `address`. `invalid_input` when
    /// the address is not an encrypted one. `extra_authorities` names a
    /// PEM file with certificate authorities trusted in addition.
    pub fn new(address: &str, extra_authorities: Option<&Path>) -> Result<HttpsTransport, ToolError> {
        let address = main_address(address)?;
        let internal = |what: String| ToolError::new(ErrorCode::Internal, what);
        let provider = Arc::new(rustls::crypto::ring::default_provider());
        let verifier = match extra_authorities {
            None => Verifier::new(provider.clone()),
            Some(file) => {
                let unusable = || {
                    invalid(format!(
                        "The file of trusted certificate authorities ({}) cannot be used: it must hold at least one certificate in PEM form.",
                        file.display()
                    ))
                };
                let authorities: Vec<CertificateDer<'static>> = CertificateDer::pem_file_iter(file)
                    .map_err(|_| unusable())?
                    .collect::<Result<_, _>>()
                    .map_err(|_| unusable())?;
                if authorities.is_empty() {
                    return Err(unusable());
                }
                Verifier::new_with_extra_roots(authorities, provider.clone())
            }
        }
        .map_err(|error| internal(format!("The check of certificates could not be prepared: {error}.")))?;
        // The verifier is the operating system's own check of the
        // certificate (plus the named authorities); it is the only one
        // there is, and nothing here can leave it out.
        let tls = rustls::ClientConfig::builder_with_provider(provider)
            .with_safe_default_protocol_versions()
            .map_err(|error| internal(format!("The encryption could not be prepared: {error}.")))?
            .dangerous()
            .with_custom_certificate_verifier(Arc::new(verifier))
            .with_no_client_auth();
        let client = reqwest::Client::builder()
            .tls_backend_preconfigured(tls)
            .https_only(true)
            .redirect(reqwest::redirect::Policy::none())
            .no_proxy()
            .connect_timeout(CONNECT_LIMIT)
            .user_agent(concat!("tenawa/", env!("CARGO_PKG_VERSION")))
            .build()
            .map_err(|error| internal(format!("The line could not be prepared: {}.", error.without_url())))?;
        Ok(HttpsTransport {
            client,
            url: format!("{address}{LINK_PATH}"),
            file_url: format!("{address}{FILE_PATH}"),
        })
    }
}

/// Whether an error, or anything it was made from, says that the other
/// end's certificate was not accepted. (An I/O error keeps what it wraps
/// apart from its source, so both ways down are followed.)
fn not_trusted(error: &(dyn std::error::Error + 'static)) -> bool {
    if let Some(tls) = error.downcast_ref::<rustls::Error>() {
        return matches!(tls, rustls::Error::InvalidCertificate(_));
    }
    let wrapped = error.downcast_ref::<std::io::Error>().and_then(std::io::Error::get_ref);
    if wrapped.is_some_and(|wrapped| not_trusted(wrapped)) {
        return true;
    }
    error.source().is_some_and(not_trusted)
}

/// Which of the listed problems a failed request is. The error's own text
/// is never used: it can hold the address.
fn failure(error: &reqwest::Error) -> TransportError {
    if not_trusted(error) {
        TransportError::Untrusted
    } else if error.is_connect() {
        // No connection was made: nothing was sent.
        TransportError::Unreachable
    } else if error.is_timeout() {
        TransportError::Silent
    } else {
        // A connection was there: the message may have gone out before it broke.
        TransportError::Cut
    }
}

impl Transport for HttpsTransport {
    fn carry(&self, packet: Packet, limit: Duration) -> BoxFuture<'_, Result<Value, TransportError>> {
        Box::pin(async move {
            let body = serde_json::to_vec(&packet.body)
                .map_err(|_| TransportError::Broken("the message could not be written".to_string()))?;
            if body.len() > MAX_PACKET_BYTES {
                return Err(TransportError::Broken("the message is too large".to_string()));
            }
            let mut post = self
                .client
                .post(self.url.as_str())
                .timeout(limit)
                .header(CONTENT_TYPE, "application/json")
                .body(body);
            if let Some(key) = &packet.key {
                post = post.bearer_auth(key.expose());
            }
            let mut response = post.send().await.map_err(|error| failure(&error))?;
            let status = response.status();
            // The answer is read piece by piece, and no further than the bound.
            let mut answer = Vec::new();
            while let Some(piece) = response.chunk().await.map_err(|error| failure(&error))? {
                if answer.len() + piece.len() > MAX_PACKET_BYTES {
                    return Err(TransportError::Broken("the answer is too large".to_string()));
                }
                answer.extend_from_slice(&piece);
            }
            let wrapped: Option<Value> = serde_json::from_slice(&answer).ok();
            match wrapped {
                Some(wrapped) if wrapped.get("ok").is_some_and(Value::is_boolean) => Ok(wrapped),
                _ => Err(TransportError::Broken(format!("HTTP status {}", status.as_u16()))),
            }
        })
    }

    fn send_stream<'a>(
        &'a self,
        key: &'a Secret,
        transfer: &'a str,
        body: Pieces,
        limit: Duration,
    ) -> BoxFuture<'a, Result<(), TransportError>> {
        Box::pin(async move {
            let post = self
                .client
                .post(self.file_url.as_str())
                .timeout(limit)
                .header(CONTENT_TYPE, "application/octet-stream")
                .header(TRANSFER_HEADER, transfer)
                .bearer_auth(key.expose())
                .body(reqwest::Body::wrap(body));
            let response = post.send().await.map_err(|error| failure(&error))?;
            let status = response.status();
            if status.is_success() {
                Ok(())
            } else {
                Err(TransportError::Broken(format!("HTTP status {}", status.as_u16())))
            }
        })
    }

    fn take_stream<'a>(
        &'a self,
        key: &'a Secret,
        transfer: &'a str,
        limit: Duration,
    ) -> BoxFuture<'a, Result<Pieces, TransportError>> {
        Box::pin(async move {
            let post = self
                .client
                .post(self.file_url.as_str())
                .timeout(limit)
                .header(TRANSFER_HEADER, transfer)
                .bearer_auth(key.expose());
            let mut response = post.send().await.map_err(|error| failure(&error))?;
            let status = response.status();
            if !status.is_success() {
                return Err(TransportError::Broken(format!("HTTP status {}", status.as_u16())));
            }
            let (mut sink, body) = pieces();
            // The body of the answer is read piece by piece and handed on as
            // fast as it is taken: nothing is kept beyond the pieces in flight.
            tokio::spawn(async move {
                loop {
                    match response.chunk().await {
                        Ok(Some(piece)) => {
                            if sink.send(piece).await.is_err() {
                                return;
                            }
                        }
                        Ok(None) => return sink.finish(),
                        Err(_) => return sink.fail(io::Error::other("the stream broke")),
                    }
                }
            });
            Ok(body)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_address_that_is_not_encrypted_gets_no_line() {
        for refused in ["http://main.example", "http://127.0.0.1:8362", "main.example", "ws://main.example"] {
            let error = HttpsTransport::new(refused, None).unwrap_err();
            assert_eq!(error.code, ErrorCode::InvalidInput, "{refused}");
        }
        let line = HttpsTransport::new("https://main.example/tenawa/", None).unwrap();
        assert_eq!(line.url, "https://main.example/tenawa/link");
    }

    #[tokio::test]
    async fn the_client_itself_sends_nothing_over_a_plain_connection() {
        use std::io::Read;
        // Should an address that is not encrypted ever get past the check
        // of `new`, the client still refuses it: nothing reaches a plain listener.
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let port = listener.local_addr().unwrap().port();
        let real = HttpsTransport::new("https://main.example", None).unwrap();
        let plain = HttpsTransport {
            client: real.client,
            url: format!("http://127.0.0.1:{port}/link"),
            file_url: format!("http://127.0.0.1:{port}/link/file"),
        };
        let packet =
            Packet { key: Some(tenawa_store::Secret::new("tnw_join_key")), body: serde_json::json!({}) };
        assert!(plain.carry(packet, Duration::from_secs(5)).await.is_err());
        let mut sent = Vec::new();
        if let Ok((mut stream, _)) = listener.accept() {
            stream.set_read_timeout(Some(Duration::from_millis(300))).unwrap();
            stream.set_nonblocking(false).unwrap();
            let _ = stream.read_to_end(&mut sent);
        }
        assert!(sent.is_empty(), "sent in the clear: {}", String::from_utf8_lossy(&sent));
    }

    #[test]
    fn a_file_of_authorities_must_hold_a_certificate() {
        let folder = std::env::temp_dir().join(format!("tenawa-link-ca-{}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        let empty = folder.join("empty.pem");
        std::fs::write(&empty, "not a certificate\n").unwrap();
        for file in [empty.as_path(), folder.join("missing.pem").as_path()] {
            let error = HttpsTransport::new("https://main.example", Some(file)).unwrap_err();
            assert_eq!(error.code, ErrorCode::InvalidInput, "{}", file.display());
            assert!(error.message.contains("certificate"), "{}", error.message);
        }
        let _ = std::fs::remove_dir_all(&folder);
    }
}
