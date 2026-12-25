//! Ready-made middleware.

use std::time::Instant;

use crate::{Next, Request, Response};

/// Log method, path, status and latency of every request via `tracing`.
pub async fn logger(req: Request, next: Next) -> Response {
    let method = req.method.clone();
    let path = req.path().to_owned();
    let started = Instant::now();
    let response = next.run(req).await;
    tracing::info!(
        %method,
        path,
        status = response.status.as_u16(),
        elapsed_ms = started.elapsed().as_secs_f64() * 1000.0,
        "request"
    );
    response
}
