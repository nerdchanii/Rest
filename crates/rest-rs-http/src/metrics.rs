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
    /// Metrics the application defines, by name.
    custom: Mutex<BTreeMap<String, Arc<Family>>>,
    /// Histograms the application defines, by name.
    histograms: Mutex<BTreeMap<String, Arc<HistogramFamily>>>,
}

/// One application-defined histogram and its labelled series.
struct HistogramFamily {
    help: String,
    /// Upper bounds, ascending.
    bounds: Vec<f64>,
    series: Mutex<BTreeMap<String, Arc<Mutex<Observations>>>>,
}

#[derive(Default)]
struct Observations {
    /// Observations at most each bound (cumulative).
    buckets: Vec<u64>,
    count: u64,
    sum: f64,
}

impl HistogramFamily {
    fn series(&self, labels: &Labels) -> Arc<Mutex<Observations>> {
        self.series
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .entry(render_labels(labels))
            .or_insert_with(|| {
                Arc::new(Mutex::new(Observations {
                    buckets: vec![0; self.bounds.len()],
                    ..Observations::default()
                }))
            })
            .clone()
    }
}

/// A distribution of measured values: job durations, payload sizes.
///
/// Cheap to clone. Get one from [`Metrics::histogram`].
#[derive(Clone)]
pub struct Histogram {
    family: Arc<HistogramFamily>,
    labels: Labels,
    value: Arc<Mutex<Observations>>,
}

impl Histogram {
    /// Record one measurement. `NaN` is ignored.
    pub fn observe(&self, value: f64) {
        if value.is_nan() {
            return;
        }
        let mut observations = self
            .value
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        for (bucket, bound) in observations.buckets.iter_mut().zip(&self.family.bounds) {
            if value <= *bound {
                *bucket += 1;
            }
        }
        observations.count += 1;
        observations.sum += value;
    }

    /// Record how long `work` takes, in seconds, and return its output.
    pub async fn time<T>(&self, work: impl std::future::Future<Output = T>) -> T {
        let started = Instant::now();
        let output = work.await;
        self.observe(started.elapsed().as_secs_f64());
        output
    }

    /// The same histogram for one combination of label values. See
    /// [`Counter::with`] for the caution about label values.
    pub fn with(&self, labels: &[(&str, &str)]) -> Histogram {
        let labels = merge(&self.labels, labels);
        Histogram {
            value: self.family.series(&labels),
            family: self.family.clone(),
            labels,
        }
    }

    /// How many measurements were recorded.
    pub fn count(&self) -> u64 {
        self.value
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .count
    }
}

fn render_labels(labels: &Labels) -> String {
    labels
        .iter()
        .map(|(name, value)| format!("{name}=\"{}\"", escape(value)))
        .collect::<Vec<_>>()
        .join(",")
}

/// Names taken by the request metrics.
const BUILT_IN: [&str; 3] = [
    "http_requests_total",
    "http_request_duration_seconds",
    "http_requests_in_flight",
];

/// One application-defined metric and its labelled series.
struct Family {
    help: String,
    kind: &'static str,
    /// Keyed by the rendered label set (`plan="pro"`), empty for none.
    series: Mutex<BTreeMap<String, Arc<AtomicI64>>>,
}

/// Label pairs in a canonical form: sanitized names, sorted, one value
/// per name (the last one given wins).
type Labels = Vec<(String, String)>;

fn merge(base: &Labels, more: &[(&str, &str)]) -> Labels {
    let mut merged: BTreeMap<String, String> = base.iter().cloned().collect();
    for (name, value) in more {
        merged.insert(sanitize(name), (*value).to_owned());
    }
    merged.into_iter().collect()
}

impl Family {
    fn series(&self, labels: &Labels) -> Arc<AtomicI64> {
        self.series
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .entry(render_labels(labels))
            .or_default()
            .clone()
    }
}

/// A number that only goes up: orders created, emails sent.
///
/// Cheap to clone. Get one from [`Metrics::counter`].
#[derive(Clone)]
pub struct Counter {
    family: Arc<Family>,
    labels: Labels,
    value: Arc<AtomicI64>,
}

impl Counter {
    pub fn inc(&self) {
        self.add(1);
    }

