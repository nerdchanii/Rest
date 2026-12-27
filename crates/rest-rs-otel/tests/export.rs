//! Spans reach a collector, in the shape tracing tools expect.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use opentelemetry_proto::tonic::collector::trace::v1::ExportTraceServiceRequest;
use opentelemetry_proto::tonic::common::v1::any_value::Value as Any;
use opentelemetry_proto::tonic::trace::v1::Span;
use prost::Message;
use rest_rs::{trace, Request, Router, StatusCode};
use rest_rs_client::HttpClient;
use rest_rs_otel::Telemetry;

async fn serve(router: Router) -> String {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    tokio::spawn(async move {
        let app = router.build().unwrap();
        let _ = rest_rs::http::serve_with_shutdown(listener, app, std::future::pending()).await;
    });
    format!("http://{address}")
}

/// What a collector received.
#[derive(Clone, Default)]
struct Collector {
    spans: Arc<Mutex<Vec<(String, Span)>>>,
    keys: Arc<Mutex<Vec<Option<String>>>>,
}

impl Collector {
    async fn start(&self) -> String {
        let this = self.clone();
        serve(Router::new().post("/v1/traces", move |mut req: Request| {
            let this = this.clone();
            async move {
                this.keys
                    .lock()
                    .unwrap()
                    .push(req.header("x-api-key").map(str::to_owned));
                let body = req.bytes().await?;
                let export = ExportTraceServiceRequest::decode(body).unwrap();
                for resource in export.resource_spans {
                    let service = resource
                        .resource
                        .iter()
                        .flat_map(|resource| &resource.attributes)
                        .find(|attribute| attribute.key == "service.name")
                        .and_then(|attribute| attribute.value.clone()?.value)
                        .map(|value| match value {
                            Any::StringValue(name) => name,
                            _ => String::new(),
                        })
                        .unwrap_or_default();
                    for scope in resource.scope_spans {
                        for span in scope.spans {
                            this.spans.lock().unwrap().push((service.clone(), span));
                        }
                    }
                }
                Ok::<_, rest_rs::Error>(StatusCode::OK)
            }
        }))
        .await
    }

    fn span(&self, name: &str) -> Span {
        let spans = self.spans.lock().unwrap();
        let names: Vec<_> = spans.iter().map(|(_, span)| span.name.clone()).collect();
        spans
            .iter()
            .find(|(_, span)| span.name == name)
            .unwrap_or_else(|| panic!("no span named {name:?} among {names:?}"))
            .1
            .clone()
    }
}

