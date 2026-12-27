use std::convert::Infallible;
use std::net::SocketAddr;
use std::time::Duration;

use futures_util::StreamExt;
use http_body_util::{Either, Full, StreamBody};
use hyper::body::{Frame, Incoming};
use hyper::service::service_fn;
use hyper_util::rt::{TokioExecutor, TokioIo};
use hyper_util::server::conn::auto::Builder;
use hyper_util::server::graceful::Watcher;
use rest_rs_http_types::connection::ConnectionGuard;
use rest_rs_http_types::{BodyStream, Request};
use rest_rs_router::App;
use tokio::io::{AsyncRead, AsyncWrite};

use crate::activity::{Activity, Chunks};
use crate::watched::Watched;
use crate::write_timeout::WriteTimeout;

/// What serving one connection needs to know besides the application.
pub(crate) struct ConnectionContext {
    pub(crate) remote_addr: SocketAddr,
    pub(crate) body_read_timeout: Duration,
    pub(crate) write_timeout: Duration,
    pub(crate) idle_timeout: Duration,
    pub(crate) guard: ConnectionGuard,
}

/// Serve HTTP on one accepted connection until it closes.
pub(crate) async fn serve_connection<IO>(
    stream: IO,
    context: ConnectionContext,
    app: App,
    builder: Builder<TokioExecutor>,
    watcher: Watcher,
) where
    IO: AsyncRead + AsyncWrite + Unpin + Send + 'static,
{
    let ConnectionContext {
        remote_addr,
        body_read_timeout,
        write_timeout,
        idle_timeout,
        guard,
    } = context;
    let stream = WriteTimeout::new(stream, write_timeout);
    let activity = Activity::new();
    let seen = activity.clone();
    let service = service_fn(move |mut req: hyper::Request<Incoming>| {
        let app = app.clone();
        let activity = seen.clone();
        req.extensions_mut().insert(guard.clone());
        async move {
            let in_progress = activity.open();
            let multiplexed = req.version() == http::Version::HTTP_2;
            if !multiplexed {
                activity.seen_http1();
            }
            let request = Request::from_hyper(req, app.body_limit(), Some(remote_addr))
                .with_body_read_timeout(body_read_timeout);
            let mut response = app.handle(request).await;
            if multiplexed && !response.is_streaming() && !response.body.is_empty() {
                // Sent as a stream below, so the length has to be stated.
                response
                    .headers
                    .entry(http::header::CONTENT_LENGTH)
                    .or_insert_with(|| http::HeaderValue::from(response.body.len()));
            }
            let stream: Option<BodyStream> = match response.take_stream() {
                Some(stream) => Some(Box::pin(Watched::new(stream, write_timeout))),
                None if multiplexed && !response.body.is_empty() => {
                    Some(Box::pin(Chunks::new(response.body.clone(), &activity)))
                }
                None => None,
            };
            let body = match stream {
                None => Either::Left(Full::new(response.body)),
                Some(stream) => Either::Right(StreamBody::new(stream.map(move |chunk| {
                    // The connection is not idle while a body is open.
                    let _ = &in_progress;
                    // A failed stream aborts the connection so the client
                    // can tell the body is incomplete.
                    chunk.map(Frame::data).map_err(|e| {
                        tracing::error!(error = ?e, "response stream failed");
                        StreamError
                    })
                }))),
            };
            let mut out = hyper::Response::new(body);
            *out.status_mut() = response.status;
            *out.headers_mut() = response.headers;
            Ok::<_, Infallible>(out)
        }
    });

    // `with_upgrades` lets a handler take over the connection (WebSocket).
    let connection = builder
        .serve_connection_with_upgrades(TokioIo::new(stream), service)
        .into_owned();
    let connection = watcher.watch(connection);
    tokio::pin!(connection);
    let mut check =
        tokio::time::interval((write_timeout.min(idle_timeout) / 4).max(Duration::from_millis(10)));
    check.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    loop {
        tokio::select! {
            closed = &mut connection => {
                if let Err(e) = closed {
                    tracing::debug!(error = %e, "connection closed with error");
                }
                return;
            }
            _ = check.tick() => {
                if let Some(reason) = activity.verdict(write_timeout, idle_timeout) {
                    tracing::debug!(reason, "closing the connection");
                    return;
                }
            }
        }
    }
}

/// Reported to hyper when a response stream yields an error.
#[derive(Debug)]
struct StreamError;

impl std::fmt::Display for StreamError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("response stream failed")
    }
}

impl std::error::Error for StreamError {}
