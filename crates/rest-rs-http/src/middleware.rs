//! Ready-made middleware.
//!
//! ```no_run
//! use std::time::Duration;
//! use rest_rs_http::middleware::{compression, concurrency_limit, cors, logger, request_id, timeout, Cors};
//! use rest_rs_http::Router;
//!
//! let router = Router::new()
//!     .middleware(request_id)
//!     .middleware(logger)
//!     .middleware(cors(Cors::new().allow_origin("https://app.example.com")))
//!     .middleware(concurrency_limit(512))
//!     .middleware(timeout(Duration::from_secs(30)))
//!     .middleware(compression);
//! ```

use std::io::Write;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use http::{header, HeaderName, HeaderValue, Method, StatusCode};

use crate::{BoxFuture, Error, IntoResponse, Next, Request, Response};

/// Log method, path, status and latency of every request via `tracing`.
pub async fn logger(req: Request, next: Next) -> Response {
    let method = req.method.clone();
    let path = req.path().to_owned();
    let request_id = req.extension::<RequestId>().map(|id| id.0.clone());
    let started = Instant::now();
    let response = next.run(req).await;
    tracing::info!(
        %method,
        path,
        status = response.status.as_u16(),
        elapsed_ms = started.elapsed().as_secs_f64() * 1000.0,
        request_id,
        "request"
    );
    response
}

/// The id of the current request. Read it with `req.extension::<RequestId>()`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RequestId(pub String);

const X_REQUEST_ID: HeaderName = HeaderName::from_static("x-request-id");

/// Give every request an id: the incoming `x-request-id` header, or a new one.
/// The id is stored as a [`RequestId`] extension and echoed on the response.
/// Add it before [`logger`] so log lines carry the id.
pub async fn request_id(mut req: Request, next: Next) -> Response {
    static COUNTER: AtomicU64 = AtomicU64::new(0);

    let id = match req.header("x-request-id") {
        Some(id) if !id.is_empty() && id.len() <= 128 => id.to_owned(),
        _ => {
            let nanos = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map_or(0, |d| d.as_nanos() as u64);
            format!(
                "{nanos:016x}{:08x}",
                COUNTER.fetch_add(1, Ordering::Relaxed) as u32
            )
        }
    };
    req.insert(RequestId(id.clone()));
    let response = next.run(req).await;
    match HeaderValue::from_str(&id) {
        Ok(value) => response.with_header(X_REQUEST_ID, value),
        Err(_) => response,
    }
}

/// Join the trace the caller started (the `traceparent` header), or start
/// one. The context is available to the handler as
/// [`trace::current()`](crate::trace::current) and as a
/// [`TraceContext`](crate::trace::TraceContext) extension, and every log
/// line written while the request is handled carries its `trace_id`.
///
/// Add it before [`logger`]. See [`crate::trace`].
pub async fn trace_context(mut req: Request, next: Next) -> Response {
    use tracing::Instrument;

    let context = req
        .header("traceparent")
        .and_then(crate::trace::TraceContext::parse)
        .map_or_else(crate::trace::TraceContext::new_root, |parent| {
            parent.child()
        });
    req.insert(context);
    let span = tracing::info_span!(
        "request",
        trace_id = %context.trace_id(),
        span_id = %context.span_id()
    );
    crate::trace::scope(context, next.run(req))
        .instrument(span)
        .await
}

/// Answer `503 Service Unavailable` when a request takes longer than `limit`
/// to produce its response.
///
/// The clock stops when the handler returns: the body of a streamed
/// response (a download, an event stream) may take as long as it needs. A
/// client that stops reading is cut off by `Server::write_timeout`.
pub fn timeout(
    limit: Duration,
) -> impl Fn(Request, Next) -> BoxFuture<'static, Response> + Send + Sync + 'static {
    move |req, next| {
        Box::pin(async move {
            match tokio::time::timeout(limit, next.run(req)).await {
                Ok(response) => response,
                Err(_) => Error::unavailable("request timed out").into_response(),
            }
        })
    }
}

/// Cross-origin settings for [`cors`].
///
/// Starts closed: no origin is allowed until you add one.
#[derive(Debug, Clone)]
pub struct Cors {
    origins: Vec<String>,
    any_origin: bool,
    methods: String,
    headers: String,
    credentials: bool,
    max_age: Duration,
}

