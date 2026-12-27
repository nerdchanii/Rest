use std::sync::Arc;

use http::{header, HeaderValue};
use rest_rs_http_types::{BoxFuture, Error, IntoResponse, Request, Response};
use rest_rs_router::Next;

/// Answer `503 Service Unavailable` when more than `max` requests are
/// already being handled.
///
/// An async server accepts work without limit, so under overload requests
/// pile up, memory grows and every request gets slower. Refusing the excess
/// early keeps the requests that are admitted fast, and tells clients to
/// back off with `retry-after`.
///
/// Size `max` to what the slowest shared resource can take, e.g. a few times
/// the database pool size. A streamed response counts until its headers are
/// sent, not for as long as the stream stays open.
pub fn concurrency_limit(
    max: usize,
) -> impl Fn(Request, Next) -> BoxFuture<'static, Response> + Send + Sync + 'static {
    let slots = Arc::new(tokio::sync::Semaphore::new(max.max(1)));
    move |req, next| {
        let slots = slots.clone();
        Box::pin(async move {
            let Ok(_slot) = slots.try_acquire() else {
                return Error::unavailable("server is busy")
                    .into_response()
                    .with_header(header::RETRY_AFTER, HeaderValue::from_static("1"));
            };
            next.run(req).await
        })
    }
}
