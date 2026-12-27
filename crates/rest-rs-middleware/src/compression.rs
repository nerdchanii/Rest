use std::io::Write;

use http::{header, HeaderValue};
use rest_rs_http_types::{blocking, Request, Response};
use rest_rs_router::Next;

/// Bodies smaller than this are not worth compressing.
const MIN_COMPRESSED_SIZE: usize = 1024;

/// Bodies at least this large are compressed off the worker threads.
const OFFLOAD_COMPRESSION_SIZE: usize = 64 * 1024;

/// Compress response bodies with gzip when the client accepts it.
///
/// Only text-like bodies (`text/*`, JSON, JavaScript, XML, SVG) of at least
/// 1 KiB are compressed. Streamed responses, already-encoded responses and
/// everything else pass through untouched.
pub async fn compression(req: Request, next: Next) -> Response {
    let accepts_gzip = req.header("accept-encoding").is_some_and(accepts_gzip);
    let mut response = next.run(req).await;

    let compressible = !response.is_streaming()
        && response.body.len() >= MIN_COMPRESSED_SIZE
        && !response.headers.contains_key(header::CONTENT_ENCODING)
        && response
            .headers
            .get(header::CONTENT_TYPE)
            .and_then(|value| value.to_str().ok())
            .is_some_and(is_compressible);
    if !compressible {
        return response;
    }

    // The body differs by `accept-encoding`, so caches must key on it even
    // when this particular response is not compressed.
    response
        .headers
        .append(header::VARY, HeaderValue::from_static("accept-encoding"));
    if !accepts_gzip {
        return response;
    }

    // Compressing a large body takes long enough to hold up other requests
    // on this worker thread, so it runs on the blocking pool instead.
    let body = response.body.clone();
    let compressed = if body.len() >= OFFLOAD_COMPRESSION_SIZE {
        match blocking(move || gzip(&body)).await {
            Ok(compressed) => compressed,
            Err(_) => return response,
        }
    } else {
        gzip(&body)
    };
    match compressed {
        Ok(compressed) if compressed.len() < response.body.len() => {
            response.body = compressed.into();
            response
                .headers
                .insert(header::CONTENT_ENCODING, HeaderValue::from_static("gzip"));
            response.headers.remove(header::CONTENT_LENGTH);
            response
        }
        _ => response,
    }
}

fn gzip(body: &[u8]) -> std::io::Result<Vec<u8>> {
    let mut encoder = flate2::write::GzEncoder::new(
        Vec::with_capacity(body.len() / 2),
        flate2::Compression::fast(),
    );
    encoder.write_all(body)?;
    encoder.finish()
}

/// Whether an `accept-encoding` value allows gzip: what it says about
/// `gzip` itself decides, and `*` only when gzip is not mentioned.
fn accepts_gzip(accept_encoding: &str) -> bool {
    let (mut gzip, mut any) = (None, None);
    for entry in accept_encoding.split(',') {
        let mut parts = entry.split(';');
        let coding = parts.next().unwrap_or("").trim().to_ascii_lowercase();
        let refused = parts.any(|param| {
            let param = param.trim().to_ascii_lowercase();
            param
                .strip_prefix("q=")
                .is_some_and(|q| q.trim().parse::<f32>().is_ok_and(|q| q == 0.0))
        });
        match coding.as_str() {
            "gzip" | "x-gzip" => gzip = Some(!refused),
            "*" => any = Some(!refused),
            _ => {}
        }
    }
    gzip.or(any).unwrap_or(false)
}

fn is_compressible(content_type: &str) -> bool {
    let media_type = content_type
        .split(';')
        .next()
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase();
    media_type.starts_with("text/") && media_type != "text/event-stream"
        || media_type.ends_with("json")
        || media_type.ends_with("xml")
        || matches!(
            media_type.as_str(),
            "application/javascript" | "image/svg+xml"
        )
}

#[cfg(test)]
mod tests {
    use super::{accepts_gzip, is_compressible};

    #[test]
    fn accept_encoding_is_parsed() {
        assert!(accepts_gzip("gzip"));
        assert!(accepts_gzip("br, GZIP;q=0.8"));
        assert!(accepts_gzip("*"));
        assert!(!accepts_gzip("br, deflate"));
        assert!(!accepts_gzip("gzip;q=0"));
        assert!(!accepts_gzip("gzip; q=0.0, br"));
    }

    #[test]
    fn only_text_like_types_are_compressible() {
        for yes in [
            "text/html; charset=utf-8",
            "application/json",
            "application/problem+json",
            "image/svg+xml",
        ] {
            assert!(is_compressible(yes), "{yes}");
        }
        for no in [
            "image/png",
            "application/octet-stream",
            "text/event-stream",
            "application/zip",
        ] {
            assert!(!is_compressible(no), "{no}");
        }
    }
}