impl Default for Cors {
    fn default() -> Self {
        Self::new()
    }
}

impl Cors {
    pub fn new() -> Self {
        Self {
            origins: Vec::new(),
            any_origin: false,
            methods: "GET, POST, PUT, PATCH, DELETE, OPTIONS".into(),
            headers: "content-type, authorization".into(),
            credentials: false,
            max_age: Duration::from_secs(600),
        }
    }

    /// Allow one origin, e.g. `"https://app.example.com"`. Call again to add more.
    ///
    /// `"*"` means every origin, the same as [`Cors::allow_any_origin`].
    pub fn allow_origin(mut self, origin: &str) -> Self {
        if origin.trim() == "*" {
            return self.allow_any_origin();
        }
        self.origins.push(origin.trim_end_matches('/').to_owned());
        self
    }

    /// Allow every origin. Cannot be combined with [`Cors::allow_credentials`]:
    /// that would let any website act with the user's cookies.
    pub fn allow_any_origin(mut self) -> Self {
        self.any_origin = true;
        self
    }

    /// Methods allowed in cross-origin requests, e.g. `&[Method::GET, Method::POST]`.
    pub fn allow_methods(mut self, methods: &[Method]) -> Self {
        self.methods = methods
            .iter()
            .map(Method::as_str)
            .collect::<Vec<_>>()
            .join(", ");
        self
    }

    /// Request headers allowed in cross-origin requests.
    pub fn allow_headers(mut self, headers: &[&str]) -> Self {
        self.headers = headers.join(", ");
        self
    }

    /// Allow cookies and `authorization` headers on cross-origin requests.
    pub fn allow_credentials(mut self) -> Self {
        self.credentials = true;
        self
    }

    /// How long browsers may cache a preflight answer.
    pub fn max_age(mut self, max_age: Duration) -> Self {
        self.max_age = max_age;
        self
    }

    /// The `access-control-allow-origin` value for a request origin, if allowed.
    fn allowed_origin(&self, origin: &str) -> Option<HeaderValue> {
        if self.any_origin {
            return Some(HeaderValue::from_static("*"));
        }
        if self.origins.iter().any(|allowed| allowed == origin) {
            return HeaderValue::from_str(origin).ok();
        }
        None
    }
}

/// Handle CORS: answer preflight requests and add the response headers.
///
/// # Panics
///
/// At startup, if `config` allows any origin together with credentials.
pub fn cors(
    config: Cors,
) -> impl Fn(Request, Next) -> BoxFuture<'static, Response> + Send + Sync + 'static {
    assert!(
        !(config.any_origin && config.credentials),
        "Cors: `allow_any_origin` cannot be combined with `allow_credentials`; list the allowed origins instead"
    );
    let config = Arc::new(config);
    move |req, next| {
        let config = config.clone();
        Box::pin(async move {
            let allowed = req
                .header("origin")
                .and_then(|origin| config.allowed_origin(origin));
            let preflight = req.method == Method::OPTIONS
                && req
                    .headers
                    .contains_key(header::ACCESS_CONTROL_REQUEST_METHOD);

            let mut response = if preflight {
                Response::new(StatusCode::NO_CONTENT)
            } else {
                next.run(req).await
            };
            response
                .headers
                .append(header::VARY, HeaderValue::from_static("origin"));
            let Some(origin) = allowed else {
                return response;
            };

            response
                .headers
                .insert(header::ACCESS_CONTROL_ALLOW_ORIGIN, origin);
            if config.credentials {
                response.headers.insert(
                    header::ACCESS_CONTROL_ALLOW_CREDENTIALS,
                    HeaderValue::from_static("true"),
                );
            }
            if preflight {
                let value = |text: &str| {
                    HeaderValue::from_str(text).unwrap_or(HeaderValue::from_static(""))
                };
                response
                    .headers
                    .insert(header::ACCESS_CONTROL_ALLOW_METHODS, value(&config.methods));
                response
                    .headers
                    .insert(header::ACCESS_CONTROL_ALLOW_HEADERS, value(&config.headers));
                response.headers.insert(
                    header::ACCESS_CONTROL_MAX_AGE,
                    HeaderValue::from(config.max_age.as_secs()),
                );
            }
            response
        })
    }
}

