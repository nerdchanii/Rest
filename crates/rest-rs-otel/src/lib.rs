//! OpenTelemetry tracing for Rest.rs: one span per request, sent over OTLP
//! to a collector (Jaeger, Grafana Tempo, Datadog, Honeycomb, the
//! OpenTelemetry Collector).
//!
//! ```no_run
//! use rest_rs::prelude::*;
//! use rest_rs_otel::Telemetry;
//!
//! # #[module] struct AppModule;
//! #[tokio::main]
//! async fn main() -> Result<()> {
//!     // Sends to OTEL_EXPORTER_OTLP_ENDPOINT, or http://localhost:4318.
//!     let telemetry = Telemetry::builder("orders").build()?;
//!
//!     Application::create::<AppModule>()
//!         .await?
//!         .middleware(telemetry.middleware())
//!         .listen("0.0.0.0:3000")
//!         .await?;
//!
//!     // Send what is still buffered before the process ends.
//!     telemetry.shutdown().await;
//!     Ok(())
//! }
//! ```
//!
//! * The span joins the caller's trace (`traceparent`), and calls made
//!   with `rest-rs-client` while handling the request continue it.
//! * Spans are named by route pattern (`GET /orders/{id}`), never by raw
//!   path, and carry the method, route, status and — for `5xx` — an error
//!   status. Query strings are not recorded: they often hold secrets.
//! * Use it **instead of** the `trace_context` middleware, not with it.
//! * Exporting happens in the background and never delays a response. A
//!   collector that is down costs dropped spans, nothing else.

#![forbid(unsafe_code)]

use std::future::Future;
use std::pin::Pin;
use std::time::Duration;

use opentelemetry::trace::{
    Span, SpanContext, SpanId, SpanKind, Status, TraceContextExt, TraceFlags, TraceId, TraceState,
    Tracer, TracerProvider,
};
use opentelemetry::{Context, KeyValue};
use opentelemetry_otlp::{WithExportConfig, WithHttpConfig};
use opentelemetry_sdk::trace::{Sampler, SdkTracer, SdkTracerProvider};
use opentelemetry_sdk::Resource;
use rest_rs::trace::{self, TraceContext};
use rest_rs::{Error, Next, Request, Response, Result};
use tracing::Instrument;

pub use opentelemetry;
pub use opentelemetry_sdk;

/// Settings for [`Telemetry`].
pub struct TelemetryBuilder {
    service: String,
    endpoint: Option<String>,
    headers: Vec<(String, String)>,
    sample_ratio: f64,
    attributes: Vec<KeyValue>,
    timeout: Duration,
}

impl TelemetryBuilder {
    /// Where the collector listens for OTLP over HTTP, e.g.
    /// `http://collector:4318`; `/v1/traces` is added. Without this, the
    /// standard `OTEL_EXPORTER_OTLP_ENDPOINT` variable is used, then
    /// `http://localhost:4318`.
    pub fn endpoint(mut self, endpoint: impl Into<String>) -> Self {
        self.endpoint = Some(endpoint.into());
        self
    }

    /// A header sent with every export, usually the vendor's API key
    /// (`x-honeycomb-team`, `dd-api-key`, `authorization`).
    pub fn header(mut self, name: impl Into<String>, value: impl Into<String>) -> Self {
        self.headers.push((name.into(), value.into()));
        self
    }

    /// Record this share of new traces, from `0.0` to `1.0` (default: all
    /// of them). A request that arrives as part of a trace follows its
    /// caller's decision, so a trace is recorded whole or not at all.
    pub fn sample_ratio(mut self, ratio: f64) -> Self {
        self.sample_ratio = ratio.clamp(0.0, 1.0);
        self
    }

    /// An attribute on everything this process sends, e.g.
    /// `deployment.environment` or `service.version`.
    pub fn attribute(mut self, key: &'static str, value: impl Into<String>) -> Self {
        self.attributes.push(KeyValue::new(key, value.into()));
        self
    }

    /// The longest one export may take (default 10s).
    pub fn export_timeout(mut self, timeout: Duration) -> Self {
        self.timeout = timeout;
        self
    }

    /// Start exporting. Fails on a
    /// malformed endpoint; a collector that cannot be reached is not an
    /// error here, since it may come up later.
    pub fn build(self) -> Result<Telemetry> {
        // rustls marks *ring* as deprecated because it has no post-quantum
        // key exchange; its replacement needs a C toolchain to build.
        #[allow(deprecated)]
        let _ = rustls::crypto::ring::default_provider().install_default();
        // Exports are sent from the exporter's own thread, which has no
        // async runtime: a blocking client. It must be made off the runtime
        // too.
        let timeout = self.timeout;
        let client = std::thread::spawn(move || {
            reqwest::blocking::Client::builder()
                .timeout(timeout)
                .build()
        })
        .join()
        .map_err(|_| Error::internal("the export client cannot be built"))?
        .map_err(|e| Error::internal(format!("the export client cannot be built: {e}")))?;

        let mut exporter = opentelemetry_otlp::SpanExporter::builder()
            .with_http()
            .with_http_client(client)
            .with_timeout(self.timeout);
        if let Some(endpoint) = &self.endpoint {
            let endpoint = endpoint.trim_end_matches('/');
            exporter = exporter.with_endpoint(format!("{endpoint}/v1/traces"));
        }
        if !self.headers.is_empty() {
            exporter = exporter.with_headers(self.headers.into_iter().collect());
        }
        let exporter = exporter
            .build()
            .map_err(|e| Error::internal(format!("the OTLP exporter cannot be built: {e}")))?;

        let resource = Resource::builder()
            .with_service_name(self.service)
            .with_attributes(self.attributes)
            .build();
        let provider = SdkTracerProvider::builder()
            .with_batch_exporter(exporter)
            .with_sampler(Sampler::ParentBased(Box::new(Sampler::TraceIdRatioBased(
                self.sample_ratio,
            ))))
            .with_resource(resource)
            .build();
        let tracer = provider.tracer("rest-rs");
        let telemetry = Telemetry { provider, tracer };
        *CURRENT
            .write()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(telemetry.clone());
        Ok(telemetry)
    }
}

