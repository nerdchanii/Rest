use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use http::{HeaderName, HeaderValue};
use rest_rs_http_types::{Request, Response};
use rest_rs_router::Next;

/// The id of the current request. Read it with `req.extension::<RequestId>()`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RequestId(pub String);

const X_REQUEST_ID: HeaderName = HeaderName::from_static("x-request-id");

/// Give every request an id: the incoming `x-request-id` header, or a new one.
/// The id is stored as a [`RequestId`] extension and echoed on the response.
/// Add it before [`logger`](crate::logger()) so log lines carry the id.
pub async fn request_id(mut req: Request, next: Next) -> Response {
    static COUNTER: AtomicU64 = AtomicU64::new(0);

    let id = match req.header("x-request-id") {
        Some(id) if !id.is_empty() && id.len() <= 128 => id.to_owned(),
        _ => {
            let nanos = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map_or(0, |d| d.as_nanos() as u64);
            format!(
                "{nanos:016x}{:08x}",
                COUNTER.fetch_add(1, Ordering::Relaxed) as u32
            )
        }
    };
    req.insert(RequestId(id.clone()));
    let response = next.run(req).await;
    match HeaderValue::from_str(&id) {
        Ok(value) => response.with_header(X_REQUEST_ID, value),
        Err(_) => response,
    }
}