/// Answer `503 Service Unavailable` when more than `max` requests are
/// already being handled.
///
/// An async server accepts work without limit, so under overload requests
/// pile up, memory grows and every request gets slower. Refusing the excess
/// early keeps the requests that are admitted fast, and tells clients to
/// back off with `retry-after`.
///
/// Size `max` to what the slowest shared resource can take, e.g. a few times
/// the database pool size. A streamed response counts until its headers are
/// sent, not for as long as the stream stays open.
pub fn concurrency_limit(
    max: usize,
) -> impl Fn(Request, Next) -> BoxFuture<'static, Response> + Send + Sync + 'static {
    let slots = Arc::new(tokio::sync::Semaphore::new(max.max(1)));
    move |req, next| {
        let slots = slots.clone();
        Box::pin(async move {
            let Ok(_slot) = slots.try_acquire() else {
                return Error::unavailable("server is busy")
                    .into_response()
                    .with_header(header::RETRY_AFTER, HeaderValue::from_static("1"));
            };
            next.run(req).await
        })
    }
}

/// Add the response headers browsers use to block common attacks.
///
/// | header | effect |
/// |---|---|
/// | `x-content-type-options: nosniff` | the browser trusts `content-type` and does not guess |
/// | `x-frame-options: DENY` | the page cannot be shown inside another site's frame (clickjacking) |
/// | `referrer-policy: no-referrer` | URLs are not leaked to other sites |
/// | `strict-transport-security` | the browser uses HTTPS only, for a year |
/// | `cross-origin-resource-policy: same-origin` | other sites cannot embed the responses |
///
/// A header the handler already set is left alone. For an HTML site also set
/// a `content-security-policy` that fits its scripts and styles.
pub async fn security_headers(req: Request, next: Next) -> Response {
    const HEADERS: [(HeaderName, &str); 5] = [
        (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
        (header::X_FRAME_OPTIONS, "DENY"),
        (header::REFERRER_POLICY, "no-referrer"),
        (
            header::STRICT_TRANSPORT_SECURITY,
            "max-age=31536000; includeSubDomains",
        ),
        (
            HeaderName::from_static("cross-origin-resource-policy"),
            "same-origin",
        ),
    ];
    let mut response = next.run(req).await;
    for (name, value) in HEADERS {
        if !response.headers.contains_key(&name) {
            response
                .headers
                .insert(name, HeaderValue::from_static(value));
        }
    }
    response
}

/// How many requests one client may make in a window of time.
///
/// ```
/// use std::time::Duration;
/// use rest_rs_http::middleware::{rate_limit, RateLimit};
/// use rest_rs_http::Router;
///
/// let router = Router::new().middleware(rate_limit(RateLimit::new(100, Duration::from_secs(60))));
/// ```
///
/// Clients are told apart by connection address. Behind a reverse proxy
/// every request comes from the proxy, so call [`RateLimit::behind_proxy`].
///
/// Counts live in this process: with several instances each one counts on
/// its own.
pub struct RateLimit {
    max: u32,
    window: Duration,
    key: KeyFn,
}

type KeyFn = Arc<dyn Fn(&Request) -> Option<String> + Send + Sync>;

/// Past this many tracked clients, expired entries are swept.
const SWEEP_THRESHOLD: usize = 10_000;

/// The most clients tracked at once.
const MAX_TRACKED_CLIENTS: usize = 200_000;

impl RateLimit {
    /// At most `max` requests per `window` for each client.
    pub fn new(max: u32, window: Duration) -> Self {
        Self {
            max: max.max(1),
            window,
            key: Arc::new(|req| req.remote_addr().map(|addr| client_key(addr.ip()))),
        }
    }

    /// Identify clients by the last address in `x-forwarded-for`: the one
    /// your own proxy appended. Use this only when every request really
    /// passes through that proxy, otherwise clients can forge the header.
    pub fn behind_proxy(self) -> Self {
        self.by(|req| {
            // A proxy may append to the client's line or add a line of its
            // own: either way its entry is the very last one.
            let forwarded = req.headers.get_all("x-forwarded-for").iter().next_back()?;
            let last = forwarded.to_str().ok()?.rsplit(',').next()?.trim();
            if last.is_empty() {
                return None;
            }
            // Some proxies add the port: `203.0.113.7:4711`, `[2001:db8::1]:4711`.
            let ip = last
                .parse::<std::net::IpAddr>()
                .or_else(|_| last.parse::<std::net::SocketAddr>().map(|addr| addr.ip()));
            Some(match ip {
                Ok(ip) => client_key(ip),
                // Not an address: still a key, but of a bounded size.
                Err(_) => last.chars().take(64).collect(),
            })
        })
    }

    /// Identify clients your own way, e.g. by API key or user id. Requests
    /// for which `key` returns `None` share one bucket.
    pub fn by(mut self, key: impl Fn(&Request) -> Option<String> + Send + Sync + 'static) -> Self {
        self.key = Arc::new(key);
        self
    }
}

impl RateLimit {
    /// The limit, the window and the function that names the client, for
    /// rate limiters that keep their counts elsewhere (such as
    /// `rest-rs-redis`).
    #[allow(clippy::type_complexity)]
    pub fn into_parts(
        self,
    ) -> (
        u32,
        Duration,
        Arc<dyn Fn(&Request) -> Option<String> + Send + Sync>,
    ) {
        (self.max, self.window, self.key)
    }
}

/// One bucket per IPv4 address, and per IPv6 `/64`: a single IPv6 customer
/// usually controls a whole `/64` and could otherwise use a new address
/// for every request.
fn client_key(ip: std::net::IpAddr) -> String {
    match ip {
        std::net::IpAddr::V4(v4) => v4.to_string(),
        std::net::IpAddr::V6(v6) => match v6.to_ipv4_mapped() {
            Some(v4) => v4.to_string(),
            None => {
                let s = v6.segments();
                format!("{:x}:{:x}:{:x}:{:x}::/64", s[0], s[1], s[2], s[3])
            }
        },
    }
}

/// Answer `429 Too Many Requests` once a client exceeds `limit`.
///
/// Every response carries `x-ratelimit-limit` and `x-ratelimit-remaining`;
/// a refusal also carries `retry-after`.
pub fn rate_limit(
    limit: RateLimit,
) -> impl Fn(Request, Next) -> BoxFuture<'static, Response> + Send + Sync + 'static {
    struct Window {
        started: tokio::time::Instant,
        count: u32,
    }
    let RateLimit { max, window, key } = limit;
    let clients: Arc<std::sync::Mutex<std::collections::HashMap<String, Window>>> = Arc::default();
    let last_sweep = Arc::new(std::sync::Mutex::new(tokio::time::Instant::now()));

    move |req, next| {
        let client = key(&req).unwrap_or_default();
        let now = tokio::time::Instant::now();
        let last_sweep = last_sweep.clone();
        let (count, retry_after) = {
            let mut clients = clients
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            // Sweep at most once per window: when every entry is still
            // live, sweeping on each request would cost a full scan each time.
            if clients.len() >= SWEEP_THRESHOLD {
                let mut swept = last_sweep
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner());
                if now.duration_since(*swept) >= window {
                    clients.retain(|_, entry| now.duration_since(entry.started) < window);
                    *swept = now;
                }
            }
            // Past the cap, clients not seen yet share one bucket, so
            // memory stays bounded under a flood of made-up identities.
            let client = if clients.len() >= MAX_TRACKED_CLIENTS && !clients.contains_key(&client) {
                String::from("\0overflow")
            } else {
                client
            };
            let entry = clients.entry(client).or_insert(Window {
                started: now,
                count: 0,
            });
            if now.duration_since(entry.started) >= window {
                *entry = Window {
                    started: now,
                    count: 0,
                };
            }
            entry.count = entry.count.saturating_add(1);
            (
                entry.count,
                window.saturating_sub(now.duration_since(entry.started)),
            )
        };

        Box::pin(async move {
            let mut response = if count > max {
                Error::too_many_requests("too many requests")
                    .into_response()
                    .with_header(
                        header::RETRY_AFTER,
                        HeaderValue::from(retry_after.as_secs().max(1)),
                    )
            } else {
                next.run(req).await
            };
            response
                .headers
                .insert("x-ratelimit-limit", HeaderValue::from(max));
            response.headers.insert(
                "x-ratelimit-remaining",
                HeaderValue::from(max.saturating_sub(count)),
            );
            response
        })
    }
}

