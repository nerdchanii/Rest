use std::time::Instant;

use rest_rs_http_types::{Request, Response};
use rest_rs_router::Next;

use crate::RequestId;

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