    pub fn add(&self, amount: u64) {
        self.value
            .fetch_add(i64::try_from(amount).unwrap_or(i64::MAX), Ordering::Relaxed);
    }

    /// The same counter for one combination of label values.
    ///
    /// Every distinct combination is kept in memory forever: use values
    /// from a small fixed set (a plan, a region), never user input or ids.
    ///
    /// The order of the labels does not matter, and calls add up:
    /// `.with(&[("plan", "pro")]).with(&[("region", "eu")])` has both.
    pub fn with(&self, labels: &[(&str, &str)]) -> Counter {
        let labels = merge(&self.labels, labels);
        Counter {
            value: self.family.series(&labels),
            family: self.family.clone(),
            labels,
        }
    }

    pub fn get(&self) -> u64 {
        u64::try_from(self.value.load(Ordering::Relaxed)).unwrap_or(0)
    }
}

/// A number that goes up and down: queue length, open connections.
///
/// Cheap to clone. Get one from [`Metrics::gauge`].
#[derive(Clone)]
pub struct Gauge {
    family: Arc<Family>,
    labels: Labels,
    value: Arc<AtomicI64>,
}

impl Gauge {
    pub fn set(&self, value: i64) {
        self.value.store(value, Ordering::Relaxed);
    }

    pub fn inc(&self) {
        self.add(1);
    }

    pub fn dec(&self) {
        self.add(-1);
    }

    pub fn add(&self, amount: i64) {
        self.value.fetch_add(amount, Ordering::Relaxed);
    }

    /// The same gauge for one combination of label values. See
    /// [`Counter::with`] for the caution about label values.
    pub fn with(&self, labels: &[(&str, &str)]) -> Gauge {
        let labels = merge(&self.labels, labels);
        Gauge {
            value: self.family.series(&labels),
            family: self.family.clone(),
            labels,
        }
    }

    pub fn get(&self) -> i64 {
        self.value.load(Ordering::Relaxed)
    }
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

    /// A counter of your own, shown by [`Metrics::render`] next to the
    /// request metrics. By convention the name ends in `_total`.
    ///
    /// Asking again for the same name returns the same counter. Characters
    /// that are not allowed in a metric name become `_`.
    ///
    /// A name already used by a gauge or by the built-in request metrics
    /// is logged as an error and the metric is left out of the output.
    pub fn counter(&self, name: &str, help: &str) -> Counter {
        let family = self.family(name, help, "counter");
        let value = family.series(&Labels::new());
        Counter {
            family,
            labels: Labels::new(),
            value,
        }
    }

    /// A gauge of your own. See [`Metrics::counter`].
    pub fn gauge(&self, name: &str, help: &str) -> Gauge {
        let family = self.family(name, help, "gauge");
        let value = family.series(&Labels::new());
        Gauge {
            family,
            labels: Labels::new(),
            value,
        }
    }

    /// A histogram of your own, with the default buckets for durations in
    /// seconds (5 ms to 10 s). See [`Metrics::histogram_with_buckets`].
    ///
    /// ```
    /// # use rest_rs_http::metrics::Metrics;
    /// # async fn send_report() {}
    /// # async fn example() {
    /// let metrics = Metrics::new();
    /// let reports = metrics.histogram("report_duration_seconds", "Time to build a report.");
    /// reports.time(send_report()).await;
    /// # }
    /// ```
    pub fn histogram(&self, name: &str, help: &str) -> Histogram {
        self.histogram_with_buckets(name, help, &BUCKETS)
    }

    /// A histogram with your own bucket upper bounds, e.g. sizes in bytes.
    /// The bounds are sorted; `NaN` and duplicates are dropped. Asking
    /// again for the same name returns the same histogram and keeps the
    /// buckets it was first given.
    ///
    /// A name already used by a counter, a gauge or the built-in request
    /// metrics is logged as an error and the histogram is left out of the
    /// output.
    pub fn histogram_with_buckets(&self, name: &str, help: &str, buckets: &[f64]) -> Histogram {
        let name = sanitize(name);
        let mut bounds: Vec<f64> = buckets.iter().copied().filter(|b| b.is_finite()).collect();
        bounds.sort_by(f64::total_cmp);
        bounds.dedup();
        let new = || {
            Arc::new(HistogramFamily {
                help: help.replace('\n', " "),
                bounds: bounds.clone(),
                series: Mutex::default(),
            })
        };
        let taken = is_built_in(&name)
            || self
                .inner
                .custom
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .contains_key(&name);
        let family = if taken {
            tracing::error!(metric = %name, "this name is already used by another metric; the histogram is not exported");
            new()
        } else {
            self.inner
                .histograms
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .entry(name)
                .or_insert_with(new)
                .clone()
        };
        let labels = Labels::new();
        Histogram {
            value: family.series(&labels),
            family,
            labels,
        }
    }