/// Bodies smaller than this are not worth compressing.
const MIN_COMPRESSED_SIZE: usize = 1024;

/// Bodies at least this large are compressed off the worker threads.
const OFFLOAD_COMPRESSION_SIZE: usize = 64 * 1024;

/// Compress response bodies with gzip when the client accepts it.
///
/// Only text-like bodies (`text/*`, JSON, JavaScript, XML, SVG) of at least
/// 1 KiB are compressed. Streamed responses, already-encoded responses and
/// everything else pass through untouched.
pub async fn compression(req: Request, next: Next) -> Response {
    let accepts_gzip = req.header("accept-encoding").is_some_and(accepts_gzip);
    let mut response = next.run(req).await;

    let compressible = !response.is_streaming()
        && response.body.len() >= MIN_COMPRESSED_SIZE
        && !response.headers.contains_key(header::CONTENT_ENCODING)
        && response
            .headers
            .get(header::CONTENT_TYPE)
            .and_then(|value| value.to_str().ok())
            .is_some_and(is_compressible);
    if !compressible {
        return response;
    }

    // The body differs by `accept-encoding`, so caches must key on it even
    // when this particular response is not compressed.
    response
        .headers
        .append(header::VARY, HeaderValue::from_static("accept-encoding"));
    if !accepts_gzip {
        return response;
    }

    // Compressing a large body takes long enough to hold up other requests
    // on this worker thread, so it runs on the blocking pool instead.
    let body = response.body.clone();
    let compressed = if body.len() >= OFFLOAD_COMPRESSION_SIZE {
        match crate::blocking(move || gzip(&body)).await {
            Ok(compressed) => compressed,
            Err(_) => return response,
        }
    } else {
        gzip(&body)
    };
    match compressed {
        Ok(compressed) if compressed.len() < response.body.len() => {
            response.body = compressed.into();
            response
                .headers
                .insert(header::CONTENT_ENCODING, HeaderValue::from_static("gzip"));
            response.headers.remove(header::CONTENT_LENGTH);
            response
        }
        _ => response,
    }
}

