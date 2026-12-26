//! WebSockets, behind the `ws` feature.
//!
//! ```
//! use rest_rs_http::ws::{self, Message};
//! use rest_rs_http::{Request, Response, Result};
//!
//! async fn echo(mut req: Request) -> Result<Response> {
//!     ws::upgrade(&mut req, |mut socket| async move {
//!         // `recv` ends when the client closes or the connection drops.
//!         while let Some(Ok(message)) = socket.recv().await {
//!             if socket.send(message).await.is_err() {
//!                 break;
//!             }
//!         }
//!     })
//! }
//! ```
//!
//! Browsers do not apply CORS to WebSockets: any site can open one to your
//! server, and cookies are sent along. If the socket is authenticated by a
//! cookie, restrict it with [`Options::allow_origins`].

use std::future::Future;

use bytes::Bytes;
use futures_util::{SinkExt, StreamExt};
use http::{header, HeaderValue, StatusCode};
use hyper::upgrade::{OnUpgrade, Upgraded};
use hyper_util::rt::TokioIo;
use tokio_tungstenite::tungstenite::handshake::derive_accept_key;
use tokio_tungstenite::tungstenite::protocol::{Role, WebSocketConfig};
use tokio_tungstenite::tungstenite::Message as Raw;
use tokio_tungstenite::WebSocketStream;

use crate::error::{Error, Result};
use crate::request::Request;
use crate::response::Response;

/// A message to or from the peer. Pings are answered automatically.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Message {
    Text(String),
    Binary(Bytes),
}

impl Message {
    pub fn text(text: impl Into<String>) -> Self {
        Self::Text(text.into())
    }

    /// A text message holding `value` as JSON.
    pub fn json<T: serde::Serialize + ?Sized>(value: &T) -> Result<Self> {
        Ok(Self::Text(serde_json::to_string(value)?))
    }
}

/// Settings for [`upgrade_with`].
#[derive(Debug, Clone)]
pub struct Options {
    max_message_bytes: usize,
    allowed_origins: Option<Vec<String>>,
    any_origin: bool,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            max_message_bytes: 1024 * 1024,
            allowed_origins: None,
            any_origin: false,
        }
    }
}

impl Options {
    pub fn new() -> Self {
        Self::default()
    }

    /// The largest message accepted from the client (default 1 MiB). A
    /// larger one closes the connection.
    pub fn max_message_bytes(mut self, bytes: usize) -> Self {
        self.max_message_bytes = bytes;
        self
    }

    /// Accept the socket only from pages on these origins, e.g.
    /// `https://app.example.com`. Other origins, and clients that send
    /// none, are answered with `403`.
    ///
    /// Without this, a browser page may connect only from the site the
    /// socket is served on (its `origin` must match the request's `host`);
    /// clients that are not browsers send no `origin` and are accepted.
    pub fn allow_origins<I, S>(mut self, origins: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        self.allowed_origins = Some(origins.into_iter().map(Into::into).collect());
        self
    }
}

impl Options {
    /// Accept the socket from pages on any site.
    ///
    /// Browsers send the user's cookies with a WebSocket handshake whatever
    /// site the page is from, so use this only for sockets that do not
    /// rely on cookies to know who is connected.
    pub fn allow_any_origin(mut self) -> Self {
        self.any_origin = true;
        self
    }
}

/// Whether `origin` (`https://example.com:8443`) names the same host and
/// port as the `host` header. On an encrypted connection the page must be
/// encrypted too: a plain `http://` page on the same host could have been
/// tampered with on the network.
fn same_origin(origin: &str, host: Option<&str>, secure: bool) -> bool {
    let Some((scheme, authority)) = origin.split_once("://") else {
        return false;
    };
    if secure && !scheme.eq_ignore_ascii_case("https") {
        return false;
    }
    host.is_some_and(|host| host.eq_ignore_ascii_case(authority))
}

/// A handshake key is 16 random bytes in base64: 22 characters and `==`.
fn valid_key(key: &str) -> bool {
    key.len() == 24
        && key.ends_with("==")
        && key[..22]
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'+' || byte == b'/')
}

/// An open WebSocket.
pub struct WebSocket {
    inner: WebSocketStream<TokioIo<Upgraded>>,
    guard: Option<crate::server::ConnectionGuard>,
}

impl WebSocket {
    /// The next message, or `None` once the peer has closed the socket.
    /// An `Err` means the connection broke or the peer violated the
    /// protocol; the socket is unusable afterwards.
    ///
    /// When the server shuts down, the socket is closed and this returns
    /// `None`, so a handler that loops on `recv` ends by itself.
    pub async fn recv(&mut self) -> Option<Result<Message>> {
        loop {
            let next = match &mut self.guard {
                Some(guard) => tokio::select! {
                    next = self.inner.next() => next,
                    _ = stopping(&mut guard.shutdown) => {
                        let _ = self.inner.close(None).await;
                        return None;
                    }
                },
                None => self.inner.next().await,
            };
            return match next? {
                Ok(Raw::Text(text)) => Some(Ok(Message::Text(text.as_str().to_owned()))),
                Ok(Raw::Binary(bytes)) => Some(Ok(Message::Binary(bytes))),
                Ok(Raw::Close(_)) => None,
                // Pings are answered by the library; nothing to hand over.
                Ok(_) => continue,
                Err(e) => Some(Err(
                    Error::bad_request("websocket failed").with_detail(e.to_string())
                )),
            };
        }
    }

