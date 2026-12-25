//! Serving files from disk.
//!
//! ```no_run
//! use rest_rs_http::{files, Router};
//!
//! let app = Router::new()
//!     // GET /assets/css/site.css -> ./public/css/site.css
//!     .get("/assets/{*path}", files::dir("public"))
//!     .build();
//! ```
//!
//! Files are streamed, so a large download does not sit in memory.

use std::path::{Path, PathBuf};

use http::{header, HeaderValue};
use tokio::io::AsyncReadExt;

use crate::error::{Error, Result};
use crate::request::Request;
use crate::response::Response;
use crate::{stream, BoxFuture};

const CHUNK_SIZE: usize = 64 * 1024;

/// A handler that serves files under `root`. Mount it on a route whose last
/// segment is `{*path}`.
///
/// * a directory is answered with its `index.html`
/// * `..` segments, hidden files (names starting with `.`) and symlinks out
///   of `root` are answered with `404`
pub fn dir(
    root: impl Into<PathBuf>,
) -> impl Fn(Request) -> BoxFuture<'static, Result<Response>> + Send + Sync + 'static {
    let root: PathBuf = root.into();
    move |req| {
        let root = root.clone();
        Box::pin(async move {
            let requested: String = req.param("path").unwrap_or_default();
            let path = resolve(&root, &requested).ok_or_else(not_found)?;

            // Symlinks must not lead outside the root.
            let real_root = tokio::fs::canonicalize(&root)
                .await
                .map_err(|_| not_found())?;
            let mut real = tokio::fs::canonicalize(&path)
                .await
                .map_err(|_| not_found())?;
            if !real.starts_with(&real_root) {
                return Err(not_found());
            }
            if tokio::fs::metadata(&real)
                .await
                .map_err(|_| not_found())?
                .is_dir()
            {
                real.push("index.html");
            }
            file(&real).await
        })
    }
}

/// A response that streams the file at `path`, with `content-type` chosen by
/// extension. Answers `404` if it does not exist or is not a file.
///
/// `path` must come from your code, not from the request: use [`dir`] to
/// serve paths chosen by the client.
pub async fn file(path: impl AsRef<Path>) -> Result<Response> {
    let path = path.as_ref();
    let mut file = tokio::fs::File::open(path).await.map_err(|_| not_found())?;
    let metadata = file.metadata().await.map_err(|_| not_found())?;
    if !metadata.is_file() {
        return Err(not_found());
    }

    let (sender, body) = stream::channel(2);
    tokio::spawn(async move {
        let mut buffer = vec![0u8; CHUNK_SIZE];
        loop {
            match file.read(&mut buffer).await {
                Ok(0) => break,
                Ok(read) => {
                    if sender.send(buffer[..read].to_vec()).await.is_err() {
                        break; // the client went away
                    }
                }
                Err(e) => {
                    sender
                        .fail(Error::internal(format!("reading file failed: {e}")))
                        .await;
                    break;
                }
            }
        }
    });

    Ok(Response::stream(body)
        .with_header(
            header::CONTENT_TYPE,
            HeaderValue::from_static(content_type(path)),
        )
        .with_header(header::CONTENT_LENGTH, HeaderValue::from(metadata.len())))
}

fn not_found() -> Error {
    Error::not_found("file not found")
}

/// Join a client-supplied path onto `root`, refusing anything that could
/// leave it or reach a hidden file.
fn resolve(root: &Path, requested: &str) -> Option<PathBuf> {
    let mut path = root.to_path_buf();
    for segment in requested.split('/') {
        if segment.is_empty() {
            continue;
        }
        if segment.starts_with('.') || segment.contains(['\\', ':', '\0']) {
            return None;
        }
        path.push(segment);
    }
    Some(path)
}

fn content_type(path: &Path) -> &'static str {
    let extension = path
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    match extension.as_str() {
        "html" | "htm" => "text/html; charset=utf-8",
        "css" => "text/css; charset=utf-8",
        "js" | "mjs" => "text/javascript; charset=utf-8",
        "json" | "map" => "application/json",
        "txt" => "text/plain; charset=utf-8",
        "csv" => "text/csv; charset=utf-8",
        "xml" => "application/xml",
        "svg" => "image/svg+xml",
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "avif" => "image/avif",
        "ico" => "image/x-icon",
        "woff" => "font/woff",
        "woff2" => "font/woff2",
        "ttf" => "font/ttf",
        "pdf" => "application/pdf",
        "wasm" => "application/wasm",
        "mp4" => "video/mp4",
        "webm" => "video/webm",
        "mp3" => "audio/mpeg",
        "zip" => "application/zip",
        _ => "application/octet-stream",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paths_cannot_leave_the_root() {
        let root = Path::new("public");
        assert_eq!(
            resolve(root, "css/site.css"),
            Some(PathBuf::from("public/css/site.css"))
        );
        assert_eq!(
            resolve(root, "//css//site.css"),
            Some(PathBuf::from("public/css/site.css"))
        );
        assert_eq!(resolve(root, ""), Some(PathBuf::from("public")));
        for bad in [
            "../secret",
            "css/../../secret",
            ".env",
            "css/.hidden",
            "a\\..\\b",
            "c:/windows",
        ] {
            assert_eq!(resolve(root, bad), None, "{bad}");
        }
    }
}