fn gzip(body: &[u8]) -> std::io::Result<Vec<u8>> {
    let mut encoder = flate2::write::GzEncoder::new(
        Vec::with_capacity(body.len() / 2),
        flate2::Compression::fast(),
    );
    encoder.write_all(body)?;
    encoder.finish()
}

/// Whether an `accept-encoding` value allows gzip: what it says about
/// `gzip` itself decides, and `*` only when gzip is not mentioned.
fn accepts_gzip(accept_encoding: &str) -> bool {
    let (mut gzip, mut any) = (None, None);
    for entry in accept_encoding.split(',') {
        let mut parts = entry.split(';');
        let coding = parts.next().unwrap_or("").trim().to_ascii_lowercase();
        let refused = parts.any(|param| {
            let param = param.trim().to_ascii_lowercase();
            param
                .strip_prefix("q=")
                .is_some_and(|q| q.trim().parse::<f32>().is_ok_and(|q| q == 0.0))
        });
        match coding.as_str() {
            "gzip" | "x-gzip" => gzip = Some(!refused),
            "*" => any = Some(!refused),
            _ => {}
        }
    }
    gzip.or(any).unwrap_or(false)
}

fn is_compressible(content_type: &str) -> bool {
    let media_type = content_type
        .split(';')
        .next()
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase();
    media_type.starts_with("text/") && media_type != "text/event-stream"
        || media_type.ends_with("json")
        || media_type.ends_with("xml")
        || matches!(
            media_type.as_str(),
            "application/javascript" | "image/svg+xml"
        )
}

#[cfg(test)]
mod tests {
    use super::{accepts_gzip, is_compressible};

    #[test]
    fn accept_encoding_is_parsed() {
        assert!(accepts_gzip("gzip"));
        assert!(accepts_gzip("br, GZIP;q=0.8"));
        assert!(accepts_gzip("*"));
        assert!(!accepts_gzip("br, deflate"));
        assert!(!accepts_gzip("gzip;q=0"));
        assert!(!accepts_gzip("gzip; q=0.0, br"));
    }

    #[test]
    fn only_text_like_types_are_compressible() {
        for yes in [
            "text/html; charset=utf-8",
            "application/json",
            "application/problem+json",
            "image/svg+xml",
        ] {
            assert!(is_compressible(yes), "{yes}");
        }
        for no in [
            "image/png",
            "application/octet-stream",
            "text/event-stream",
            "application/zip",
        ] {
            assert!(!is_compressible(no), "{no}");
        }
    }
}
