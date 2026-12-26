use std::convert::Infallible;
use std::future::Future;
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use futures_util::StreamExt;
use http_body_util::{Either, Full, StreamBody};
use hyper::body::{Frame, Incoming};
use hyper::service::service_fn;
use hyper_util::rt::{TokioExecutor, TokioIo, TokioTimer};
use hyper_util::server::conn::auto::Builder;
use hyper_util::server::graceful::{GracefulShutdown, Watcher};
use tokio::io::{AsyncRead, AsyncWrite};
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
    body_read_timeout: Duration,
    write_timeout: Duration,
    max_connections: Option<usize>,
    #[cfg(feature = "tls")]
    tls: Option<crate::tls::TlsConfig>,
}

/// A response stream that is given up on when nobody takes its chunks.
///
/// [`WriteTimeout`] sees a full socket. HTTP/2 can stall one stream with
/// its own flow control while the socket stays writable, so each stream
/// is watched as well: once a chunk has been handed over, the next one
/// must be asked for within `timeout`. Time spent waiting for the
/// producer (an idle event stream) does not count.
struct Watched {
    shared: Arc<std::sync::Mutex<WatchedState>>,
    watchdog: tokio::task::JoinHandle<()>,
}

struct WatchedState {
    stream: Option<crate::response::BodyStream>,
    /// When the last chunk was handed over, until the next one is asked for.
    handed_over: Option<tokio::time::Instant>,
}

impl Watched {
    fn new(stream: crate::response::BodyStream, timeout: Duration) -> Self {
        let shared = Arc::new(std::sync::Mutex::new(WatchedState {
            stream: Some(stream),
            handed_over: None,
        }));
        let state = Arc::downgrade(&shared);
        let watchdog = tokio::spawn(async move {
            let tick = (timeout / 4).max(Duration::from_millis(10));
            loop {
                tokio::time::sleep(tick).await;
                let Some(state) = state.upgrade() else { return };
                let mut state = state
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner());
                if state.stream.is_none() {
                    return;
                }
                if state.handed_over.is_some_and(|at| at.elapsed() >= timeout) {
                    tracing::debug!(
                        "the client stopped reading a response stream; giving up on it"
                    );
                    // Dropping the stream tells its producer to stop.
                    state.stream = None;
                    return;
                }
            }
        });
        Self { shared, watchdog }
    }
}

impl Drop for Watched {
    fn drop(&mut self) {
        self.watchdog.abort();
    }
}

impl futures_util::Stream for Watched {
    type Item = crate::Result<bytes::Bytes>;

    fn poll_next(
        self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<Option<Self::Item>> {
        use std::task::Poll;
        let mut state = self
            .shared
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        state.handed_over = None;
        let Some(stream) = state.stream.as_mut() else {
            return Poll::Ready(Some(Err(crate::Error::unavailable(
                "the client stopped reading",
            ))));
        };
        let next = stream.as_mut().poll_next(cx);
        match &next {
            Poll::Ready(Some(Ok(_))) => state.handed_over = Some(tokio::time::Instant::now()),
            Poll::Ready(_) => state.stream = None,
            Poll::Pending => {}
        }
        next
    }
}

/// Closes a connection whose peer stops accepting data: a write that
/// makes no progress for `timeout` fails.
struct WriteTimeout<IO> {
    io: IO,
    timeout: Duration,
    stalled: Option<std::pin::Pin<Box<tokio::time::Sleep>>>,
}

impl<IO> WriteTimeout<IO> {
    fn new(io: IO, timeout: Duration) -> Self {
        Self {
            io,
            timeout,
            stalled: None,
        }
    }

