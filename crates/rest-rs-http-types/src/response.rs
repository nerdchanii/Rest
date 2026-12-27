use std::pin::Pin;

use bytes::Bytes;
use futures_util::{Stream, StreamExt};
use http::{header, HeaderMap, HeaderName, HeaderValue, StatusCode};
use serde::de::DeserializeOwned;
use serde::Serialize;

use crate::cookie::Cookie;
use rest_rs_error::{Error, Result};

/// The chunks of a streamed response body.
pub type BodyStream = Pin<Box<dyn Stream<Item = Result<Bytes>> + Send>>;

/// An HTTP response: plain data with public fields.
///
/// A response normally carries its whole body in `body`. A response made
/// with [`Response::stream`] instead sends chunks as they are produced; its
/// `body` is empty.
pub struct Response {
    pub status: StatusCode,
    pub headers: HeaderMap,
    pub body: Bytes,
    stream: Option<BodyStream>,
}

impl std::fmt::Debug for Response {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Response")
            .field("status", &self.status)
            .field("headers", &self.headers)
            .field("body", &self.body)
            .field("streaming", &self.stream.is_some())
            .finish()
    }
}

impl Response {
    /// An empty response with the given status.
    pub fn new(status: StatusCode) -> Self {
        Self {
            status,
            headers: HeaderMap::new(),
            body: Bytes::new(),
            stream: None,
        }
    }

    /// `200 OK` with a `text/plain` body.
    pub fn text(body: impl Into<Bytes>) -> Self {
        Self::new(StatusCode::OK)
            .with_header(
                header::CONTENT_TYPE,
                HeaderValue::from_static("text/plain; charset=utf-8"),
            )
            .with_body(body)
    }

    /// `200 OK` with a JSON body.
    pub fn json<T: Serialize + ?Sized>(value: &T) -> Self {
        match serde_json::to_vec(value) {
            Ok(body) => Self::new(StatusCode::OK)
                .with_header(
                    header::CONTENT_TYPE,
                    HeaderValue::from_static("application/json"),
                )
                .with_body(body),
            Err(e) => Error::internal(e).into_response(),
        }
    }

    /// `200 OK` with a `text/html` body.
    pub fn html(body: impl Into<Bytes>) -> Self {
        Self::new(StatusCode::OK)
            .with_header(
                header::CONTENT_TYPE,
                HeaderValue::from_static("text/html; charset=utf-8"),
            )
            .with_body(body)
    }

    /// `204 No Content`.
    pub fn no_content() -> Self {
        Self::new(StatusCode::NO_CONTENT)
    }

    /// `201 Created` pointing at the new resource, with `body` as JSON.
    pub fn created<T: Serialize + ?Sized>(location: &str, body: &T) -> Self {
        Self::json(body)
            .with_status(StatusCode::CREATED)
            .with_location(location)
    }

    /// `303 See Other`: the client should `GET` `location`. The usual answer
    /// to a form post or a login.
    ///
    /// Never pass a location taken from the request without checking it
    /// against a list of allowed targets (open redirect).
    pub fn redirect(location: &str) -> Self {
        Self::new(StatusCode::SEE_OTHER).with_location(location)
    }

    /// `308 Permanent Redirect`: the resource moved for good; the method and
    /// body are kept.
    pub fn redirect_permanent(location: &str) -> Self {
        Self::new(StatusCode::PERMANENT_REDIRECT).with_location(location)
    }