fn attribute(span: &Span, key: &str) -> Option<Any> {
    span.attributes
        .iter()
        .find(|attribute| attribute.key == key)
        .and_then(|attribute| attribute.value.clone()?.value)
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

#[tokio::test(flavor = "multi_thread")]
async fn requests_become_spans_of_one_trace_across_services() {
    let collector = Collector::default();
    let endpoint = collector.start().await;
    let telemetry = |service: &str| {
        Telemetry::builder(service)
            .endpoint(format!("{endpoint}/"))
            .header("x-api-key", "k-123")
            .attribute("deployment.environment", "test")
            .build()
            .unwrap()
    };

    // `inventory` is called by `orders`.
    let inventory_telemetry = telemetry("inventory");
    let inventory = serve(
        Router::new()
            .middleware(inventory_telemetry.middleware())
            .get("/stock/{sku}", |_req: Request| async { "3" }),
    )
    .await;

    let orders_telemetry = telemetry("orders");
    let http = HttpClient::new().unwrap();
    let work = orders_telemetry.clone();
    let orders = serve(
        Router::new()
            .middleware(orders_telemetry.middleware())
            // Metrics also watches the route: both must see it.
            .middleware(rest_rs::metrics::Metrics::new().middleware())
            .get("/orders/{id}", move |_req: Request| {
                let (http, inventory, work) = (http.clone(), inventory.clone(), work.clone());
                async move {
                    let stock = work
                        .span("check stock", async {
                            http.get(&format!("{inventory}/stock/abc?token=hunter2"))
                                .send()
                                .await?
                                .text()
                                .await
                        })
                        .await?;
                    Ok::<_, rest_rs::Error>(format!(
                        "{stock} {}",
                        trace::current().unwrap().trace_id()
                    ))
                }
            })
            .get("/boom", |_req: Request| async {
                rest_rs::Error::internal("database is down")
            }),
    )
    .await;

    let caller = HttpClient::new().unwrap();
    let body = caller
        .get(&format!("{orders}/orders/42"))
        .header(
            "traceparent",
            "00-4bf92f3577b34da6a3ce929d0e0e4736-00f067aa0ba902b7-01",
        )
        .send()
        .await
        .unwrap()
        .text()
        .await
        .unwrap();
    assert_eq!(body, "3 4bf92f3577b34da6a3ce929d0e0e4736");
    let failed = caller.get(&format!("{orders}/boom")).send().await.unwrap();
    assert_eq!(failed.status(), StatusCode::INTERNAL_SERVER_ERROR);
    let missing = caller
        .get(&format!("{orders}/nowhere/123"))
        .send()
        .await
        .unwrap();
    assert_eq!(missing.status(), StatusCode::NOT_FOUND);

    orders_telemetry.flush().await;
    inventory_telemetry.shutdown().await;

    // Named by route pattern, with the standard attributes.
    let order = collector.span("GET /orders/{id}");
    assert_eq!(hex(&order.trace_id), "4bf92f3577b34da6a3ce929d0e0e4736");
    assert_eq!(hex(&order.parent_span_id), "00f067aa0ba902b7");
    assert_eq!(order.kind, 2, "a server span");
    assert_eq!(
        attribute(&order, "http.route"),
        Some(Any::StringValue("/orders/{id}".into()))
    );
    assert_eq!(
        attribute(&order, "http.request.method"),
        Some(Any::StringValue("GET".into()))
    );
    assert_eq!(
        attribute(&order, "http.response.status_code"),
        Some(Any::IntValue(200))
    );
    assert!(order.end_time_unix_nano > order.start_time_unix_nano);

    // request -> "check stock" -> the other service's request.
    let check = collector.span("check stock");
    assert_eq!(check.trace_id, order.trace_id);
    assert_eq!(check.parent_span_id, order.span_id);
    let stock = collector.span("GET /stock/{sku}");
    assert_eq!(stock.trace_id, order.trace_id);
    assert_eq!(stock.parent_span_id, check.span_id);

    // Each under its own service name; the API key went with every export.
    let services: Vec<String> = {
        let spans = collector.spans.lock().unwrap();
        ["GET /orders/{id}", "GET /stock/{sku}"]
            .iter()
            .map(|name| {
                spans
                    .iter()
                    .find(|(_, span)| span.name == *name)
                    .unwrap()
                    .0
                    .clone()
            })
            .collect()
    };
    assert_eq!(services, ["orders", "inventory"]);
    assert!(collector
        .keys
        .lock()
        .unwrap()
        .iter()
        .all(|key| key.as_deref() == Some("k-123")));

    // A 5xx is an error; a new trace starts when the caller sent none.
    let boom = collector.span("GET /boom");
    assert_eq!(boom.status.as_ref().unwrap().code, 2, "an error status");
    assert!(boom.parent_span_id.is_empty());
    assert_ne!(boom.trace_id, order.trace_id);
    // No route matched: the raw path is not used as a name.
    let unmatched = collector.span("GET");
    assert_eq!(
        attribute(&unmatched, "http.response.status_code"),
        Some(Any::IntValue(404))
    );
    assert_eq!(unmatched.status.as_ref().map_or(0, |status| status.code), 0);

    // Nothing recorded carries the query string.
    let everything = format!("{:?}", collector.spans.lock().unwrap());
    assert!(!everything.contains("hunter2") && !everything.contains("nowhere/123"));
    orders_telemetry.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_collector_that_is_down_does_not_slow_or_fail_requests() {
    // Nothing listens here.
    let closed = {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        format!("http://{}", listener.local_addr().unwrap())
    };
    let telemetry = Telemetry::builder("orders")
        .endpoint(closed)
        .export_timeout(Duration::from_millis(300))
        .build()
        .unwrap();
    let app = serve(
        Router::new()
            .middleware(telemetry.middleware())
            .get("/", |_req: Request| async { "ok" }),
    )
    .await;

    let http = HttpClient::new().unwrap();
    let started = std::time::Instant::now();
    for _ in 0..200 {
        assert_eq!(
            http.get(&app).send().await.unwrap().text().await.unwrap(),
            "ok"
        );
    }
    assert!(
        started.elapsed() < Duration::from_secs(5),
        "{:?}",
        started.elapsed()
    );
    // Shutting down gives up instead of hanging.
    tokio::time::timeout(Duration::from_secs(20), telemetry.shutdown())
        .await
        .unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn sampling_follows_the_caller() {
    let collector = Collector::default();
    let endpoint = collector.start().await;
    let telemetry = Telemetry::builder("quiet")
        .endpoint(endpoint)
        .sample_ratio(0.0)
        .build()
        .unwrap();
    let app = serve(
        Router::new()
            .middleware(telemetry.middleware())
            .get("/a", |_req: Request| async { "ok" })
            .get("/b", |_req: Request| async { "ok" })
            .get("/c", |_req: Request| async { "ok" }),
    )
    .await;
    let http = HttpClient::new().unwrap();
    // No caller: not recorded at ratio 0.
    http.get(&format!("{app}/a")).send().await.unwrap();
    // The caller records: so does this service.
    http.get(&format!("{app}/b"))
        .header(
            "traceparent",
            "00-4bf92f3577b34da6a3ce929d0e0e4736-00f067aa0ba902b7-01",
        )
        .send()
        .await
        .unwrap();
    // The caller does not.
    http.get(&format!("{app}/c"))
        .header(
            "traceparent",
            "00-4bf92f3577b34da6a3ce929d0e0e4736-00f067aa0ba902b7-00",
        )
        .send()
        .await
        .unwrap();
    telemetry.shutdown().await;
    let names: Vec<String> = collector
        .spans
        .lock()
        .unwrap()
        .iter()
        .map(|(_, span)| span.name.clone())
        .collect();
    assert_eq!(names, ["GET /b"]);
}
