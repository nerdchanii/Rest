use std::convert::Infallible;
use std::future::Future;

use bytes::Bytes;
use http_body_util::Full;
use hyper::body::Incoming;
use hyper::service::service_fn;
use hyper_util::rt::{TokioExecutor, TokioIo};
use hyper_util::server::conn::auto::Builder;
use hyper_util::server::graceful::GracefulShutdown;
use tokio::net::{TcpListener, ToSocketAddrs};

use crate::error::Result;
use crate::request::Request;
use crate::router::App;

/// Bind `addr` and serve `app` (HTTP/1.1 and HTTP/2) until Ctrl-C, then
/// finish in-flight requests and return.
pub async fn serve(addr: impl ToSocketAddrs, app: App) -> Result<()> {
    let listener = TcpListener::bind(addr).await?;
    tracing::info!(addr = %listener.local_addr()?, "listening");
    serve_with_shutdown(listener, app, async {
        let _ = tokio::signal::ctrl_c().await;
    })
    .await
}

/// Serve `app` on an existing listener until `shutdown` completes.
pub async fn serve_with_shutdown(
    listener: TcpListener,
    app: App,
    shutdown: impl Future<Output = ()>,
) -> Result<()> {
    let builder = Builder::new(TokioExecutor::new());
    let graceful = GracefulShutdown::new();
    tokio::pin!(shutdown);

    loop {
        let stream = tokio::select! {
            accepted = listener.accept() => match accepted {
                Ok((stream, _)) => stream,
                Err(e) => {
                    tracing::warn!(error = %e, "accept failed");
                    continue;
                }
            },
            _ = &mut shutdown => break,
        };
        let _ = stream.set_nodelay(true);

        let app = app.clone();
        let service = service_fn(move |req: hyper::Request<Incoming>| {
            let app = app.clone();
            async move {
                let response = app.handle(Request::from_hyper(req, app.body_limit)).await;
                let mut out = hyper::Response::new(Full::new(response.body));
                *out.status_mut() = response.status;
                *out.headers_mut() = response.headers;
                Ok::<hyper::Response<Full<Bytes>>, Infallible>(out)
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
        });
    }

    graceful.shutdown().await;
    Ok(())
}
