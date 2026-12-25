use std::borrow::Cow;
use std::fmt;

use http::StatusCode;

use crate::response::{IntoResponse, Response};

/// Result alias used across Rest.rs.
pub type Result<T, E = Error> = std::result::Result<T, E>;

type Detail = Box<dyn std::error::Error + Send + Sync + 'static>;

/// The single error type of Rest.rs.
///
/// * `status` + `message` are sent to the client as JSON.
/// * `detail` is only logged, never sent, so internals do not leak.
///
/// Any `std::error::Error` converts into a `500` with `?`. Use the named
/// constructors (`Error::not_found(..)`, `Error::bad_request(..)`, ...) for
/// errors the client should see.
pub struct Error {
    status: StatusCode,
    message: Cow<'static, str>,
    detail: Option<Detail>,
}

macro_rules! constructors {
    ($($(#[$doc:meta])* $name:ident => $status:ident;)*) => {
        $(
            $(#[$doc])*
            pub fn $name(message: impl Into<Cow<'static, str>>) -> Self {
                Self::new(StatusCode::$status, message)
            }
        )*
    };
}

impl Error {
    /// An error with an explicit status and a client-visible message.
    pub fn new(status: StatusCode, message: impl Into<Cow<'static, str>>) -> Self {
        Self {
            status,
            message: message.into(),
            detail: None,
        }
    }

    constructors! {
        /// `400 Bad Request`
        bad_request => BAD_REQUEST;
        /// `401 Unauthorized`
        unauthorized => UNAUTHORIZED;
        /// `403 Forbidden`
        forbidden => FORBIDDEN;
        /// `404 Not Found`
        not_found => NOT_FOUND;
        /// `409 Conflict`
        conflict => CONFLICT;
        /// `422 Unprocessable Entity`
        unprocessable => UNPROCESSABLE_ENTITY;
    }

    /// `500 Internal Server Error`. `detail` is logged, not sent to the client.
    pub fn internal(detail: impl Into<Detail>) -> Self {
        Self {
            status: StatusCode::INTERNAL_SERVER_ERROR,
            message: Cow::Borrowed("Internal Server Error"),
            detail: Some(detail.into()),
        }
    }

    /// Attach a detail that is logged but not sent to the client.
    pub fn with_detail(mut self, detail: impl Into<Detail>) -> Self {
        self.detail = Some(detail.into());
        self
    }

    pub fn status(&self) -> StatusCode {
        self.status
    }

    pub fn message(&self) -> &str {
        &self.message
    }
}

impl fmt::Debug for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} {}", self.status.as_u16(), self.message)?;
        if let Some(detail) = &self.detail {
            write!(f, ": {detail}")?;
        }
        Ok(())
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Debug::fmt(self, f)
    }
}

// `Error` deliberately does not implement `std::error::Error`, which is what
// makes this blanket conversion (and therefore `?` on any error) possible.
impl<E> From<E> for Error
where
    E: std::error::Error + Send + Sync + 'static,
{
    fn from(error: E) -> Self {
        Self::internal(error)
    }
}

impl IntoResponse for Error {
    fn into_response(self) -> Response {
        if self.status.is_server_error() {
            tracing::error!(status = self.status.as_u16(), error = ?self, "request failed");
        }
        let body = serde_json::json!({
            "status": self.status.as_u16(),
            "error": self.status.canonical_reason().unwrap_or("Error"),
            "message": self.message,
        });
        Response::json(&body).with_status(self.status)
    }
}
