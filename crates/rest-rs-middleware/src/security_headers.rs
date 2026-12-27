use http::{header, HeaderName, HeaderValue};
use rest_rs_http_types::{Request, Response};
use rest_rs_router::Next;

/// Add the response headers browsers use to block common attacks.
///
/// | header | effect |
/// |---|---|
/// | `x-content-type-options: nosniff` | the browser trusts `content-type` and does not guess |
/// | `x-frame-options: DENY` | the page cannot be shown inside another site's frame (clickjacking) |
/// | `referrer-policy: no-referrer` | URLs are not leaked to other sites |
/// | `strict-transport-security` | the browser uses HTTPS only, for a year |
/// | `cross-origin-resource-policy: same-origin` | other sites cannot embed the responses |
///
/// A header the handler already set is left alone. For an HTML site also set
/// a `content-security-policy` that fits its scripts and styles.
pub async fn security_headers(req: Request, next: Next) -> Response {
    const HEADERS: [(HeaderName, &str); 5] = [
        (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
        (header::X_FRAME_OPTIONS, "DENY"),
        (header::REFERRER_POLICY, "no-referrer"),
        (
            header::STRICT_TRANSPORT_SECURITY,
            "max-age=31536000; includeSubDomains",
        ),
        (
            HeaderName::from_static("cross-origin-resource-policy"),
            "same-origin",
        ),
    ];
    let mut response = next.run(req).await;
    for (name, value) in HEADERS {
        if !response.headers.contains_key(&name) {
            response
                .headers
                .insert(name, HeaderValue::from_static(value));
        }
    }
    response
}
