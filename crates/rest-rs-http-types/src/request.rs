use std::net::SocketAddr;
use std::str::FromStr;
use std::sync::{Arc, Mutex};

use bytes::Bytes;
use http::{Extensions, HeaderMap, HeaderName, HeaderValue, Method, StatusCode, Uri};
use http_body_util::combinators::BoxBody;
use http_body_util::{BodyExt, LengthLimitError, Limited};
use hyper::body::Incoming;
use serde::de::DeserializeOwned;
use serde::Serialize;

use futures_util::stream::BoxStream;
use futures_util::{Stream, StreamExt};

use crate::multipart::Multipart;
use rest_rs_error::{Error, Result};

/// How many bytes of body are read unless the router says otherwise.
#[doc(hidden)]
pub const DEFAULT_BODY_LIMIT: usize = 2 * 1024 * 1024;

enum Body {
    Empty,
    Bytes(Bytes),
    Incoming(Incoming),
    /// Reading failed with this status; asking again fails the same way.
    Failed(StatusCode),
    /// A body handed back by something that wrapped it, such as a tower layer.
    Boxed(BoxBody<Bytes, BodyFailed>),
}

/// Why reading a [`RequestBody`] failed.
#[doc(hidden)]
#[derive(Debug)]
pub struct BodyFailed(String);

impl std::fmt::Display for BodyFailed {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for BodyFailed {}

fn unsupported_media_type() -> Error {
    Error::new(
        StatusCode::UNSUPPORTED_MEDIA_TYPE,
        "expected `content-type: application/json`",
    )
}

/// The client stopped sending its body.
#[derive(Debug)]
struct BodyStalled;

impl std::fmt::Display for BodyStalled {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("the request body stalled")
    }
}

impl std::error::Error for BodyStalled {}

/// Fails a body when no data arrives for `timeout`. The clock restarts
/// with every frame.
struct IdleTimeout<B> {
    body: B,
    timeout: Option<std::time::Duration>,
    sleep: Option<std::pin::Pin<Box<tokio::time::Sleep>>>,
}

impl<B> IdleTimeout<B> {
    fn new(body: B, timeout: Option<std::time::Duration>) -> Self {
        Self {
            body,
            timeout,
            sleep: None,
        }
    }
}

