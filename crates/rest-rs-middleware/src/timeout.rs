use std::time::Duration;

use rest_rs_http_types::{BoxFuture, Error, IntoResponse, Request, Response};
use rest_rs_router::Next;

/// Answer `503 Service Unavailable` when a request takes longer than `limit`
/// to produce its response.
///
/// The clock stops when the handler returns: the body of a streamed
/// response (a download, an event stream) may take as long as it needs. A
/// client that stops reading is cut off by `Server::write_timeout`.
pub fn timeout(
    limit: Duration,
) -> impl Fn(Request, Next) -> BoxFuture<'static, Response> + Send + Sync + 'static {
    move |req, next| {
        Box::pin(async move {
            match tokio::time::timeout(limit, next.run(req)).await {
                Ok(response) => response,
                Err(_) => Error::unavailable("request timed out").into_response(),
            }
        })
    }
}