    fn family(&self, name: &str, help: &str, kind: &'static str) -> Arc<Family> {
        let name = sanitize(name);
        let new = || {
            Arc::new(Family {
                help: help.replace('\n', " "),
                kind,
                series: Mutex::default(),
            })
        };
        // A name can mean one thing only. A clash is a programming mistake:
        // the metric still works in the code that holds it, but it is not
        // exported, so the output stays valid.
        if is_built_in(&name) {
            tracing::error!(metric = %name, "this name belongs to the built-in request metrics; the custom metric is not exported");
            return new();
        }
        if self
            .inner
            .histograms
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .contains_key(&name)
        {
            tracing::error!(metric = %name, "a histogram with this name already exists; the new metric is not exported");
            return new();
        }
        let mut custom = self
            .inner
            .custom
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let family = custom.entry(name.clone()).or_insert_with(new).clone();
        if family.kind != kind {
            tracing::error!(metric = %name, registered = family.kind, requested = kind, "a metric with this name already exists with another type; the new one is not exported");
            return new();
        }
        family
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

        let custom = self
            .inner
            .custom
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        for (name, family) in custom.iter() {
            let _ = writeln!(
                out,
                "# HELP {name} {}\n# TYPE {name} {}",
                family.help, family.kind
            );
            let series = family
                .series
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            for (labels, value) in series.iter() {
                let value = value.load(Ordering::Relaxed);
                if labels.is_empty() {
                    let _ = writeln!(out, "{name} {value}");
                } else {
                    let _ = writeln!(out, "{name}{{{labels}}} {value}");
                }
            }
        }

        let histograms = self
            .inner
            .histograms
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        for (name, family) in histograms.iter() {
            let _ = writeln!(
                out,
                "# HELP {name} {}\n# TYPE {name} histogram",
                family.help
            );
            let series = family
                .series
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            for (labels, observations) in series.iter() {
                let observations = observations
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner());
                let separator = if labels.is_empty() { "" } else { "," };
                for (bound, count) in family.bounds.iter().zip(&observations.buckets) {
                    let _ = writeln!(
                        out,
                        "{name}_bucket{{{labels}{separator}le=\"{bound}\"}} {count}"
                    );
                }
                let _ = writeln!(
                    out,
                    "{name}_bucket{{{labels}{separator}le=\"+Inf\"}} {}",
                    observations.count
                );
                if labels.is_empty() {
                    let _ = writeln!(
                        out,
                        "{name}_sum {}\n{name}_count {}",
                        observations.sum, observations.count
                    );
                } else {
                    let _ = writeln!(
                        out,
                        "{name}_sum{{{labels}}} {}\n{name}_count{{{labels}}} {}",
                        observations.sum, observations.count
                    );
                }
            }
        }
        out
    }
}

/// Whether `name` is one of the request metrics, or one of their series.
fn is_built_in(name: &str) -> bool {
    BUILT_IN
        .iter()
        .any(|built_in| name == *built_in || name.starts_with(&format!("{built_in}_")))
}

/// Escape a label value.
fn escape(value: &str) -> String {
    value
        .replace('\\', "\\\\")
        .replace('"', "\\\"")
        .replace('\n', "\\n")
}

/// Make a metric or label name valid: `[a-zA-Z_][a-zA-Z0-9_]*`.
fn sanitize(name: &str) -> String {
    let mut out: String = name
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '_' {
                c
            } else {
                '_'
            }
        })
        .collect();
    if out.is_empty() || out.starts_with(|c: char| c.is_ascii_digit()) {
        out.insert(0, '_');
    }
    out
}
