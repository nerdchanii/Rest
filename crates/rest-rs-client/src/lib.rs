//! Calls from a Rest.rs service to other HTTP services.
//!
//! ```no_run
//! use std::sync::Arc;
//! use rest_rs::prelude::*;
//! use rest_rs_client::HttpClient;
//! use serde::Deserialize;
//!
//! #[derive(Deserialize)]
//! struct Rate { value: f64 }
//!
//! #[injectable]
//! pub struct Rates {
//!     http: Arc<HttpClient>,
//! }
//!
//! impl Rates {
//!     pub async fn usd(&self) -> Result<f64> {
//!         let rate: Rate = self
//!             .http
//!             .get("https://rates.example.com/usd")
//!             .send_json()
//!             .await?;
//!         Ok(rate.value)
//!     }
//! }
//!
//! #[module(providers(HttpClient, Rates))]
//! pub struct RatesModule;
//! ```
//!
//! What it does that a bare HTTP client does not:
//!
//! * **Timeouts by default**: 5 seconds to connect, 30 for the whole call.
//!   A call without a timeout can hold a request, and its connection,
//!   for ever.
//! * **Trace propagation**: with the `trace_context` middleware in use,
//!   every call carries the request's `traceparent`, so the other
//!   service's logs and spans join the same trace.
//! * **Failures the caller can return with `?`**: a timeout is a
//!   `504 Gateway Timeout`, anything else a `502 Bad Gateway`. What went
//!   wrong goes to the log, never to the client, and never includes the
//!   URL's query string.
//! * **A limit on response bodies** (10 MiB), so a misbehaving service
//!   cannot fill this one's memory.
//! * **Post-quantum key exchange** (X25519MLKEM768) with servers that
//!   support it, through `rest-rs-crypto`.

#![forbid(unsafe_code)]

#[cfg(feature = "jwks")]
mod jwks;

use std::time::Duration;

use reqwest::StatusCode;
use rest_rs_di::{Container, Injectable};
use rest_rs_error::{Error, Result};
use serde::de::DeserializeOwned;
use serde::Serialize;

#[cfg(feature = "jwks")]
pub use jwks::RemoteJwks;
pub use reqwest;

/// An HTTP client with safe defaults. Cheap to clone; clones share one
/// connection pool. Inject it as `Arc<HttpClient>`.
#[derive(Clone)]
pub struct HttpClient {
    inner: reqwest::Client,
    base_url: Option<String>,
    max_response_bytes: usize,
}

/// Settings for an [`HttpClient`].
pub struct HttpClientBuilder {
    timeout: Duration,
    connect_timeout: Duration,
    base_url: Option<String>,
    user_agent: String,
    max_response_bytes: usize,
    trusted: Vec<Vec<u8>>,
}

impl Default for HttpClientBuilder {
    fn default() -> Self {
        Self {
            timeout: Duration::from_secs(30),
            connect_timeout: Duration::from_secs(5),
            base_url: None,
            user_agent: concat!("rest-rs-client/", env!("CARGO_PKG_VERSION")).to_owned(),
            max_response_bytes: 10 * 1024 * 1024,
            trusted: Vec::new(),
        }
    }
}

impl HttpClientBuilder {
    /// The longest a whole call may take, response body included
    /// (default 30s). One call can override it with
    /// [`RequestBuilder::timeout`].
    pub fn timeout(mut self, timeout: Duration) -> Self {
        self.timeout = timeout;
        self
    }

    /// The longest connecting may take (default 5s).
    pub fn connect_timeout(mut self, timeout: Duration) -> Self {
        self.connect_timeout = timeout;
        self
    }

    /// Put this in front of every path given to `get`, `post` and so on:
    /// with `https://api.example.com/v1`, `get("/users")` calls
    /// `https://api.example.com/v1/users`. Full URLs are used as they are.
    pub fn base_url(mut self, base_url: impl Into<String>) -> Self {
        self.base_url = Some(base_url.into().trim_end_matches('/').to_owned());
        self
    }

    pub fn user_agent(mut self, user_agent: impl Into<String>) -> Self {
        self.user_agent = user_agent.into();
        self
    }

    /// The largest response body that is read (default 10 MiB). A larger
    /// one fails the call.
    pub fn max_response_bytes(mut self, bytes: usize) -> Self {
        self.max_response_bytes = bytes;
        self
    }

