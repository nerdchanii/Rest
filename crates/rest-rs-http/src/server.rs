use std::convert::Infallible;
use std::future::Future;
use std::sync::Arc;
use std::time::Duration;

use futures_util::StreamExt;
use http_body_util::{Either, Full, StreamBody};
use hyper::body::{Frame, Incoming};
use hyper::service::service_fn;
use hyper_util::rt::{TokioExecutor, TokioIo, TokioTimer};
use hyper_util::server::conn::auto::Builder;
use hyper_util::server::graceful::GracefulShutdown;
use tokio::net::{TcpListener, ToSocketAddrs};
use tokio::sync::Semaphore;

use crate::error::Result;
use crate::request::Request;
use crate::router::App;

/// Bind `addr` and serve `app` with the default [`Server`] settings until
/// the process is asked to stop (Ctrl-C or `SIGTERM`).
pub async fn serve(addr: impl ToSocketAddrs, app: App) -> Result<()> {
    Server::new(app).listen(addr).await
}

/// Serve `app` on an existing listener until `shutdown` completes.
pub async fn serve_with_shutdown(
    listener: TcpListener,
    app: App,
    shutdown: impl Future<Output = ()>,
) -> Result<()> {
    Server::new(app).serve(listener, shutdown).await
}

/// An HTTP/1.1 and HTTP/2 server with production defaults.
///
/// ```no_run
/// use std::time::Duration;
/// use rest_rs_http::{Request, Result, Router, Server};
///
/// # async fn run() -> Result<()> {
/// let app = Router::new().get("/", |_req: Request| async { "ok" }).build()?;
/// Server::new(app)
///     .header_read_timeout(Duration::from_secs(5))
///     .shutdown_grace(Duration::from_secs(20))
///     .listen("0.0.0.0:3000")
///     .await
/// # }
/// ```
pub struct Server {
    app: App,
    header_read_timeout: Duration,
    shutdown_grace: Duration,
    max_connections: Option<usize>,
}

impl Server {
    pub fn new(app: App) -> Self {
        Self {
            app,
            header_read_timeout: Duration::from_secs(10),
            shutdown_grace: Duration::from_secs(30),
            max_connections: None,
        }
    }

    /// How long a client may take to send the request head (default 10s).
    /// Connections that are slower are closed, so idle or malicious clients
    /// cannot hold connections open forever.
    pub fn header_read_timeout(mut self, timeout: Duration) -> Self {
        self.header_read_timeout = timeout;
        self
    }

    /// How long to wait for in-flight requests after shutdown is requested
    /// (default 30s). Requests still running after that are dropped.
    pub fn shutdown_grace(mut self, grace: Duration) -> Self {
        self.shutdown_grace = grace;
        self
    }

    /// The most connections served at once (default: unlimited).
    ///
    /// At the limit the server stops accepting; further clients wait in the
    /// operating system's queue until a connection closes. This bounds memory
    /// and file descriptors under a flood of connections.
    pub fn max_connections(mut self, max: usize) -> Self {
        self.max_connections = Some(max.max(1));
        self
    }

    /// Bind `addr` and serve until Ctrl-C or `SIGTERM`.
    pub async fn listen(self, addr: impl ToSocketAddrs) -> Result<()> {
        let listener = TcpListener::bind(addr).await?;
        tracing::info!(addr = %listener.local_addr()?, "listening");
        self.serve(listener, shutdown_signal()).await
    }

    /// Serve on an existing listener until `shutdown` completes, then stop
    /// accepting connections and let in-flight requests finish.
    pub async fn serve(
        self,
        listener: TcpListener,
        shutdown: impl Future<Output = ()>,
    ) -> Result<()> {
        let mut builder = Builder::new(TokioExecutor::new());
        builder
            .http1()
            .timer(TokioTimer::new())
            .header_read_timeout(self.header_read_timeout);
        builder.http2().timer(TokioTimer::new());

        let graceful = GracefulShutdown::new();
        tokio::pin!(shutdown);

        let slots = self
            .max_connections
            .map(|max| Arc::new(Semaphore::new(max)));

        loop {
            // With a connection limit, wait for a free slot before accepting.
            let slot = match &slots {
                Some(slots) => tokio::select! {
                    slot = slots.clone().acquire_owned() => slot.ok(),
                    _ = &mut shutdown => break,
                },
                None => None,
            };

            let stream = tokio::select! {
                accepted = listener.accept() => match accepted {
                    Ok(accepted) => accepted,
                    Err(e) => {
                        // Usually "too many open files". Back off instead of spinning.
                        tracing::warn!(error = %e, "accept failed");
                        tokio::time::sleep(Duration::from_millis(50)).await;
                        continue;
                    }
                },
                _ = &mut shutdown => break,
            };
            let (stream, remote_addr) = stream;
            let _ = stream.set_nodelay(true);

            let app = self.app.clone();
            let service = service_fn(move |req: hyper::Request<Incoming>| {
                let app = app.clone();
                async move {
                    let response = app
                        .handle(Request::from_hyper(req, app.body_limit, Some(remote_addr)))
                        .await;
                    let body = match response.stream {
                        None => Either::Left(Full::new(response.body)),
                        Some(stream) => Either::Right(StreamBody::new(stream.map(|chunk| {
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

            let connection = builder
                .serve_connection(TokioIo::new(stream), service)
                .into_owned();
            let connection = graceful.watch(connection);
            tokio::spawn(async move {
                if let Err(e) = connection.await {
                    tracing::debug!(error = %e, "connection closed with error");
                }
                drop(slot); // frees the connection slot
            });
        }

        drop(listener);
        tracing::info!("shutting down");
        if tokio::time::timeout(self.shutdown_grace, graceful.shutdown())
            .await
            .is_err()
        {
            tracing::warn!(grace = ?self.shutdown_grace, "shutdown grace period elapsed; dropping open connections");
        }
        Ok(())
    }
}

/// Completes on Ctrl-C, or on `SIGTERM` (what container platforms send).
async fn shutdown_signal() {
    let ctrl_c = async {
        let _ = tokio::signal::ctrl_c().await;
    };

    #[cfg(unix)]
    {
        use tokio::signal::unix::{signal, SignalKind};
        match signal(SignalKind::terminate()) {
            Ok(mut terminate) => {
                tokio::select! {
                    _ = ctrl_c => {}
                    _ = terminate.recv() => {}
                }
            }
            Err(e) => {
                tracing::warn!(error = %e, "cannot listen for SIGTERM");
                ctrl_c.await;
            }
        }
    }

    #[cfg(not(unix))]
    ctrl_c.await;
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
