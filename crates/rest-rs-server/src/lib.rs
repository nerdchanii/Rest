//! The server: accepts connections, speaks HTTP/1.1 and HTTP/2 on them, and
//! hands each request to an [`App`].
//!
//! | module | what it guards against |
//! |---|---|
//! | `connection` | serves one connection from accept to close |
//! | `activity` | a connection that does nothing |
//! | `watched` | a response stream nobody reads |
//! | `write_timeout` | a socket that takes no data |
//! | `signal` | being stopped without finishing requests |

#![forbid(unsafe_code)]

mod activity;
mod connection;
mod signal;
#[cfg(feature = "tls")]
pub mod tls;
mod watched;
mod write_timeout;

use std::future::Future;
use std::sync::Arc;
use std::time::Duration;

use hyper_util::rt::{TokioExecutor, TokioTimer};
use hyper_util::server::conn::auto::Builder;
use hyper_util::server::graceful::GracefulShutdown;
use rest_rs_error::Result;
use rest_rs_http_types::connection::ConnectionGuard;
use rest_rs_router::App;
use tokio::net::{TcpListener, ToSocketAddrs};
use tokio::sync::Semaphore;

use crate::connection::{serve_connection, ConnectionContext};
use crate::signal::shutdown_signal;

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
    body_read_timeout: Duration,
    write_timeout: Duration,
    idle_timeout: Duration,
    max_connections: Option<usize>,
    #[cfg(feature = "tls")]
    tls: Option<crate::tls::TlsConfig>,
}

/// An HTTP/2 connection that does not answer a ping within this time is
/// closed, so silent peers cannot hold connections forever.
const HTTP2_KEEP_ALIVE: Duration = Duration::from_secs(20);

/// How many requests one HTTP/2 connection may have in progress at once.
const HTTP2_MAX_STREAMS: u32 = 200;
/// How much response data may wait in memory for each HTTP/2 stream.
const HTTP2_SEND_BUFFER: usize = 256 * 1024;

impl Server {
    pub fn new(app: App) -> Self {
        Self {
            app,
            header_read_timeout: Duration::from_secs(10),
            idle_timeout: Duration::from_secs(60),
            shutdown_grace: Duration::from_secs(30),
            body_read_timeout: Duration::from_secs(30),
            write_timeout: Duration::from_secs(60),
            max_connections: None,
            #[cfg(feature = "tls")]
            tls: None,
        }
    }

    /// How long a client may take to send the request head (default 10s).
    /// Connections that are slower are closed, so idle or malicious clients
    /// cannot hold connections open forever.
    pub fn header_read_timeout(mut self, timeout: Duration) -> Self {
        self.header_read_timeout = timeout;
        self
    }

    /// How long a client may pause while sending a request body (default
    /// 30s). The clock restarts with every chunk received, so slow but
    /// steady uploads are fine; a stalled one is answered with `408`.
    pub fn body_read_timeout(mut self, timeout: Duration) -> Self {
        self.body_read_timeout = timeout;
        self
    }

    /// How long a client may go without accepting any response data
    /// (default 60s) before the connection is closed. This bounds
    /// downloads and streams to clients that stop reading; a stream with
    /// nothing to send is not affected.
    ///
    /// It also applies to each HTTP/2 stream on its own: a stream whose
    /// chunks are not taken for this long is ended, even while other
    /// streams on the connection keep going.
    pub fn write_timeout(mut self, timeout: Duration) -> Self {
        self.write_timeout = timeout;
        self
    }

    /// How long a connection may stay open with no request in progress
    /// (default 60s). This is what closes an HTTP/2 connection that asks
    /// for nothing; an HTTP/1 connection between requests is closed
    /// sooner, by [`Server::header_read_timeout`]. Open streams and
    /// WebSockets are not idle.
    pub fn idle_timeout(mut self, timeout: Duration) -> Self {
        self.idle_timeout = timeout;
        self
    }

    /// How long to wait for in-flight requests after shutdown is requested
    /// (default 30s). Requests still running after that are aborted.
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

    /// Serve HTTPS with this certificate. Without it the server speaks
    /// plain HTTP, which is right behind a TLS-terminating proxy.
    #[cfg(feature = "tls")]
    pub fn tls(mut self, config: crate::tls::TlsConfig) -> Self {
        self.tls = Some(config);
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
        builder
            .http2()
            .timer(TokioTimer::new())
            .keep_alive_interval(Some(HTTP2_KEEP_ALIVE))
            .keep_alive_timeout(HTTP2_KEEP_ALIVE)
            // Stated, so that a change of the library's defaults cannot
            // raise what one connection may hold.
            .max_concurrent_streams(HTTP2_MAX_STREAMS)
            .max_send_buf_size(HTTP2_SEND_BUFFER);

        let graceful = GracefulShutdown::new();
        let (shutdown_notice, shutdown_watch) = tokio::sync::watch::channel(false);
        let mut connections = tokio::task::JoinSet::new();
        tokio::pin!(shutdown);

        let slots = self
            .max_connections
            .map(|max| Arc::new(Semaphore::new(max)));

        loop {
            // With a connection limit, wait for a free slot before accepting.
            let slot = match &slots {
                Some(slots) => tokio::select! {
                    slot = slots.clone().acquire_owned() => slot.ok().map(Arc::new),
                    _ = &mut shutdown => break,
                },
                None => None,
            };
            // Forget connections that have finished.
            while connections.try_join_next().is_some() {}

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
            let builder = builder.clone();
            let watcher = graceful.watcher();
            #[cfg(feature = "tls")]
            let secure = self.tls.is_some();
            #[cfg(not(feature = "tls"))]
            let secure = false;
            let context = ConnectionContext {
                remote_addr,
                body_read_timeout: self.body_read_timeout,
                write_timeout: self.write_timeout,
                idle_timeout: self.idle_timeout,
                guard: ConnectionGuard::new(slot, shutdown_watch.clone(), secure),
            };
            #[cfg(feature = "tls")]
            let tls = self.tls.clone();
            #[cfg(feature = "tls")]
            let handshake_timeout = self.header_read_timeout;
            connections.spawn(async move {
                #[cfg(feature = "tls")]
                if let Some(tls) = tls {
                    // A client that never finishes the handshake must not hold the slot.
                    match tokio::time::timeout(handshake_timeout, tls.acceptor.accept(stream)).await
                    {
                        Ok(Ok(stream)) => {
                            serve_connection(stream, context, app, builder, watcher).await
                        }
                        Ok(Err(e)) => tracing::debug!(error = %e, "TLS handshake failed"),
                        Err(_) => tracing::debug!("TLS handshake timed out"),
                    }
                    return;
                }
                // The connection slot is freed when `context` is dropped.
                serve_connection(stream, context, app, builder, watcher).await;
            });
        }

        drop(listener);
        tracing::info!("shutting down");
        // Connections that were taken over (WebSockets) close themselves.
        shutdown_notice.send_replace(true);
        if tokio::time::timeout(self.shutdown_grace, graceful.shutdown())
            .await
            .is_err()
        {
            tracing::warn!(grace = ?self.shutdown_grace, "shutdown grace period elapsed; aborting open connections");
        }
        // Whatever is still running stops here, so nothing outlives the
        // server and uses resources the caller is about to release.
        connections.shutdown().await;
        Ok(())
    }
}
