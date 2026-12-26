//! Cookies: read with [`crate::Request::cookie`], set with
//! [`crate::Response::with_cookie`].

use std::time::Duration;

use percent_encoding::{percent_decode_str, utf8_percent_encode, AsciiSet, CONTROLS};

/// Characters a cookie value may not contain, plus `%` so decoding is exact.
const VALUE_UNSAFE: &AsciiSet = &CONTROLS
    .add(b' ')
    .add(b'"')
    .add(b',')
    .add(b';')
    .add(b'\\')
    .add(b'%');

/// When the browser sends a cookie along with requests from other sites.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SameSite {
    /// Never on cross-site requests.
    Strict,
    /// Only on top-level navigation (following a link). The default.
    Lax,
    /// Always. Requires `Secure`; needed for cookies used inside other sites.
    None,
}

/// A cookie to set, with safe defaults: `HttpOnly`, `Secure`, `SameSite=Lax`
/// and `Path=/`.
///
/// ```
/// use std::time::Duration;
/// use rest_rs_http::{Cookie, Response};
///
/// let response = Response::text("signed in")
///     .with_cookie(Cookie::new("session", "abc123").max_age(Duration::from_secs(3600)));
/// assert_eq!(
///     response.headers["set-cookie"],
///     "session=abc123; Path=/; Max-Age=3600; HttpOnly; Secure; SameSite=Lax"
/// );
/// ```
///
/// Values are percent-encoded when written and decoded when read, so any
/// string is a valid value.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Cookie {
    name: &'static str,
    value: String,
    path: String,
    domain: Option<String>,
    max_age: Option<Duration>,
    http_only: bool,
    secure: bool,
    same_site: SameSite,
}

impl Cookie {
    /// A session cookie (deleted when the browser closes) unless
    /// [`Cookie::max_age`] is set.
    ///
    /// # Panics
    /// If `name` is not a valid cookie name (letters, digits, `-`, `_`, `.`).
    pub fn new(name: &'static str, value: impl Into<String>) -> Self {
        let valid = !name.is_empty()
            && name
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.'));
        assert!(valid, "Cookie::new: invalid cookie name `{name}`");
        Self {
            name,
            value: value.into(),
            path: "/".to_owned(),
            domain: None,
            max_age: None,
            http_only: true,
            secure: true,
            same_site: SameSite::Lax,
        }
    }

    /// The cookie's name.
    pub fn name(&self) -> &str {
        self.name
    }

    /// The cookie's value, as given (not yet encoded for the header).
    pub fn value(&self) -> &str {
        &self.value
    }

    /// A cookie that tells the browser to delete `name`. `path` and `domain`
    /// must match the ones the cookie was set with.
    pub fn removal(name: &'static str) -> Self {
        Self::new(name, "").max_age(Duration::ZERO)
    }

    /// How long the browser keeps the cookie.
    pub fn max_age(mut self, max_age: Duration) -> Self {
        self.max_age = Some(max_age);
        self
    }

    /// The path prefix the cookie is sent for (default `/`).
    pub fn path(mut self, path: impl Into<String>) -> Self {
        self.path = path.into();
        self
    }

    /// Also send the cookie to subdomains of `domain`.
    pub fn domain(mut self, domain: impl Into<String>) -> Self {
        self.domain = Some(domain.into());
        self
    }

    /// `false` lets page scripts read the cookie. Keep `true` for sessions.
    pub fn http_only(mut self, http_only: bool) -> Self {
        self.http_only = http_only;
        self
    }

    /// `false` lets the cookie travel over plain HTTP. Only for local development.
    pub fn secure(mut self, secure: bool) -> Self {
        self.secure = secure;
        self
    }

    pub fn same_site(mut self, same_site: SameSite) -> Self {
        self.same_site = same_site;
        self
    }

    /// The `set-cookie` header value.
    pub(crate) fn encode(&self) -> String {
        // Attribute values end at `;`, so strip anything that could start a new attribute.
        let attribute = |value: &str| value.replace(|c: char| c == ';' || c.is_control(), "");
        let mut out = format!(
            "{}={}",
            self.name,
            utf8_percent_encode(&self.value, VALUE_UNSAFE)
        );
        out.push_str(&format!("; Path={}", attribute(&self.path)));
        if let Some(domain) = &self.domain {
            out.push_str(&format!("; Domain={}", attribute(domain)));
        }
        if let Some(max_age) = self.max_age {
            out.push_str(&format!("; Max-Age={}", max_age.as_secs()));
        }
        if self.http_only {
            out.push_str("; HttpOnly");
        }
        // Browsers reject `SameSite=None` without `Secure`.
        if self.secure || self.same_site == SameSite::None {
            out.push_str("; Secure");
        }
        out.push_str(match self.same_site {
            SameSite::Strict => "; SameSite=Strict",
            SameSite::Lax => "; SameSite=Lax",
            SameSite::None => "; SameSite=None",
        });
        out
    }
}

/// Find `name` in a `cookie` request header value.
pub(crate) fn find(header: &str, name: &str) -> Option<String> {
    header.split(';').find_map(|pair| {
        let (key, value) = pair.split_once('=')?;
        if key.trim() != name {
            return None;
        }
        let value = value.trim();
        let value = value
            .strip_prefix('"')
            .and_then(|v| v.strip_suffix('"'))
            .unwrap_or(value);
        Some(percent_decode_str(value).decode_utf8_lossy().into_owned())
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn values_round_trip_through_encoding() {
        let cookie = Cookie::new("note", "a b;c=d, 100% \"quoted\"");
        let header = cookie.encode();
        let pair = header.split("; Path").next().unwrap();
        assert!(
            !pair.contains(' ') && !pair.contains(';') && !pair.contains('"'),
            "{pair}"
        );
        assert_eq!(find(pair, "note").unwrap(), "a b;c=d, 100% \"quoted\"");
    }

    #[test]
    fn attributes_cannot_be_injected() {
        let header = Cookie::new("a", "b")
            .path("/x; Domain=evil.example")
            .encode();
        assert_eq!(
            header,
            "a=b; Path=/x Domain=evil.example; HttpOnly; Secure; SameSite=Lax"
        );
    }

    #[test]
    fn finds_the_named_cookie_only() {
        let header = "theme=dark; session=\"abc\"; sessionx=no";
        assert_eq!(find(header, "session").as_deref(), Some("abc"));
        assert_eq!(find(header, "theme").as_deref(), Some("dark"));
        assert_eq!(find(header, "missing"), None);
    }

    #[test]
    fn same_site_none_is_always_secure() {
        let header = Cookie::new("a", "b")
            .secure(false)
            .same_site(SameSite::None)
            .encode();
        assert!(header.contains("; Secure; SameSite=None"), "{header}");
        let removal = Cookie::removal("a").encode();
        assert!(removal.starts_with("a=; Path=/; Max-Age=0"), "{removal}");
    }
}