    /// Send one message. Fails once the peer is gone.
    pub async fn send(&mut self, message: Message) -> Result<()> {
        let raw = match message {
            Message::Text(text) => Raw::text(text),
            Message::Binary(bytes) => Raw::binary(bytes),
        };
        self.inner
            .send(raw)
            .await
            .map_err(|e| Error::bad_request("websocket send failed").with_detail(e.to_string()))
    }

    /// Say goodbye and close. Dropping the socket closes it too, less politely.
    pub async fn close(mut self) {
        let _ = self.inner.close(None).await;
    }
}

/// Turn this request into a WebSocket with the default [`Options`].
/// `handler` runs in its own task once the handshake has completed.
///
/// Returns the `101 Switching Protocols` response the handler must return.
/// A request that is not a WebSocket handshake is a `400`.
pub fn upgrade<H, Fut>(req: &mut Request, handler: H) -> Result<Response>
where
    H: FnOnce(WebSocket) -> Fut + Send + 'static,
    Fut: Future<Output = ()> + Send + 'static,
{
    upgrade_with(req, Options::default(), handler)
}

/// [`upgrade`] with explicit [`Options`].
pub fn upgrade_with<H, Fut>(req: &mut Request, options: Options, handler: H) -> Result<Response>
where
    H: FnOnce(WebSocket) -> Fut + Send + 'static,
    Fut: Future<Output = ()> + Send + 'static,
{
    let has_token = |name: &str, token: &str| {
        req.header(name).is_some_and(|value| {
            value
                .split(',')
                .any(|part| part.trim().eq_ignore_ascii_case(token))
        })
    };
    if !has_token("connection", "upgrade") || !has_token("upgrade", "websocket") {
        return Err(Error::bad_request("expected a websocket handshake"));
    }
    if req.header("sec-websocket-version") != Some("13") {
        return Err(Error::new(
            StatusCode::UPGRADE_REQUIRED,
            "unsupported websocket version",
        )
        .with_details(serde_json::json!({ "supported": "13" })));
    }
    let key = req
        .header("sec-websocket-key")
        .ok_or_else(|| Error::bad_request("missing `sec-websocket-key`"))?;
    if !valid_key(key) {
        return Err(Error::bad_request("invalid `sec-websocket-key`"));
    }
    let accept = HeaderValue::from_str(&derive_accept_key(key.as_bytes()))
        .map_err(|_| Error::bad_request("invalid `sec-websocket-key`"))?;

    let origin = req.header("origin");
    let origin_allowed = if options.any_origin {
        true
    } else if let Some(allowed) = &options.allowed_origins {
        // An origin never ends in `/`; forgive one in the configuration.
        let origin = origin.unwrap_or("");
        allowed
            .iter()
            .any(|candidate| candidate.trim_end_matches('/').eq_ignore_ascii_case(origin))
    } else {
        // By default a page may connect only from the site itself.
        // Clients that are not browsers send no origin.
        // Encrypted here, or at a proxy that says so. A browser page
        // cannot set this header, so trusting it only ever refuses more.
        let secure = req
            .extension::<crate::server::ConnectionGuard>()
            .is_some_and(|guard| guard.secure)
            || req
                .header("x-forwarded-proto")
                .is_some_and(|proto| proto.eq_ignore_ascii_case("https"));
        origin.is_none_or(|origin| same_origin(origin, req.header("host"), secure))
    };
    if !origin_allowed {
        return Err(Error::forbidden("origin not allowed"));
    }

    // Keeps the connection slot and hears about shutdown.
    let guard = req.extension::<crate::server::ConnectionGuard>().cloned();
    let on_upgrade = req.take_extension::<OnUpgrade>().ok_or_else(|| {
        Error::internal(
            "this connection cannot be upgraded (requests built by hand cannot open a websocket)",
        )
    })?;

    tokio::spawn(async move {
        match on_upgrade.await {
            Ok(upgraded) => {
                let mut config = WebSocketConfig::default();
                config.max_message_size = Some(options.max_message_bytes);
                config.max_frame_size = Some(options.max_message_bytes);
                let inner = WebSocketStream::from_raw_socket(
                    TokioIo::new(upgraded),
                    Role::Server,
                    Some(config),
                )
                .await;
                handler(WebSocket { inner, guard }).await;
            }
            Err(e) => tracing::debug!(error = %e, "websocket upgrade failed"),
        }
    });

    Ok(Response::new(StatusCode::SWITCHING_PROTOCOLS)
        .with_header(header::CONNECTION, HeaderValue::from_static("upgrade"))
        .with_header(header::UPGRADE, HeaderValue::from_static("websocket"))
        .with_header(header::SEC_WEBSOCKET_ACCEPT, accept))
}

/// Completes when the server starts shutting down.
async fn stopping(shutdown: &mut tokio::sync::watch::Receiver<bool>) {
    loop {
        if *shutdown.borrow() {
            return;
        }
        if shutdown.changed().await.is_err() {
            // The server is gone without announcing shutdown: nothing to wait for.
            return std::future::pending().await;
        }
    }
}
