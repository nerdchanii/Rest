//! Request metrics in the Prometheus text format.
//!
//! ```
//! use rest_rs_http::metrics::Metrics;
//! use rest_rs_http::Router;
//!
//! let metrics = Metrics::new();
//! let app = Router::new()
//!     .middleware(metrics.middleware())
//!     .get("/metrics", metrics.handler())
//!     .build();
//! ```
//!
//! | metric | meaning |
//! |---|---|
//! | `http_requests_total{method,route,status}` | finished requests |
//! | `http_request_duration_seconds{method,route}` | histogram of time to the response headers |
//! | `http_requests_in_flight` | requests being handled now |
//!
//! `route` is the pattern (`/todos/{id}`), never the raw path, so the number
//! of series stays bounded. Requests that match no route are `unmatched`.
//!
//! Expose `/metrics` only on an internal network or behind authentication.

use std::collections::BTreeMap;
use std::fmt::Write;
use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Instant;

use http::{header, HeaderValue};

use crate::request::{Request, RouteSlot};
use crate::response::Response;
use crate::router::Next;
use crate::BoxFuture;

/// Upper bounds of the duration buckets, in seconds.
const BUCKETS: [f64; 11] = [
    0.005, 0.01, 0.025, 0.05, 0.1, 0.25, 0.5, 1.0, 2.5, 5.0, 10.0,
];

#[derive(Default)]
struct Series {
    /// Requests per status code.
    by_status: BTreeMap<u16, u64>,
    /// Requests whose duration was at most the bucket's bound (cumulative).
    buckets: [u64; BUCKETS.len()],
    count: u64,
    sum_seconds: f64,
}

#[derive(Default)]
struct Inner {
    /// Keyed by (method, route).
    series: Mutex<BTreeMap<(String, Arc<str>), Series>>,
    in_flight: AtomicI64,
}

/// Collects request metrics. Cheap to clone; clones share the same numbers.
#[derive(Clone, Default)]
pub struct Metrics {
    inner: Arc<Inner>,
}

/// Decrements the in-flight gauge even if the request is cancelled.
struct InFlight(Arc<Inner>);

impl Drop for InFlight {
    fn drop(&mut self) {
        self.0.in_flight.fetch_sub(1, Ordering::Relaxed);
    }
}

impl Metrics {
    pub fn new() -> Self {
        Self::default()
    }

    /// The middleware that records every request. Add it first so it also
    /// sees requests other middleware refuses.
    pub fn middleware(
        &self,
    ) -> impl Fn(Request, Next) -> BoxFuture<'static, Response> + Send + Sync + 'static {
        let inner = self.inner.clone();
        move |mut req, next| {
            let inner = inner.clone();
            Box::pin(async move {
                let slot = RouteSlot::default();
                req.insert(slot.clone());
                // Clients can send any method name: keep the label set bounded.
                let method = match req.method.as_str() {
                    known @ ("GET" | "POST" | "PUT" | "PATCH" | "DELETE" | "HEAD" | "OPTIONS") => {
                        known
                    }
                    _ => "OTHER",
                }
                .to_owned();
                inner.in_flight.fetch_add(1, Ordering::Relaxed);
                let in_flight = InFlight(inner.clone());
                let started = Instant::now();

                let response = next.run(req).await;

                let elapsed = started.elapsed().as_secs_f64();
                drop(in_flight);
                let route = slot
                    .0
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner())
                    .clone()
                    .unwrap_or_else(|| Arc::from("unmatched"));
                let mut all = inner
                    .series
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner());
                let series = all.entry((method, route)).or_default();
                *series
                    .by_status
                    .entry(response.status.as_u16())
                    .or_default() += 1;
                series.count += 1;
                series.sum_seconds += elapsed;
                for (bucket, bound) in series.buckets.iter_mut().zip(BUCKETS) {
                    if elapsed <= bound {
                        *bucket += 1;
                    }
                }
                response
            })
        }
    }

    /// A handler that answers with [`Metrics::render`].
    pub fn handler(
        &self,
    ) -> impl Fn(Request) -> BoxFuture<'static, Response> + Send + Sync + 'static {
        let metrics = self.clone();
        move |_req| {
            let body = metrics.render();
            Box::pin(async move {
                Response::text(body).with_header(
                    header::CONTENT_TYPE,
                    HeaderValue::from_static("text/plain; version=0.0.4; charset=utf-8"),
                )
            })
        }
    }

    /// Everything collected so far, in the Prometheus text format.
    pub fn render(&self) -> String {
        let all = self
            .inner
            .series
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let mut out = String::new();

        out.push_str("# HELP http_requests_total Finished HTTP requests.\n# TYPE http_requests_total counter\n");
        for ((method, route), series) in all.iter() {
            let route = escape(route);
            for (status, count) in &series.by_status {
                let _ = writeln!(
                    out,
                    "http_requests_total{{method=\"{method}\",route=\"{route}\",status=\"{status}\"}} {count}"
                );
            }
        }

        out.push_str(
            "# HELP http_request_duration_seconds Time from request to response headers.\n\
             # TYPE http_request_duration_seconds histogram\n",
        );
        for ((method, route), series) in all.iter() {
            let labels = format!("method=\"{method}\",route=\"{}\"", escape(route));
            for (bound, count) in BUCKETS.iter().zip(series.buckets) {
                let _ = writeln!(
                    out,
                    "http_request_duration_seconds_bucket{{{labels},le=\"{bound}\"}} {count}"
                );
            }
            let _ = writeln!(
                out,
                "http_request_duration_seconds_bucket{{{labels},le=\"+Inf\"}} {}",
                series.count
            );
            let _ = writeln!(
                out,
                "http_request_duration_seconds_sum{{{labels}}} {}",
                series.sum_seconds
            );
            let _ = writeln!(
                out,
                "http_request_duration_seconds_count{{{labels}}} {}",
                series.count
            );
        }

        out.push_str("# HELP http_requests_in_flight Requests being handled now.\n# TYPE http_requests_in_flight gauge\n");
        let _ = writeln!(
            out,
            "http_requests_in_flight {}",
            self.inner.in_flight.load(Ordering::Relaxed)
        );
        out
    }
}

/// Escape a label value.
fn escape(value: &str) -> String {
    value
        .replace('\\', "\\\\")
        .replace('"', "\\\"")
        .replace('\n', "\\n")
}
