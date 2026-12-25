//! Ready-made middleware.
//!
//! ```no_run
//! use std::time::Duration;
//! use rest_rs_http::middleware::{compression, cors, logger, request_id, timeout, Cors};
//! use rest_rs_http::Router;
//!
//! let router = Router::new()
//!     .middleware(request_id)
//!     .middleware(logger)
//!     .middleware(cors(Cors::new().allow_origin("https://app.example.com")))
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

/// Answer `503 Service Unavailable` when a request takes longer than `limit`.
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
    pub fn allow_origin(mut self, origin: &str) -> Self {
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

/// Bodies smaller than this are not worth compressing.
const MIN_COMPRESSED_SIZE: usize = 1024;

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

    let mut encoder = flate2::write::GzEncoder::new(
        Vec::with_capacity(response.body.len() / 2),
        flate2::Compression::fast(),
    );
    let compressed = encoder
        .write_all(&response.body)
        .and_then(|()| encoder.finish());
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

/// Whether an `accept-encoding` value allows gzip (`gzip` or `*`, with `q` not 0).
fn accepts_gzip(accept_encoding: &str) -> bool {
    accept_encoding.split(',').any(|entry| {
        let mut parts = entry.split(';');
        let coding = parts.next().unwrap_or("").trim().to_ascii_lowercase();
        let refused = parts.any(|param| {
            let param = param.trim().to_ascii_lowercase();
            param
                .strip_prefix("q=")
                .is_some_and(|q| q.trim().parse::<f32>().is_ok_and(|q| q == 0.0))
        });
        (coding == "gzip" || coding == "*") && !refused
    })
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