    /// Track one write attempt: pending starts (or continues) the clock,
    /// progress stops it.
    fn watch<T>(
        &mut self,
        cx: &mut std::task::Context<'_>,
        attempt: std::task::Poll<std::io::Result<T>>,
    ) -> std::task::Poll<std::io::Result<T>> {
        use std::task::Poll;
        if attempt.is_ready() {
            self.stalled = None;
            return attempt;
        }
        let timeout = self.timeout;
        let stalled = self
            .stalled
            .get_or_insert_with(|| Box::pin(tokio::time::sleep(timeout)));
        match stalled.as_mut().poll(cx) {
            Poll::Ready(()) => Poll::Ready(Err(std::io::Error::new(
                std::io::ErrorKind::TimedOut,
                "the client stopped reading",
            ))),
            Poll::Pending => Poll::Pending,
        }
    }
}

impl<IO: AsyncRead + Unpin> AsyncRead for WriteTimeout<IO> {
    fn poll_read(
        mut self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
        buf: &mut tokio::io::ReadBuf<'_>,
    ) -> std::task::Poll<std::io::Result<()>> {
        std::pin::Pin::new(&mut self.io).poll_read(cx, buf)
    }
}

impl<IO: AsyncWrite + Unpin> AsyncWrite for WriteTimeout<IO> {
    fn poll_write(
        mut self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
        buf: &[u8],
    ) -> std::task::Poll<std::io::Result<usize>> {
        let attempt = std::pin::Pin::new(&mut self.io).poll_write(cx, buf);
        self.watch(cx, attempt)
    }

    fn poll_write_vectored(
        mut self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
        bufs: &[std::io::IoSlice<'_>],
    ) -> std::task::Poll<std::io::Result<usize>> {
        let attempt = std::pin::Pin::new(&mut self.io).poll_write_vectored(cx, bufs);
        self.watch(cx, attempt)
    }

    fn is_write_vectored(&self) -> bool {
        self.io.is_write_vectored()
    }

    fn poll_flush(
        mut self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<std::io::Result<()>> {
        let attempt = std::pin::Pin::new(&mut self.io).poll_flush(cx);
        self.watch(cx, attempt)
    }

    fn poll_shutdown(
        mut self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<std::io::Result<()>> {
        std::pin::Pin::new(&mut self.io).poll_shutdown(cx)
    }
}

/// What a request knows about its connection: handed to code that takes the
/// connection over (WebSocket) so it keeps counting against
/// `max_connections` and hears about shutdown.
#[derive(Clone)]
// The slot is held, never read: dropping the last clone frees it.
#[allow(dead_code)]
pub(crate) struct ConnectionGuard {
    pub(crate) slot: Option<Arc<tokio::sync::OwnedSemaphorePermit>>,
    pub(crate) shutdown: tokio::sync::watch::Receiver<bool>,
    /// The connection is encrypted by this server.
    pub(crate) secure: bool,
}

/// An HTTP/2 connection that does not answer a ping within this time is
/// closed, so silent peers cannot hold connections forever.
const HTTP2_KEEP_ALIVE: Duration = Duration::from_secs(20);

impl Server {
    pub fn new(app: App) -> Self {
        Self {
            app,
            header_read_timeout: Duration::from_secs(10),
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
            .keep_alive_timeout(HTTP2_KEEP_ALIVE);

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
            let context = ConnectionContext {
                remote_addr,
                body_read_timeout: self.body_read_timeout,
                write_timeout: self.write_timeout,
                guard: ConnectionGuard {
                    slot,
                    shutdown: shutdown_watch.clone(),
                    secure: false,
                },
            };
            #[cfg(feature = "tls")]
            let context = {
                let mut context = context;
                context.guard.secure = self.tls.is_some();
                context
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

struct ConnectionContext {
    remote_addr: SocketAddr,
    body_read_timeout: Duration,
    write_timeout: Duration,
    guard: ConnectionGuard,
}

/// Serve HTTP on one accepted connection until it closes.
async fn serve_connection<IO>(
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
        guard,
    } = context;
    let stream = WriteTimeout::new(stream, write_timeout);
    let service = service_fn(move |mut req: hyper::Request<Incoming>| {
        let app = app.clone();
        req.extensions_mut().insert(guard.clone());
        async move {
            let request = Request::from_hyper(req, app.body_limit, Some(remote_addr))
                .with_body_read_timeout(body_read_timeout);
            let response = app.handle(request).await;
            let body = match response.stream {
                None => Either::Left(Full::new(response.body)),
                Some(stream) => Either::Right(StreamBody::new(
                    Watched::new(stream, write_timeout).map(|chunk| {
                        // A failed stream aborts the connection so the client
                        // can tell the body is incomplete.
                        chunk.map(Frame::data).map_err(|e| {
                            tracing::error!(error = ?e, "response stream failed");
                            StreamError
                        })
                    }),
                )),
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
    if let Err(e) = watcher.watch(connection).await {
        tracing::debug!(error = %e, "connection closed with error");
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
