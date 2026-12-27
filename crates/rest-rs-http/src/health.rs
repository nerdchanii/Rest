//! Health check responses for load balancers and orchestrators.
//!
//! ```
//! use rest_rs_http::health::Report;
//! use rest_rs_http::{Request, Result};
//!
//! async fn ping_database() -> Result<()> {
//!     Ok(())
//! }
//!
//! /// Readiness: can this instance serve traffic right now?
//! async fn ready(_req: Request) -> Report {
//!     Report::new().check("database", ping_database().await)
//! }
//! ```
//!
//! All checks passing is `200 {"status":"up",...}`; any failure is `503`
//! with `"status":"down"`. Failure reasons are logged, not sent: a health
//! endpoint is usually reachable without authentication.

use http::StatusCode;
use serde_json::{json, Map, Value};

use rest_rs_http_types::{IntoResponse, Response};

/// The outcome of a set of named checks.
#[derive(Debug, Default)]
pub struct Report {
    checks: Map<String, Value>,
    healthy: bool,
}

impl Report {
    /// A report with no checks: healthy. Use it alone for a liveness probe.
    pub fn new() -> Self {
        Self {
            checks: Map::new(),
            healthy: true,
        }
    }

    /// Record one check. `Err` marks the whole report as down.
    pub fn check<T, E: std::fmt::Debug>(mut self, name: &str, outcome: Result<T, E>) -> Self {
        let status = match outcome {
            Ok(_) => "up",
            Err(error) => {
                tracing::warn!(check = name, error = ?error, "health check failed");
                self.healthy = false;
                "down"
            }
        };
        self.checks.insert(name.to_owned(), Value::from(status));
        self
    }

    /// Whether every check passed.
    pub fn is_healthy(&self) -> bool {
        self.healthy
    }
}

impl IntoResponse for Report {
    fn into_response(self) -> Response {
        let (status, label) = if self.healthy {
            (StatusCode::OK, "up")
        } else {
            (StatusCode::SERVICE_UNAVAILABLE, "down")
        };
        Response::json(&json!({ "status": label, "checks": self.checks }))
            .with_status(status)
            .with_header(
                http::header::CACHE_CONTROL,
                http::HeaderValue::from_static("no-store"),
            )
    }
}