/// The exporter [`span`] records to: the one built last.
static CURRENT: std::sync::RwLock<Option<Telemetry>> = std::sync::RwLock::new(None);

/// Record a span around a piece of work inside a request — a query, a
/// call, a computation — as a child of the request's span.
///
/// ```no_run
/// # async fn load() -> u32 { 42 }
/// # async fn demo() {
/// let order = rest_rs_otel::span("load order", load()).await;
/// # }
/// ```
///
/// In a process that built no [`Telemetry`] (a test, say), the work just
/// runs.
pub async fn span<F: Future>(name: &'static str, work: F) -> F::Output {
    let telemetry = CURRENT
        .read()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .clone();
    match telemetry {
        Some(telemetry) => telemetry.span(name, work).await,
        None => work.await,
    }
}

/// The running exporter. Cheap to clone.
#[derive(Clone)]
pub struct Telemetry {
    provider: SdkTracerProvider,
    tracer: SdkTracer,
}

impl Telemetry {
    /// `service` is the name this application has in the tracing tool.
    pub fn builder(service: impl Into<String>) -> TelemetryBuilder {
        TelemetryBuilder {
            service: service.into(),
            endpoint: None,
            headers: Vec::new(),
            sample_ratio: 1.0,
            attributes: Vec::new(),
            timeout: Duration::from_secs(10),
        }
    }

    /// The middleware that records one span per request. Add it first, so
    /// the span covers the other middleware too.
    pub fn middleware(
        &self,
    ) -> impl Fn(Request, Next) -> Pin<Box<dyn Future<Output = Response> + Send>>
           + Clone
           + Send
           + Sync
           + 'static {
        let tracer = self.tracer.clone();
        move |mut req: Request, next: Next| {
            let tracer = tracer.clone();
            Box::pin(async move {
                let parent = match req.header("traceparent").and_then(TraceContext::parse) {
                    Some(parent) => Context::new().with_remote_span_context(SpanContext::new(
                        TraceId::from(parent.trace_id_value()),
                        SpanId::from(parent.span_id_value()),
                        if parent.sampled() {
                            TraceFlags::SAMPLED
                        } else {
                            TraceFlags::default()
                        },
                        true,
                        TraceState::default(),
                    )),
                    None => Context::new(),
                };
                let method = req.method.as_str().to_owned();
                let mut span = tracer
                    .span_builder(method.clone())
                    .with_kind(SpanKind::Server)
                    .with_attributes([KeyValue::new("http.request.method", method.clone())])
                    .start_with_context(&tracer, &parent);

                // The rest of the application sees the same ids.
                let ids = span.span_context().clone();
                let context = TraceContext::from_ids(
                    u128::from_be_bytes(ids.trace_id().to_bytes()),
                    u64::from_be_bytes(ids.span_id().to_bytes()),
                    ids.is_sampled(),
                );
                let Some(context) = context else {
                    return next.run(req).await;
                };
                req.insert(context);
                let route = req.watch_route();
                let log_span = tracing::info_span!(
                    "request",
                    trace_id = %context.trace_id(),
                    span_id = %context.span_id()
                );
                let response = trace::scope(context, next.run(req))
                    .instrument(log_span)
                    .await;

                let status = response.status.as_u16();
                if let Some(route) = route.get() {
                    span.update_name(format!("{method} {route}"));
                    span.set_attribute(KeyValue::new("http.route", route.to_string()));
                }
                span.set_attribute(KeyValue::new(
                    "http.response.status_code",
                    i64::from(status),
                ));
                if status >= 500 {
                    span.set_status(Status::error(format!("HTTP {status}")));
                }
                span.end();
                response
            })
        }
    }

    /// [`span`], recorded to this exporter in particular.
    pub async fn span<F: Future>(&self, name: &'static str, work: F) -> F::Output {
        let parent = match trace::current() {
            Some(current) => Context::new().with_remote_span_context(SpanContext::new(
                TraceId::from(current.trace_id_value()),
                SpanId::from(current.span_id_value()),
                if current.sampled() {
                    TraceFlags::SAMPLED
                } else {
                    TraceFlags::default()
                },
                false,
                TraceState::default(),
            )),
            None => Context::new(),
        };
        let mut span = self.tracer.start_with_context(name, &parent);
        let ids = span.span_context().clone();
        let inner = TraceContext::from_ids(
            u128::from_be_bytes(ids.trace_id().to_bytes()),
            u64::from_be_bytes(ids.span_id().to_bytes()),
            ids.is_sampled(),
        );
        let output = match inner {
            Some(inner) => trace::scope(inner, work).await,
            None => work.await,
        };
        span.end();
        output
    }

    /// Send what is buffered now, without stopping.
    pub async fn flush(&self) {
        let provider = self.provider.clone();
        let _ = tokio::task::spawn_blocking(move || provider.force_flush()).await;
    }

    /// Send what is buffered and stop exporting. Call it after the server
    /// has stopped, or the last requests' spans are lost.
    pub async fn shutdown(&self) {
        let provider = self.provider.clone();
        let done = tokio::task::spawn_blocking(move || provider.shutdown()).await;
        if let Ok(Err(error)) = done {
            tracing::warn!(%error, "telemetry did not shut down cleanly");
        }
    }
}