impl<B> hyper::body::Body for IdleTimeout<B>
where
    B: hyper::body::Body<Data = Bytes> + Unpin,
    B::Error: Into<Box<dyn std::error::Error + Send + Sync>>,
{
    type Data = Bytes;
    type Error = Box<dyn std::error::Error + Send + Sync>;

    fn poll_frame(
        mut self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<Option<std::result::Result<hyper::body::Frame<Bytes>, Self::Error>>> {
        use std::future::Future;
        use std::task::Poll;
        let this = &mut *self;
        if let Poll::Ready(frame) = std::pin::Pin::new(&mut this.body).poll_frame(cx) {
            this.sleep = None;
            return Poll::Ready(frame.map(|frame| frame.map_err(Into::into)));
        }
        let Some(timeout) = this.timeout else {
            return Poll::Pending;
        };
        let sleep = this
            .sleep
            .get_or_insert_with(|| Box::pin(tokio::time::sleep(timeout)));
        match sleep.as_mut().poll(cx) {
            Poll::Ready(()) => Poll::Ready(Some(Err(Box::new(BodyStalled)))),
            Poll::Pending => Poll::Pending,
        }
    }

    fn size_hint(&self) -> hyper::body::SizeHint {
        self.body.size_hint()
    }
}

fn too_large() -> Error {
    Error::new(StatusCode::PAYLOAD_TOO_LARGE, "request body too large")
}

fn read_error(error: Box<dyn std::error::Error + Send + Sync>) -> Error {
    if error.downcast_ref::<LengthLimitError>().is_some() {
        too_large()
    } else if error.downcast_ref::<BodyStalled>().is_some() {
        Error::new(
            StatusCode::REQUEST_TIMEOUT,
            "the request body took too long to arrive",
        )
    } else {
        Error::bad_request("failed to read request body").with_detail(error)
    }
}

async fn collect_limited<B>(body: B, limit: usize) -> Result<Bytes>
where
    B: hyper::body::Body<Data = Bytes>,
    B::Error: Into<Box<dyn std::error::Error + Send + Sync>>,
{
    match Limited::new(body, limit).collect().await {
        Ok(collected) => Ok(collected.to_bytes()),
        Err(e) => Err(read_error(e)),
    }
}

fn stream_limited<B>(body: B, max_bytes: u64) -> BoxStream<'static, Result<Bytes>>
where
    B: hyper::body::Body<Data = Bytes> + Send + 'static,
    B::Error: Into<Box<dyn std::error::Error + Send + Sync>>,
{
    let limit = usize::try_from(max_bytes).unwrap_or(usize::MAX);
    Box::pin(
        Limited::new(body, limit)
            .into_data_stream()
            .map(|chunk| chunk.map_err(read_error)),
    )
}

/// The unread body of a request that was taken apart.
#[doc(hidden)]
pub struct RequestBody(Body);

impl hyper::body::Body for RequestBody {
    type Data = Bytes;
    type Error = BodyFailed;

    fn poll_frame(
        mut self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<Option<std::result::Result<hyper::body::Frame<Bytes>, Self::Error>>> {
        use std::pin::Pin;
        use std::task::Poll;
        match &mut self.0 {
            Body::Empty | Body::Failed(_) => Poll::Ready(None),
            Body::Bytes(bytes) if bytes.is_empty() => Poll::Ready(None),
            Body::Bytes(bytes) => {
                Poll::Ready(Some(Ok(hyper::body::Frame::data(std::mem::take(bytes)))))
            }
            Body::Incoming(incoming) => Pin::new(incoming)
                .poll_frame(cx)
                .map(|frame| frame.map(|frame| frame.map_err(|e| BodyFailed(e.to_string())))),
            Body::Boxed(boxed) => Pin::new(boxed).poll_frame(cx),
        }
    }

    fn is_end_stream(&self) -> bool {
        match &self.0 {
            Body::Empty | Body::Failed(_) => true,
            Body::Bytes(bytes) => bytes.is_empty(),
            Body::Incoming(incoming) => incoming.is_end_stream(),
            Body::Boxed(boxed) => boxed.is_end_stream(),
        }
    }

    fn size_hint(&self) -> hyper::body::SizeHint {
        match &self.0 {
            Body::Empty | Body::Failed(_) => hyper::body::SizeHint::with_exact(0),
            Body::Bytes(bytes) => hyper::body::SizeHint::with_exact(bytes.len() as u64),
            Body::Incoming(incoming) => incoming.size_hint(),
            Body::Boxed(boxed) => boxed.size_hint(),
        }
    }
}

/// What a request keeps besides its HTTP parts while it is taken apart.
#[doc(hidden)]
#[derive(Clone)]
pub struct Carried {
    body_limit: usize,
    remote_addr: Option<SocketAddr>,
    body_read_timeout: Option<std::time::Duration>,
    params: Vec<(Box<str>, Box<str>)>,
    route: Option<Arc<str>>,
}

/// An incoming HTTP request.
///
/// Everything is read through explicit, typed methods that return
/// [`Result`], so a bad request becomes a `4xx` response via `?`.
pub struct Request {
    pub method: Method,
    pub uri: Uri,
    pub headers: HeaderMap,
    extensions: Extensions,
    params: Vec<(Box<str>, Box<str>)>,
    body: Body,
    body_limit: usize,
    remote_addr: Option<SocketAddr>,
    /// How long the client may pause while sending the body.
    body_read_timeout: Option<std::time::Duration>,
    route: Option<Arc<str>>,
}

/// Tells a middleware which route matched, after it has passed the request
/// on: see [`Request::watch_route`].
#[derive(Clone, Default)]
pub struct MatchedRoute(Arc<Mutex<Option<Arc<str>>>>);

impl MatchedRoute {
    /// The pattern of the route that matched, e.g. `/todos/{id}`. `None`
    /// until routing has happened, and when no route matched.
    pub fn get(&self) -> Option<Arc<str>> {
        self.0
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone()
    }
}

impl Request {
    /// Build a request by hand. Mostly useful in tests with `App::handle`.
    pub fn new(method: Method, uri: &str) -> Self {
        Self {
            method,
            uri: uri.parse().expect("Request::new: invalid uri"),
            headers: HeaderMap::new(),
            extensions: Extensions::new(),
            params: Vec::new(),
            body: Body::Empty,
            body_limit: DEFAULT_BODY_LIMIT,
            remote_addr: None,
            body_read_timeout: None,
            route: None,
        }
    }

    pub fn get(uri: &str) -> Self {
        Self::new(Method::GET, uri)
    }

    pub fn post(uri: &str) -> Self {
        Self::new(Method::POST, uri)
    }

    pub fn put(uri: &str) -> Self {
        Self::new(Method::PUT, uri)
    }

    pub fn patch(uri: &str) -> Self {
        Self::new(Method::PATCH, uri)
    }

    pub fn delete(uri: &str) -> Self {
        Self::new(Method::DELETE, uri)
    }

    /// Builder: set a header. The name may be written in any case.
    ///
    /// Panics on a name or value that is not valid in HTTP: this is for
    /// building requests in tests, not for data from outside.
    pub fn with_header(mut self, name: &str, value: &str) -> Self {
        self.headers.insert(
            HeaderName::from_bytes(name.as_bytes()).expect("Request::with_header: invalid name"),
            HeaderValue::from_str(value).expect("Request::with_header: invalid value"),
        );
        self
    }

    /// Builder: set the address the request came from.
    pub fn with_remote_addr(mut self, addr: SocketAddr) -> Self {
        self.remote_addr = Some(addr);
        self
    }

    /// Builder: set a raw body.
    pub fn with_body(mut self, body: impl Into<Bytes>) -> Self {
        self.body = Body::Bytes(body.into());
        self
    }

    /// Builder: set a JSON body and `content-type`.
    pub fn with_json<T: Serialize>(self, value: &T) -> Self {
        let body = serde_json::to_vec(value).expect("Request::with_json: serialization failed");
        self.with_header("content-type", "application/json")
            .with_body(body)
    }

    /// The request path, without the query string.
    pub fn path(&self) -> &str {
        self.uri.path()
    }

    /// A header as `&str`. `None` if missing or not valid UTF-8.
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers.get(name)?.to_str().ok()
    }

    /// The pattern of the route that matched, e.g. `/todos/{id}`. `None` in
    /// middleware (routing has not happened yet) and in a fallback.
    pub fn route(&self) -> Option<&str> {
        self.route.as_deref()
    }

    /// The address of the peer that opened the connection.
    ///
    /// Behind a reverse proxy or load balancer this is the proxy, not the
    /// end user. `None` for requests built by hand.
    pub fn remote_addr(&self) -> Option<SocketAddr> {
        self.remote_addr
    }

    /// A cookie sent by the client, percent-decoded.
    pub fn cookie(&self, name: &str) -> Option<String> {
        self.headers
            .get_all(http::header::COOKIE)
            .iter()
            .filter_map(|value| value.to_str().ok())
            .find_map(|value| crate::cookie::find(value, name))
    }

    /// The token of an `authorization: Bearer <token>` header.
    pub fn bearer_token(&self) -> Option<&str> {
        let (scheme, token) = self.header("authorization")?.split_once(' ')?;
        let token = token.trim();
        (scheme.eq_ignore_ascii_case("bearer") && !token.is_empty()).then_some(token)
    }

    /// A path parameter (`/users/{id}`) parsed into `T`. Parse failure is a `400`.
    pub fn param<T: FromStr>(&self, name: &str) -> Result<T> {
        let raw = self
            .params
            .iter()
            .find(|(key, _)| &**key == name)
            .map(|(_, value)| &**value)
            .ok_or_else(|| Error::internal(format!("route has no path parameter `{name}`")))?;
        raw.parse()
            .map_err(|_| Error::bad_request(format!("invalid path parameter `{name}`")))
    }

    /// The query string deserialized into `T`. Failure is a `400`.
    pub fn query<T: DeserializeOwned>(&self) -> Result<T> {
        serde_urlencoded::from_str(self.uri.query().unwrap_or(""))
            .map_err(|e| Error::bad_request(format!("invalid query string: {e}")))
    }

    /// The whole body. Bodies over the limit are a `413`.
    pub async fn bytes(&mut self) -> Result<Bytes> {
        match std::mem::replace(&mut self.body, Body::Empty) {
            Body::Empty => Ok(Bytes::new()),
            Body::Failed(status) => {
                self.body = Body::Failed(status);
                Err(Error::new(status, "the request body could not be read"))
            }
            Body::Bytes(bytes) => {
                // Requests built in tests obey the limit like real ones.
                if bytes.len() > self.body_limit {
                    self.body = Body::Failed(StatusCode::PAYLOAD_TOO_LARGE);
                    return Err(too_large());
                }
                self.body = Body::Bytes(bytes.clone());
                Ok(bytes)
            }
            body => {
                // Refuse oversized bodies up front when the client declares the size.
                let declared = self
                    .header("content-length")
                    .and_then(|v| v.parse::<u64>().ok());
                if declared.is_some_and(|length| length > self.body_limit as u64) {
                    self.body = Body::Failed(StatusCode::PAYLOAD_TOO_LARGE);
                    return Err(too_large());
                }
                let read = match body {
                    Body::Incoming(incoming) => {
                        let timed = IdleTimeout::new(incoming, self.body_read_timeout);
                        collect_limited(timed, self.body_limit).await
                    }
                    Body::Boxed(boxed) => {
                        let timed = IdleTimeout::new(boxed, self.body_read_timeout);
                        collect_limited(timed, self.body_limit).await
                    }
                    Body::Empty | Body::Bytes(_) | Body::Failed(_) => unreachable!("handled above"),
                };
                let bytes = match read {
                    Ok(bytes) => bytes,
                    Err(error) => {
                        // The data is gone: a second read must not look like an empty body.
                        self.body = Body::Failed(error.status());
                        return Err(error);
                    }
                };
                self.body = Body::Bytes(bytes.clone());
                Ok(bytes)
            }
        }
    }

    /// The body as a stream of chunks, for uploads too large to hold in
    /// memory. At most `max_bytes` are read; past that the stream yields a
    /// `413` error. The router's `body_limit` does not apply here.
    ///
    /// The body can be read once: after this, `bytes()` and `json()` see an
    /// empty body.
    pub fn body_stream(
        &mut self,
        max_bytes: u64,
    ) -> impl Stream<Item = Result<Bytes>> + Send + 'static {
        let too_large = || Error::new(StatusCode::PAYLOAD_TOO_LARGE, "request body too large");
        let stream: BoxStream<'static, Result<Bytes>> =
            match std::mem::replace(&mut self.body, Body::Empty) {
                Body::Empty => Box::pin(futures_util::stream::empty()),
                Body::Failed(status) => Box::pin(futures_util::stream::once(async move {
                    Err(Error::new(status, "the request body could not be read"))
                })),
                Body::Bytes(bytes) if bytes.len() as u64 > max_bytes => {
                    Box::pin(futures_util::stream::once(async move { Err(too_large()) }))
                }
                Body::Bytes(bytes) => {
                    Box::pin(futures_util::stream::once(async move { Ok(bytes) }))
                }
                Body::Incoming(incoming) => stream_limited(
                    IdleTimeout::new(incoming, self.body_read_timeout),
                    max_bytes,
                ),
                Body::Boxed(boxed) => {
                    stream_limited(IdleTimeout::new(boxed, self.body_read_timeout), max_bytes)
                }
            };
        stream
    }

    /// The body as `multipart/form-data` (file uploads), read field by
    /// field. At most `max_bytes` are read in total; past that reading fails
    /// with `413`. A missing or wrong `content-type` is a `415`.
    pub fn multipart(&mut self, max_bytes: u64) -> Result<Multipart> {
        let boundary = self
            .header("content-type")
            .and_then(|content_type| multer::parse_boundary(content_type).ok())
            .ok_or_else(|| {
                Error::new(
                    StatusCode::UNSUPPORTED_MEDIA_TYPE,
                    "expected `content-type: multipart/form-data`",
                )
            })?;
        Ok(Multipart::new(self.body_stream(max_bytes), boundary))
    }

    /// The body deserialized from JSON into `T`. Failure is a `400`.
    ///
    /// A body whose `content-type` is missing or not JSON is a `415`.
    /// Browsers cannot send `application/json` cross-site without a CORS
    /// preflight, so this also stops cross-site form posts (and `fetch`
    /// with `mode: "no-cors"`) from reaching JSON handlers.
    pub async fn json<T: DeserializeOwned>(&mut self) -> Result<T> {
        let media_type = self.header("content-type").map(|content_type| {
            content_type
                .split(';')
                .next()
                .unwrap_or("")
                .trim()
                .to_ascii_lowercase()
        });
        let is_json = media_type.as_deref().is_some_and(|media_type| {
            media_type == "application/json" || media_type.ends_with("+json")
        });
        // A compressed body would be read as garbage. Refuse it by name.
        if self
            .header("content-encoding")
            .is_some_and(|encoding| !encoding.trim().eq_ignore_ascii_case("identity"))
        {
            return Err(Error::new(
                StatusCode::UNSUPPORTED_MEDIA_TYPE,
                "compressed request bodies are not supported; send the body without `content-encoding`",
            ));
        }
        if media_type.is_some() && !is_json {
            return Err(unsupported_media_type());
        }
        let bytes = self.bytes().await?;
        // Without a content type only an empty body is let through (and
        // then fails as invalid JSON, a `400`).
        if media_type.is_none() && !bytes.is_empty() {
            return Err(unsupported_media_type());
        }
        serde_json::from_slice(&bytes)
            .map_err(|e| Error::bad_request(format!("invalid JSON body: {e}")))
    }

    /// The body deserialized from `application/x-www-form-urlencoded` into `T`. Failure is a `400`.
    pub async fn form<T: DeserializeOwned>(&mut self) -> Result<T> {
        let bytes = self.bytes().await?;
        serde_urlencoded::from_bytes(&bytes)
            .map_err(|e| Error::bad_request(format!("invalid form body: {e}")))
    }

    /// For middleware that labels its output by route (metrics, tracing):
    /// a handle that will hold the matched route's pattern once the
    /// request has been routed. Call it before `next.run(req)` and read it
    /// afterwards.
    pub fn watch_route(&mut self) -> MatchedRoute {
        if let Some(watched) = self.extension::<MatchedRoute>() {
            return watched.clone();
        }
        let watched = MatchedRoute::default();
        self.insert(watched.clone());
        watched
    }

    /// Attach request-scoped data (e.g. the authenticated user) for later handlers.
    pub fn insert<T: Clone + Send + Sync + 'static>(&mut self, value: T) {
        self.extensions.insert(value);
    }

    /// Request-scoped data previously stored with [`Request::insert`].
    pub fn extension<T: Send + Sync + 'static>(&self) -> Option<&T> {
        self.extensions.get()
    }

    /// Like [`Request::extension`], but a missing value is a `500`.
    pub fn require<T: Clone + Send + Sync + 'static>(&self) -> Result<T> {
        self.extension::<T>().cloned().ok_or_else(|| {
            Error::internal(format!(
                "request extension `{}` is missing; is the guard or middleware that inserts it applied to this route?",
                std::any::type_name::<T>()
            ))
        })
    }
}

