use std::sync::Arc;
use std::time::Duration;

use http::{header, HeaderValue, Method, StatusCode};
use rest_rs_http_types::{BoxFuture, Request, Response};
use rest_rs_router::Next;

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
