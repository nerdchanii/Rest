use rest_rs_http_types::{Request, Response};
use rest_rs_router::Next;
use rest_rs_trace::TraceContext;

/// Join the trace the caller started (the `traceparent` header), or start
/// one. The context is available to the handler as
/// [`trace::current()`](rest_rs_trace::current) and as a
/// [`TraceContext`](rest_rs_trace::TraceContext) extension, and every log
/// line written while the request is handled carries its `trace_id`.
///
/// Add it before [`logger`](crate::logger()). See [`rest_rs_trace`].
pub async fn trace_context(mut req: Request, next: Next) -> Response {
    use tracing::Instrument;

    let context = req
        .header("traceparent")
        .and_then(TraceContext::parse)
        .map_or_else(TraceContext::new_root, |parent| parent.child());
    req.insert(context);
    let span = tracing::info_span!(
        "request",
        trace_id = %context.trace_id(),
        span_id = %context.span_id()
    );
    rest_rs_trace::scope(context, next.run(req))
        .instrument(span)
        .await
}
