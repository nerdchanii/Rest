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

#![forbid(unsafe_code)]

use std::io::SeekFrom;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use http::{header, HeaderValue, StatusCode};
use tokio::io::{AsyncReadExt, AsyncSeekExt};

use rest_rs_error::{Error, Result};
use rest_rs_http_types::Request;
use rest_rs_http_types::Response;
use rest_rs_http_types::{stream, BoxFuture};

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
            let real_root = tokio::fs::canonicalize(&root).await.map_err(unreadable)?;
            let mut real = tokio::fs::canonicalize(&path).await.map_err(unreadable)?;
            // A link inside the root may point at a hidden file in it.
            if !real.starts_with(&real_root) || is_hidden(&real, &real_root) {
                return Err(not_found());
            }
            if tokio::fs::metadata(&real)
                .await
                .map_err(unreadable)?
                .is_dir()
            {
                real.push("index.html");
                // The index itself may be a symlink: check it like any other file.
                real = tokio::fs::canonicalize(&real).await.map_err(unreadable)?;
                if !real.starts_with(&real_root) || is_hidden(&real, &real_root) {
                    return Err(not_found());
                }
            }
            send(&req, &real).await
        })
    }
}

/// A response that streams the whole file at `path`, with `content-type`
/// chosen by extension. Answers `404` if it does not exist or is not a file.
///
/// `path` must come from your code, not from the request: use [`dir`] to
/// serve paths chosen by the client. Prefer [`send`] when you have the
/// request at hand: it adds caching and range support.
pub async fn file(path: impl AsRef<Path>) -> Result<Response> {
    respond(None, path.as_ref()).await
}

/// Like [`file()`], but honours the request's caching and range headers:
///
/// * `if-none-match` / `if-modified-since` → `304 Not Modified` when the
///   client's copy is current
/// * `range: bytes=a-b` → `206 Partial Content` (video seeking, resumed
///   downloads); an unsatisfiable range is a `416`
pub async fn send(req: &Request, path: impl AsRef<Path>) -> Result<Response> {
    respond(Some(req), path.as_ref()).await
}

async fn respond(req: Option<&Request>, path: &Path) -> Result<Response> {
    let mut file = tokio::fs::File::open(path).await.map_err(unreadable)?;
    let metadata = file.metadata().await.map_err(unreadable)?;
    if !metadata.is_file() {
        return Err(not_found());
    }
    let size = metadata.len();
    let modified = metadata.modified().ok();

    // A weak validator: the same size and modification time means the same file.
    let etag = modified
        .and_then(|time| time.duration_since(SystemTime::UNIX_EPOCH).ok())
        .map(|since_epoch| format!("W/\"{size:x}-{:x}\"", since_epoch.as_nanos()));
    let with_validators = |mut response: Response| {
        if let Some(value) = etag
            .as_deref()
            .and_then(|etag| HeaderValue::from_str(etag).ok())
        {
            response.headers.insert(header::ETAG, value);
        }
        if let Some(value) =
            modified.and_then(|time| HeaderValue::from_str(&httpdate::fmt_http_date(time)).ok())
        {
            response.headers.insert(header::LAST_MODIFIED, value);
        }
        response
            .headers
            .insert(header::ACCEPT_RANGES, HeaderValue::from_static("bytes"));
        response
    };

    let header_of = |name: &str| req.and_then(|req| req.header(name));
    let not_modified = match (header_of("if-none-match"), etag.as_deref()) {
        // `if-none-match` wins over `if-modified-since` when both are sent.
        (Some(client), Some(etag)) => client.split(',').any(|candidate| {
            let candidate = candidate.trim();
            candidate == "*" || candidate.trim_start_matches("W/") == etag.trim_start_matches("W/")
        }),
        _ => match (
            header_of("if-modified-since").and_then(|v| httpdate::parse_http_date(v).ok()),
            modified,
        ) {
            // HTTP dates have whole seconds; compare at that precision.
            (Some(since), Some(modified)) => seconds(modified) <= seconds(since),
            _ => false,
        },
    };
    if not_modified {
        return Ok(with_validators(Response::new(StatusCode::NOT_MODIFIED)));
    }

    // `if-range` asks for the part only if the file is still the one the
    // client has the rest of; otherwise it must get the whole new file.
    let range_applies = match header_of("if-range") {
        None => true,
        Some(validator) => match (&etag, modified) {
            (Some(etag), _) if validator.starts_with('"') => validator == etag.as_str(),
            (_, Some(modified)) => httpdate::parse_http_date(validator)
                .is_ok_and(|date| seconds(date) == seconds(modified)),
            _ => false,
        },
    };
    let range = header_of("range").filter(|_| range_applies);
    let (start, length, partial) = match range.map(|range| parse_range(range, size)) {
        None | Some(Range::Ignored) => (0, size, false),
        Some(Range::Satisfiable { start, end }) => (start, end - start + 1, true),
        Some(Range::Unsatisfiable) => {
            let total = HeaderValue::from_str(&format!("bytes */{size}"))
                .expect("digits are a valid header value");
            return Ok(Response::new(StatusCode::RANGE_NOT_SATISFIABLE)
                .with_header(header::CONTENT_RANGE, total));
        }
    };
    if start > 0 {
        file.seek(SeekFrom::Start(start))
            .await
            .map_err(|e| Error::internal(format!("seeking in file failed: {e}")))?;
    }

    let (sender, body) = stream::channel(2);
    tokio::spawn(async move {
        let mut remaining = length;
        let mut buffer = vec![0u8; CHUNK_SIZE];
        while remaining > 0 {
            let want = buffer
                .len()
                .min(usize::try_from(remaining).unwrap_or(usize::MAX));
            match file.read(&mut buffer[..want]).await {
                // The file shrank while it was being sent: the body is incomplete.
                Ok(0) => {
                    sender.fail(Error::internal("file ended early")).await;
                    return;
                }
                Ok(read) => {
                    remaining -= read as u64;
                    if sender.send(buffer[..read].to_vec()).await.is_err() {
                        return; // the client went away
                    }
                }
                Err(e) => {
                    sender
                        .fail(Error::internal(format!("reading file failed: {e}")))
                        .await;
                    return;
                }
            }
        }
    });

    let mut response = with_validators(
        Response::stream(body)
            .with_header(
                header::CONTENT_TYPE,
                HeaderValue::from_static(content_type(path)),
            )
            .with_header(header::CONTENT_LENGTH, HeaderValue::from(length)),
    );
    if partial {
        let range = format!("bytes {start}-{}/{size}", start + length - 1);
        response.status = StatusCode::PARTIAL_CONTENT;
        response.headers.insert(
            header::CONTENT_RANGE,
            HeaderValue::from_str(&range).expect("digits are a valid header value"),
        );
    }
    Ok(response)
}