    /// Also trust the certificates in this PEM text, on top of the
    /// system's: for services signed by your organization's own
    /// certificate authority.
    pub fn trust_certificate_pem(mut self, pem: impl AsRef<[u8]>) -> Self {
        self.trusted.push(pem.as_ref().to_vec());
        self
    }

    pub fn build(self) -> Result<HttpClient> {
        // TLS needs a cryptography provider. Ours offers post-quantum key
        // exchange; another part of the application may already have
        // chosen a different one, which is then used.
        rest_rs_crypto::install_default();
        let mut trusted = Vec::new();
        for pem in &self.trusted {
            trusted.extend(reqwest::Certificate::from_pem_bundle(pem).map_err(|e| {
                Error::internal(format!("a trusted certificate cannot be read: {e}"))
            })?);
        }
        if self.trusted.len() > trusted.len() {
            return Err(Error::internal(
                "a trusted certificate cannot be read: no certificate in the PEM text",
            ));
        }
        let inner = reqwest::Client::builder()
            .tls_certs_merge(trusted)
            .timeout(self.timeout)
            .connect_timeout(self.connect_timeout)
            .user_agent(self.user_agent)
            .build()
            .map_err(|e| Error::internal(format!("the HTTP client cannot be built: {e}")))?;
        Ok(HttpClient {
            inner,
            base_url: self.base_url,
            max_response_bytes: self.max_response_bytes,
        })
    }
}

impl HttpClient {
    /// A client with the default settings.
    pub fn new() -> Result<Self> {
        Self::builder().build()
    }

    pub fn builder() -> HttpClientBuilder {
        HttpClientBuilder::default()
    }

    /// The `reqwest` client underneath, for what this type does not cover.
    /// Calls made with it get none of the behaviour described above.
    pub fn inner(&self) -> &reqwest::Client {
        &self.inner
    }

    pub fn request(&self, method: reqwest::Method, url: &str) -> RequestBuilder {
        let url = match &self.base_url {
            Some(base) if !url.contains("://") => {
                format!("{base}/{}", url.trim_start_matches('/'))
            }
            _ => url.to_owned(),
        };
        RequestBuilder {
            target: target_of(&method, &url),
            inner: self.inner.request(method, url),
            max_response_bytes: self.max_response_bytes,
        }
    }

    pub fn get(&self, url: &str) -> RequestBuilder {
        self.request(reqwest::Method::GET, url)
    }

    pub fn post(&self, url: &str) -> RequestBuilder {
        self.request(reqwest::Method::POST, url)
    }

    pub fn put(&self, url: &str) -> RequestBuilder {
        self.request(reqwest::Method::PUT, url)
    }

    pub fn patch(&self, url: &str) -> RequestBuilder {
        self.request(reqwest::Method::PATCH, url)
    }

    pub fn delete(&self, url: &str) -> RequestBuilder {
        self.request(reqwest::Method::DELETE, url)
    }
}

impl<M> Injectable<M> for HttpClient {
    async fn build(_: &mut Container) -> Result<Self> {
        Self::new()
    }
}

/// `GET api.example.com/users`: what is logged about a call. No query
/// string and no credentials, which often hold secrets.
fn target_of(method: &reqwest::Method, url: &str) -> String {
    match reqwest::Url::parse(url) {
        Ok(url) => format!("{method} {}{}", url.host_str().unwrap_or("?"), url.path()),
        Err(_) => format!("{method} (invalid URL)"),
    }
}

/// One call, being put together.
#[must_use = "a request does nothing until it is sent"]
pub struct RequestBuilder {
    inner: reqwest::RequestBuilder,
    target: String,
    max_response_bytes: usize,
}

impl RequestBuilder {
    pub fn header(mut self, name: &str, value: &str) -> Self {
        self.inner = self.inner.header(name, value);
        self
    }

    /// `authorization: Bearer <token>`.
    pub fn bearer(mut self, token: &str) -> Self {
        self.inner = self.inner.bearer_auth(token);
        self
    }

    /// Add query parameters from a struct or a list of pairs.
    pub fn query<T: Serialize + ?Sized>(mut self, query: &T) -> Self {
        self.inner = self.inner.query(query);
        self
    }

    /// Send `body` as JSON.
    pub fn json<T: Serialize + ?Sized>(mut self, body: &T) -> Self {
        self.inner = self.inner.json(body);
        self
    }