/// What the server, the router and the adapters need from a request. Kept
/// apart from the methods above: it is for the crates of this repository,
/// not part of the public API.
#[doc(hidden)]
impl Request {
    pub fn from_hyper(
        req: hyper::Request<Incoming>,
        body_limit: usize,
        remote_addr: Option<SocketAddr>,
    ) -> Self {
        let (parts, body) = req.into_parts();
        Self {
            method: parts.method,
            uri: parts.uri,
            headers: parts.headers,
            extensions: parts.extensions,
            params: Vec::new(),
            body: Body::Incoming(body),
            body_limit,
            remote_addr,
            body_read_timeout: None,
            route: None,
        }
    }

    pub fn with_body_read_timeout(mut self, timeout: std::time::Duration) -> Self {
        self.body_read_timeout = Some(timeout);
        self
    }

    /// Take the request apart, to pass it through code that works on
    /// `http::Request`. [`Request::from_parts`] puts it together again.
    pub fn into_parts(self) -> (http::request::Parts, RequestBody, Carried) {
        let mut request = http::Request::new(());
        *request.method_mut() = self.method;
        *request.uri_mut() = self.uri;
        *request.headers_mut() = self.headers;
        *request.extensions_mut() = self.extensions;
        let (parts, ()) = request.into_parts();
        (
            parts,
            RequestBody(self.body),
            Carried {
                body_limit: self.body_limit,
                remote_addr: self.remote_addr,
                body_read_timeout: self.body_read_timeout,
                params: self.params,
                route: self.route,
            },
        )
    }

