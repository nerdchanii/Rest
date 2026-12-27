use rest_rs_error::{Error, Result};

/// Run blocking or CPU-heavy code without stalling the server.
///
/// Handlers run on a small, fixed set of worker threads (one per CPU core).
/// Code that does not `.await` — a synchronous database driver, `std::fs`,
/// hashing a password, resizing an image — holds its worker for the whole
/// call, and a few such calls at once stop every other request.
/// `blocking` moves the closure to a separate thread pool made for this.
///
/// ```
/// use rest_rs_http::{blocking, Request, Result};
///
/// async fn report(_req: Request) -> Result<String> {
///     let text = blocking(|| std::fs::read_to_string("report.txt")).await??;
///     Ok(text)
/// }
/// ```
///
/// The outer `Result` is an error only if the closure panicked; the panic
/// becomes a `500` instead of taking the request task down.
pub async fn blocking<T, F>(work: F) -> Result<T>
where
    F: FnOnce() -> T + Send + 'static,
    T: Send + 'static,
{
    tokio::task::spawn_blocking(work)
        .await
        .map_err(|e| Error::internal(format!("blocking task failed: {e}")))
}

/// [`blocking`] for work that can itself fail: one `?` instead of two.
///
/// ```
/// use rest_rs_http::{try_blocking, Request, Result};
///
/// async fn report(_req: Request) -> Result<String> {
///     Ok(try_blocking(|| std::fs::read_to_string("report.txt")).await?)
/// }
/// ```
pub async fn try_blocking<T, E, F>(work: F) -> Result<T>
where
    F: FnOnce() -> std::result::Result<T, E> + Send + 'static,
    T: Send + 'static,
    E: Into<Error> + Send + 'static,
{
    blocking(work).await?.map_err(Into::into)
}
