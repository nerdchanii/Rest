use std::sync::Arc;
use std::time::Duration;

use http::{header, HeaderValue};
use rest_rs_http_types::{BoxFuture, Error, IntoResponse, Request, Response};
use rest_rs_router::Next;

/// How many requests one client may make in a window of time.
///
/// ```
/// use std::time::Duration;
/// use rest_rs_http::middleware::{rate_limit, RateLimit};
/// use rest_rs_http::Router;
///
/// let router = Router::new().middleware(rate_limit(RateLimit::new(100, Duration::from_secs(60))));
/// ```
///
/// Clients are told apart by connection address. Behind a reverse proxy
/// every request comes from the proxy, so call [`RateLimit::behind_proxy`].
///
/// Counts live in this process: with several instances each one counts on
/// its own.
pub struct RateLimit {
    max: u32,
    window: Duration,
    key: KeyFn,
}

type KeyFn = Arc<dyn Fn(&Request) -> Option<String> + Send + Sync>;

/// Past this many tracked clients, expired entries are swept.
const SWEEP_THRESHOLD: usize = 10_000;

/// The most clients tracked at once.
const MAX_TRACKED_CLIENTS: usize = 200_000;

impl RateLimit {
    /// At most `max` requests per `window` for each client.
    pub fn new(max: u32, window: Duration) -> Self {
        Self {
            max: max.max(1),
            window,
            key: Arc::new(|req| req.remote_addr().map(|addr| client_key(addr.ip()))),
        }
    }

    /// Identify clients by the last address in `x-forwarded-for`: the one
    /// your own proxy appended. Use this only when every request really
    /// passes through that proxy, otherwise clients can forge the header.
    pub fn behind_proxy(self) -> Self {
        self.by(|req| {
            // A proxy may append to the client's line or add a line of its
            // own: either way its entry is the very last one.
            let forwarded = req.headers.get_all("x-forwarded-for").iter().next_back()?;
            let last = forwarded.to_str().ok()?.rsplit(',').next()?.trim();
            if last.is_empty() {
                return None;
            }
            // Some proxies add the port: `203.0.113.7:4711`, `[2001:db8::1]:4711`.
            let ip = last
                .parse::<std::net::IpAddr>()
                .or_else(|_| last.parse::<std::net::SocketAddr>().map(|addr| addr.ip()));
            Some(match ip {
                Ok(ip) => client_key(ip),
                // Not an address: still a key, but of a bounded size.
                Err(_) => last.chars().take(64).collect(),
            })
        })
    }

    /// Identify clients your own way, e.g. by API key or user id. Requests
    /// for which `key` returns `None` share one bucket.
    pub fn by(mut self, key: impl Fn(&Request) -> Option<String> + Send + Sync + 'static) -> Self {
        self.key = Arc::new(key);
        self
    }
}

impl RateLimit {
    /// The limit, the window and the function that names the client, for
    /// rate limiters that keep their counts elsewhere (such as
    /// `rest-rs-redis`).
    #[allow(clippy::type_complexity)]
    pub fn into_parts(
        self,
    ) -> (
        u32,
        Duration,
        Arc<dyn Fn(&Request) -> Option<String> + Send + Sync>,
    ) {
        (self.max, self.window, self.key)
    }
}

/// One bucket per IPv4 address, and per IPv6 `/64`: a single IPv6 customer
/// usually controls a whole `/64` and could otherwise use a new address
/// for every request.
fn client_key(ip: std::net::IpAddr) -> String {
    match ip {
        std::net::IpAddr::V4(v4) => v4.to_string(),
        std::net::IpAddr::V6(v6) => match v6.to_ipv4_mapped() {
            Some(v4) => v4.to_string(),
            None => {
                let s = v6.segments();
                format!("{:x}:{:x}:{:x}:{:x}::/64", s[0], s[1], s[2], s[3])
            }
        },
    }
}

/// Answer `429 Too Many Requests` once a client exceeds `limit`.
///
/// Every response carries `x-ratelimit-limit` and `x-ratelimit-remaining`;
/// a refusal also carries `retry-after`.
pub fn rate_limit(
    limit: RateLimit,
) -> impl Fn(Request, Next) -> BoxFuture<'static, Response> + Send + Sync + 'static {
    struct Window {
        started: tokio::time::Instant,
        count: u32,
    }
    let RateLimit { max, window, key } = limit;
    let clients: Arc<std::sync::Mutex<std::collections::HashMap<String, Window>>> = Arc::default();
    let last_sweep = Arc::new(std::sync::Mutex::new(tokio::time::Instant::now()));

    move |req, next| {
        let client = key(&req).unwrap_or_default();
        let now = tokio::time::Instant::now();
        let last_sweep = last_sweep.clone();
        let (count, retry_after) = {
            let mut clients = clients
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            // Sweep at most once per window: when every entry is still
            // live, sweeping on each request would cost a full scan each time.
            if clients.len() >= SWEEP_THRESHOLD {
                let mut swept = last_sweep
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner());
                if now.duration_since(*swept) >= window {
                    clients.retain(|_, entry| now.duration_since(entry.started) < window);
                    *swept = now;
                }
            }
            // Past the cap, clients not seen yet share one bucket, so
            // memory stays bounded under a flood of made-up identities.
            let client = if clients.len() >= MAX_TRACKED_CLIENTS && !clients.contains_key(&client) {
                String::from("\0overflow")
            } else {
                client
            };
            let entry = clients.entry(client).or_insert(Window {
                started: now,
                count: 0,
            });
            if now.duration_since(entry.started) >= window {
                *entry = Window {
                    started: now,
                    count: 0,
                };
            }
            entry.count = entry.count.saturating_add(1);
            (
                entry.count,
                window.saturating_sub(now.duration_since(entry.started)),
            )
        };

        Box::pin(async move {
            let mut response = if count > max {
                Error::too_many_requests("too many requests")
                    .into_response()
                    .with_header(
                        header::RETRY_AFTER,
                        HeaderValue::from(retry_after.as_secs().max(1)),
                    )
            } else {
                next.run(req).await
            };
            response
                .headers
                .insert("x-ratelimit-limit", HeaderValue::from(max));
            response.headers.insert(
                "x-ratelimit-remaining",
                HeaderValue::from(max.saturating_sub(count)),
            );
            response
        })
    }
}