    pub fn from_parts<B>(parts: http::request::Parts, body: B, carried: Carried) -> Self
    where
        B: hyper::body::Body<Data = Bytes> + Send + Sync + 'static,
        B::Error: std::fmt::Display,
    {
        Self {
            method: parts.method,
            uri: parts.uri,
            headers: parts.headers,
            extensions: parts.extensions,
            params: carried.params,
            body: Body::Boxed(body.map_err(|e| BodyFailed(e.to_string())).boxed()),
            body_limit: carried.body_limit,
            remote_addr: carried.remote_addr,
            body_read_timeout: carried.body_read_timeout,
            route: carried.route,
        }
    }

    /// Remove and return a request extension.
    pub fn take_extension<T: Clone + Send + Sync + 'static>(&mut self) -> Option<T> {
        self.extensions.remove::<T>()
    }

    pub fn set_body_limit(&mut self, bytes: usize) {
        self.body_limit = bytes;
    }

    pub fn push_param(&mut self, name: Box<str>, value: Box<str>) {
        self.params.push((name, value));
    }

    pub fn set_route(&mut self, pattern: Arc<str>, params: Vec<(Box<str>, Box<str>)>) {
        if let Some(watched) = self.extension::<MatchedRoute>() {
            *watched
                .0
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(pattern.clone());
        }
        self.route = Some(pattern);
        self.params = params;
    }
}
