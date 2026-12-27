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
//!
//! This crate is where the parts come together. Each part is a crate with one
//! job, re-exported here:
//!
//! | here | crate |
//! |---|---|
//! | [`Error`], [`Result`] | `rest-rs-error` |
//! | [`Request`], [`Response`], [`Cookie`], [`multipart`], [`stream`], [`blocking`](blocking()) | `rest-rs-http-types` |
//! | [`Router`], [`App`], [`Next`] | `rest-rs-router` |
//! | [`Server`], [`serve`], `tls` | `rest-rs-server` |
//! | [`middleware`] | `rest-rs-middleware` |
//! | [`trace`] | `rest-rs-trace` |
//! | [`metrics`] | `rest-rs-metrics` |
//! | [`files`] | `rest-rs-files` |
//! | [`sse`] | `rest-rs-sse` |
//! | `ws` | `rest-rs-ws` |
//! | `tower` | `rest-rs-tower` |

#![forbid(unsafe_code)]

pub mod health;

pub use rest_rs_error::{Error, Result};
pub use rest_rs_files as files;
pub use rest_rs_http_types::{
    blocking, header, multipart, stream, try_blocking, BoxFuture, Bytes, Cookie, HeaderMap,
    HeaderName, HeaderValue, IntoResponse, Json, MatchedRoute, Method, Request, Response, SameSite,
    StatusCode, Uri,
};
pub use rest_rs_metrics as metrics;
pub use rest_rs_middleware as middleware;
pub use rest_rs_router::{App, Next, Router};
#[cfg(feature = "tls")]
pub use rest_rs_server::tls;
pub use rest_rs_server::{serve, serve_with_shutdown, Server};
pub use rest_rs_sse as sse;
#[cfg(feature = "tower")]
pub use rest_rs_tower as tower;
pub use rest_rs_trace as trace;
#[cfg(feature = "ws")]
pub use rest_rs_ws as ws;
