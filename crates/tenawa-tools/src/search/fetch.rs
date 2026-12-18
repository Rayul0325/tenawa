//! Fetching the limits address of the settings.
//!
//! One GET to the address the owner configured, and nothing else: redirects
//! are not followed, no proxy setting of the environment is read, nothing
//! about tenawa or its user is sent along. The answer must be JSON of at
//! most [`MAX_LIMITS_BYTES`] and come within [`LIMITS_TIME_LIMIT`].
//!
//! TLS is rustls with the `ring` provider and the certificates the
//! operating system trusts; no OpenSSL, no native TLS library.

use crate::tool::BoxFuture;
use rustls_platform_verifier::BuilderVerifierExt;
use serde_json::Value;
use std::sync::Arc;
use std::time::Duration;

/// The longest answer of a limits address that is read, in bytes.
pub const MAX_LIMITS_BYTES: usize = 1024 * 1024;

/// How long a limits address is waited for.
pub const LIMITS_TIME_LIMIT: Duration = Duration::from_secs(10);

/// Why a limits address gave no JSON. The text never repeats the address
/// (it may hold a password).
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum FetchError {
    /// Not an `http://` or `https://` address.
    #[error("it is not an http or https address")]
    BadAddress,
    /// No connection, or the connection broke.
    #[error("it could not be reached")]
    Unreachable,
    /// No answer within this many seconds.
    #[error("it did not answer within {0} s")]
    TimedOut(u64),
    /// An answer that is not a success (a redirect is not followed).
    #[error("it answered with HTTP status {0}")]
    Status(u16),
    /// An answer of more than this many bytes.
    #[error("its answer is longer than {0} bytes")]
    TooLarge(usize),
    /// An answer that is not JSON.
    #[error("its answer is not JSON")]
    NotJson,
    /// The HTTP client could not be prepared on this computer.
    #[error("tenawa could not prepare its HTTP client")]
    NoClient,
}

/// How the limits address is fetched. The real one is [`HttpFetch`]; tests
/// pass a fake.
pub trait LimitsFetch: Send + Sync {
    /// GET `url` and read the answer as JSON.
    fn fetch<'a>(&'a self, url: &'a str) -> BoxFuture<'a, Result<Value, FetchError>>;
}

/// [`LimitsFetch`] over HTTP and HTTPS. See the module documentation.
#[derive(Debug, Clone, Copy)]
pub struct HttpFetch {
    time_limit: Duration,
}

impl HttpFetch {
    /// A fetch that waits [`LIMITS_TIME_LIMIT`] for the answer.
    pub fn new() -> HttpFetch {
        HttpFetch::with_time_limit(LIMITS_TIME_LIMIT)
    }

    /// A fetch that waits `time_limit` for the answer.
    pub fn with_time_limit(time_limit: Duration) -> HttpFetch {
        HttpFetch { time_limit }
    }
}

impl Default for HttpFetch {
    fn default() -> Self {
        HttpFetch::new()
    }
}

impl LimitsFetch for HttpFetch {
    fn fetch<'a>(&'a self, url: &'a str) -> BoxFuture<'a, Result<Value, FetchError>> {
        Box::pin(async move {
            let address = reqwest::Url::parse(url)
                .ok()
                .filter(|address| matches!(address.scheme(), "http" | "https"))
                .ok_or(FetchError::BadAddress)?;
            let client = client()?;
            match tokio::time::timeout(self.time_limit, get(&client, address)).await {
                Ok(answer) => answer,
                Err(_) => Err(FetchError::TimedOut(self.time_limit.as_secs())),
            }
        })
    }
}

/// The client of one fetch: TLS as the module documentation says, no
/// redirects, no proxy.
fn client() -> Result<reqwest::Client, FetchError> {
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let tls = rustls::ClientConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .map_err(|_| FetchError::NoClient)?
        .with_platform_verifier()
        .map_err(|_| FetchError::NoClient)?
        .with_no_client_auth();
    reqwest::Client::builder()
        .tls_backend_preconfigured(tls)
        .redirect(reqwest::redirect::Policy::none())
        .no_proxy()
        .build()
        .map_err(|_| FetchError::NoClient)
}

async fn get(client: &reqwest::Client, address: reqwest::Url) -> Result<Value, FetchError> {
    let mut response = client.get(address).send().await.map_err(|_| FetchError::Unreachable)?;
    if !response.status().is_success() {
        return Err(FetchError::Status(response.status().as_u16()));
    }
    let mut body = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(|_| FetchError::Unreachable)? {
        if body.len() + chunk.len() > MAX_LIMITS_BYTES {
            return Err(FetchError::TooLarge(MAX_LIMITS_BYTES));
        }
        body.extend_from_slice(&chunk);
    }
    serde_json::from_slice(&body).map_err(|_| FetchError::NotJson)
}
