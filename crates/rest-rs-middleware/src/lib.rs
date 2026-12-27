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
//!
//! Each one lives in a module of its own and does one thing.

#![forbid(unsafe_code)]

mod compression;
mod concurrency_limit;
mod cors;
mod logger;
mod rate_limit;
mod request_id;
mod security_headers;
mod timeout;
mod trace_context;

pub use compression::compression;
pub use concurrency_limit::concurrency_limit;
pub use cors::{cors, Cors};
pub use logger::logger;
pub use rate_limit::{rate_limit, RateLimit};
pub use request_id::{request_id, RequestId};
pub use security_headers::security_headers;
pub use timeout::timeout;
pub use trace_context::trace_context;