    /// An invalid location (one with a line break, say) becomes a `500`
    /// instead of a malformed header.
    fn with_location(self, location: &str) -> Self {
        // A header is ASCII: other characters travel percent-encoded, as
        // a browser would have sent them.
        let location: std::borrow::Cow<'_, str> = if location.is_ascii() {
            location.into()
        } else {
            let mut encoded = String::with_capacity(location.len() + 16);
            for byte in location.bytes() {
                if byte.is_ascii() {
                    encoded.push(byte as char);
                } else {
                    encoded.push_str(&format!("%{byte:02X}"));
                }
            }
            encoded.into()
        };
        match HeaderValue::from_str(&location) {
            Ok(value) => self.with_header(header::LOCATION, value),
            Err(_) => Error::internal("invalid redirect location").into_response(),
        }
    }

    /// Add a `set-cookie` header. Call it once per cookie.
    pub fn with_cookie(mut self, cookie: Cookie) -> Self {
        match HeaderValue::from_str(&cookie.encode()) {
            Ok(value) => {
                self.headers.append(header::SET_COOKIE, value);
                self
            }
            Err(_) => Error::internal("cookie could not be encoded").into_response(),
        }
    }

    pub fn with_status(mut self, status: StatusCode) -> Self {
        self.status = status;
        self
    }

    pub fn with_header(mut self, name: HeaderName, value: HeaderValue) -> Self {
        self.headers.insert(name, value);
        self
    }

    /// Set a header from text that is only known at run time. A name or
    /// value that is not valid in HTTP (a line break, say) is an error, a
    /// `500`, rather than a panic:
    ///
    /// ```
    /// # use rest_rs_http::{Response, Result};
    /// fn download(file_name: &str) -> Result<Response> {
    ///     Response::text("...").try_with_header("content-disposition", &format!("attachment; filename=\"{file_name}\""))
    /// }
    /// ```
    pub fn try_with_header(mut self, name: &str, value: &str) -> Result<Self> {
        let name = HeaderName::from_bytes(name.as_bytes())
            .map_err(|_| Error::internal(format!("invalid header name `{name}`")))?;
        let value = HeaderValue::from_str(value)
            .map_err(|_| Error::internal(format!("invalid value for header `{name}`")))?;
        self.headers.insert(name, value);
        Ok(self)
    }

    /// Replace the body. A streamed body is dropped.
    pub fn with_body(mut self, body: impl Into<Bytes>) -> Self {
        self.body = body.into();
        self.stream = None;
        self
    }

    /// `200 OK` whose body is sent chunk by chunk as `stream` yields them.
    ///
    /// The easiest way to get a stream is [`crate::stream::channel`]. An `Err`
    /// item aborts the connection, which is how the client learns the body is
    /// incomplete. Set a `content-type` with [`Response::with_header`].
    pub fn stream(stream: impl Stream<Item = Result<Bytes>> + Send + 'static) -> Self {
        let mut response = Self::new(StatusCode::OK);
        response.stream = Some(Box::pin(stream));
        response
    }

    /// Take the stream out, for code that sends the response or wraps its
    /// body. What is left is a response with an empty body.
    #[doc(hidden)]
    pub fn take_stream(&mut self) -> Option<BodyStream> {
        self.stream.take()
    }

    /// Whether the body is streamed rather than held in `body`.
    pub fn is_streaming(&self) -> bool {
        self.stream.is_some()
    }

    /// The whole body, waiting for a streamed body to end. Handy in tests.
    pub async fn into_bytes(self) -> Result<Bytes> {
        let Some(mut stream) = self.stream else {
            return Ok(self.body);
        };
        let mut collected = Vec::new();
        while let Some(chunk) = stream.next().await {
            collected.extend_from_slice(&chunk?);
        }
        Ok(collected.into())
    }

    /// The body as UTF-8 text (lossy). Handy in tests.
    pub fn body_text(&self) -> String {
        String::from_utf8_lossy(&self.body).into_owned()
    }

    /// The body parsed as JSON. Handy in tests.
    pub fn body_json<T: DeserializeOwned>(&self) -> Result<T> {
        Ok(serde_json::from_slice(&self.body)?)
    }
}

/// Anything a handler or middleware may return.
#[diagnostic::on_unimplemented(
    message = "`{Self}` cannot be returned from a handler",
    note = "return `Json<T>`, `String`, `&'static str`, `StatusCode`, `Response`, `(StatusCode, T)`, `()` or a `Result` of those"
)]
pub trait IntoResponse {
    fn into_response(self) -> Response;
}

impl IntoResponse for Response {
    fn into_response(self) -> Response {
        self
    }
}

impl IntoResponse for Error {
    fn into_response(self) -> Response {
        if self.status().is_server_error() {
            tracing::error!(status = self.status().as_u16(), error = ?self, "request failed");
        }
        let mut body = serde_json::json!({
            "status": self.status().as_u16(),
            "error": self.status().canonical_reason().unwrap_or("Error"),
            "message": self.message(),
        });
        if let Some(details) = self.details() {
            body["details"] = details.clone();
        }
        Response::json(&body).with_status(self.status())
    }
}

impl IntoResponse for StatusCode {
    fn into_response(self) -> Response {
        Response::new(self)
    }
}

/// `204 No Content`
impl IntoResponse for () {
    fn into_response(self) -> Response {
        Response::new(StatusCode::NO_CONTENT)
    }
}

impl IntoResponse for &'static str {
    fn into_response(self) -> Response {
        Response::text(self)
    }
}

impl IntoResponse for String {
    fn into_response(self) -> Response {
        Response::text(self)
    }
}

impl IntoResponse for Bytes {
    fn into_response(self) -> Response {
        Response::new(StatusCode::OK)
            .with_header(
                header::CONTENT_TYPE,
                HeaderValue::from_static("application/octet-stream"),
            )
            .with_body(self)
    }
}

/// Override the status of any response: `(StatusCode::CREATED, Json(todo))`.
impl<T: IntoResponse> IntoResponse for (StatusCode, T) {
    fn into_response(self) -> Response {
        self.1.into_response().with_status(self.0)
    }
}

impl<T: IntoResponse, E: IntoResponse> IntoResponse for Result<T, E> {
    fn into_response(self) -> Response {
        match self {
            Ok(value) => value.into_response(),
            Err(error) => error.into_response(),
        }
    }
}

/// A JSON response body.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Json<T>(pub T);

impl<T: Serialize> IntoResponse for Json<T> {
    fn into_response(self) -> Response {
        Response::json(&self.0)
    }
}