fn seconds(time: SystemTime) -> u64 {
    time.duration_since(SystemTime::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

#[derive(Debug, PartialEq)]
enum Range {
    /// Inclusive byte positions.
    Satisfiable {
        start: u64,
        end: u64,
    },
    Unsatisfiable,
    /// Not a single byte range: answer with the whole file, as the spec allows.
    Ignored,
}

fn parse_range(header: &str, size: u64) -> Range {
    let Some(spec) = header.trim().strip_prefix("bytes=") else {
        return Range::Ignored;
    };
    if spec.contains(',') {
        return Range::Ignored;
    }
    let Some((first, last)) = spec.split_once('-') else {
        return Range::Ignored;
    };
    let (first, last) = (first.trim(), last.trim());
    let range = if first.is_empty() {
        // `-n`: the last n bytes.
        match last.parse::<u64>() {
            Ok(0) | Err(_) => {
                return if last.parse::<u64>().is_ok() {
                    Range::Unsatisfiable
                } else {
                    Range::Ignored
                }
            }
            Ok(suffix) if size == 0 => {
                return if suffix > 0 {
                    Range::Unsatisfiable
                } else {
                    Range::Ignored
                }
            }
            Ok(suffix) => (size.saturating_sub(suffix), size - 1),
        }
    } else {
        let Ok(start) = first.parse::<u64>() else {
            return Range::Ignored;
        };
        let end = if last.is_empty() {
            size.saturating_sub(1)
        } else {
            match last.parse::<u64>() {
                Ok(end) => end.min(size.saturating_sub(1)),
                Err(_) => return Range::Ignored,
            }
        };
        (start, end)
    };
    if range.0 >= size || range.0 > range.1 {
        Range::Unsatisfiable
    } else {
        Range::Satisfiable {
            start: range.0,
            end: range.1,
        }
    }
}

fn not_found() -> Error {
    Error::not_found("file not found")
}

/// A file that is not there (or not ours to read) is a `404`. Anything
/// else is the server's trouble, such as running out of file descriptors:
/// saying "not found" then would be wrong, and caches would remember it.
fn unreadable(error: std::io::Error) -> Error {
    use std::io::ErrorKind;
    match error.kind() {
        ErrorKind::NotFound
        | ErrorKind::PermissionDenied
        | ErrorKind::NotADirectory
        | ErrorKind::IsADirectory
        | ErrorKind::InvalidInput => not_found(),
        // A name too long for the file system (`InvalidFilename` in newer Rust).
        _ if error.raw_os_error() == Some(36) => not_found(),
        _ => Error::unavailable("the file cannot be read right now").with_detail(error.to_string()),
    }
}

/// Whether a path inside the root passes through a hidden file or folder.
fn is_hidden(real: &Path, real_root: &Path) -> bool {
    real.strip_prefix(real_root).is_ok_and(|inside| {
        inside
            .components()
            .any(|part| part.as_os_str().to_string_lossy().starts_with('.'))
    })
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
    fn ranges_are_parsed() {
        let ok = |start, end| Range::Satisfiable { start, end };
        assert_eq!(parse_range("bytes=0-99", 1000), ok(0, 99));
        assert_eq!(parse_range("bytes=500-", 1000), ok(500, 999));
        assert_eq!(parse_range("bytes=-100", 1000), ok(900, 999));
        assert_eq!(parse_range("bytes=-5000", 1000), ok(0, 999));
        assert_eq!(parse_range("bytes=990-2000", 1000), ok(990, 999));
        assert_eq!(parse_range("bytes=1000-", 1000), Range::Unsatisfiable);
        assert_eq!(parse_range("bytes=5-2", 1000), Range::Unsatisfiable);
        assert_eq!(parse_range("bytes=-0", 1000), Range::Unsatisfiable);
        assert_eq!(parse_range("bytes=0-", 0), Range::Unsatisfiable);
        for ignored in ["items=0-5", "bytes=0-1,5-9", "bytes=a-b", "bytes=5"] {
            assert_eq!(parse_range(ignored, 1000), Range::Ignored, "{ignored}");
        }
    }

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
