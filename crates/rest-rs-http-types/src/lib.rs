//! The HTTP vocabulary of Rest.rs: what a request and a response are.
//!
//! Handlers, middleware, the router and the server all speak in these
//! types. This crate does not route and does not listen; applications use it
//! through `rest-rs-http` or `rest-rs`.

#![forbid(unsafe_code)]

mod blocking;
#[doc(hidden)]
pub mod connection;
mod cookie;
pub mod multipart;
mod request;
mod response;
pub mod stream;

pub use blocking::{blocking, try_blocking};
pub use cookie::{Cookie, SameSite};
#[doc(hidden)]
pub use request::{BodyFailed, Carried, RequestBody, DEFAULT_BODY_LIMIT};
pub use request::{MatchedRoute, Request};
#[doc(hidden)]
pub use response::BodyStream;
pub use response::{IntoResponse, Json, Response};
pub use rest_rs_error::{Error, Result};

pub use bytes::Bytes;
pub use http::{header, HeaderMap, HeaderName, HeaderValue, Method, StatusCode, Uri};

/// A boxed, sendable future.
pub type BoxFuture<'a, T> = std::pin::Pin<Box<dyn std::future::Future<Output = T> + Send + 'a>>;