    /// Send a body as it is. Set its `content-type` with [`Self::header`].
    pub fn body(mut self, body: impl Into<reqwest::Body>) -> Self {
        self.inner = self.inner.body(body);
        self
    }

    /// The longest this call may take, instead of the client's setting.
    pub fn timeout(mut self, timeout: Duration) -> Self {
        self.inner = self.inner.timeout(timeout);
        self
    }

    /// Send the request and return whatever the service answered, error
    /// statuses included. `Err` means there was no answer: a timeout
    /// (`504`) or a failed connection (`502`).
    pub async fn send(mut self) -> Result<Response> {
        // The other service continues this request's trace.
        if let Some(trace) = rest_rs_trace::current() {
            self.inner = self.inner.header("traceparent", trace.header());
        }
        let started = std::time::Instant::now();
        match self.inner.send().await {
            Ok(inner) => {
                tracing::debug!(
                    target = %self.target,
                    status = inner.status().as_u16(),
                    elapsed_ms = started.elapsed().as_millis() as u64,
                    "upstream call"
                );
                Ok(Response {
                    inner,
                    target: self.target,
                    max_bytes: self.max_response_bytes,
                })
            }
            Err(error) => Err(no_answer(&self.target, error)),
        }
    }

    /// Send, require a success status, and read the body as JSON: the
    /// usual call. A status outside `200..300` is a `502`.
    pub async fn send_json<T: DeserializeOwned>(self) -> Result<T> {
        self.send().await?.success()?.json().await
    }
}

/// The service did not answer.
fn no_answer(target: &str, error: reqwest::Error) -> Error {
    // The URL may carry a secret in its query string.
    let error = error.without_url();
    if error.is_timeout() {
        Error::new(StatusCode::GATEWAY_TIMEOUT, "an upstream service timed out")
            .with_detail(format!("{target}: {error}"))
    } else {
        Error::new(StatusCode::BAD_GATEWAY, "an upstream service failed")
            .with_detail(format!("{target}: {error}"))
    }
}

/// What a service answered.
pub struct Response {
    inner: reqwest::Response,
    target: String,
    max_bytes: usize,
}

impl Response {
    pub fn status(&self) -> StatusCode {
        self.inner.status()
    }

    /// A header's value, when it is text.
    pub fn header(&self, name: &str) -> Option<&str> {
        self.inner.headers().get(name)?.to_str().ok()
    }

    /// This response, or a `502` when its status is not `200..300`. The
    /// upstream status is logged; the client is not told what it was.
    pub fn success(self) -> Result<Self> {
        if self.status().is_success() {
            Ok(self)
        } else {
            Err(
                Error::new(StatusCode::BAD_GATEWAY, "an upstream service failed")
                    .with_detail(format!("{} answered {}", self.target, self.status())),
            )
        }
    }

    /// The whole body, up to the client's size limit.
    pub async fn bytes(mut self) -> Result<Vec<u8>> {
        let mut body = Vec::new();
        loop {
            match self.inner.chunk().await {
                Ok(Some(chunk)) => {
                    if body.len() + chunk.len() > self.max_bytes {
                        return Err(Error::new(
                            StatusCode::BAD_GATEWAY,
                            "an upstream service failed",
                        )
                        .with_detail(format!(
                            "{}: the response is larger than {} bytes",
                            self.target, self.max_bytes
                        )));
                    }
                    body.extend_from_slice(&chunk);
                }
                Ok(None) => return Ok(body),
                Err(error) => return Err(no_answer(&self.target, error)),
            }
        }
    }

    pub async fn text(self) -> Result<String> {
        let target = self.target.clone();
        String::from_utf8(self.bytes().await?).map_err(|_| {
            Error::new(StatusCode::BAD_GATEWAY, "an upstream service failed")
                .with_detail(format!("{target}: the response is not UTF-8"))
        })
    }

    /// The body as JSON. A body of another shape is a `502`: the service
    /// broke its contract, the client of this one did nothing wrong.
    pub async fn json<T: DeserializeOwned>(self) -> Result<T> {
        let target = self.target.clone();
        let body = self.bytes().await?;
        serde_json::from_slice(&body).map_err(|error| {
            Error::new(StatusCode::BAD_GATEWAY, "an upstream service failed")
                .with_detail(format!("{target}: unexpected response body: {error}"))
        })
    }
}
