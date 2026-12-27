//! `rest-rs-http` — a small, explicit HTTP library.
//!
//! One way to do each thing:
//!
//! * a handler is `async fn(Request) -> impl IntoResponse`
//! * a middleware is `async fn(Request, Next) -> impl IntoResponse`
//! * failures are returned as [`Error`] with `?`, never panicked
//!
//! ```no_run
//! use rest_rs_http::{serve, Json, Request, Result, Router};
//!
//! async fn hello(req: Request) -> Result<Json<String>> {
//!     let name: String = req.param("name")?;
//!     Ok(Json(format!("hello, {name}")))
//! }
//!
//! #[tokio::main]
//! async fn main() -> Result<()> {
//!     let app = Router::new().get("/hello/{name}", hello).build()?;
//!     serve("127.0.0.1:3000", app).await
//! }
//! ```

#![forbid(unsafe_code)]

mod blocking;
mod cookie;
mod error;
pub mod files;
pub mod health;
pub mod metrics;
pub mod middleware;
pub mod multipart;
mod request;
mod response;
mod router;
mod server;
pub mod sse;
pub mod stream;
#[cfg(feature = "tls")]
pub mod tls;
#[cfg(feature = "tower")]
pub mod tower;
pub mod trace;
#[cfg(feature = "ws")]
pub mod ws;

pub use blocking::{blocking, try_blocking};
pub use cookie::{Cookie, SameSite};
pub use error::{Error, Result};
pub use request::{MatchedRoute, Request};
pub use response::{IntoResponse, Json, Response};
pub use router::{App, Next, Router};
pub use server::{serve, serve_with_shutdown, Server};

pub use bytes::Bytes;
pub use http::{header, HeaderMap, HeaderName, HeaderValue, Method, StatusCode, Uri};

/// A boxed, sendable future.
pub type BoxFuture<'a, T> = std::pin::Pin<Box<dyn std::future::Future<Output = T> + Send + 'a>>;
