//! `rest_rs_otel::span` without anything injected. Its own process: the
//! exporter it uses is process-wide.

use std::sync::{Arc, Mutex};

use rest_rs::{Request, Router, StatusCode};
use rest_rs_otel::Telemetry;

#[tokio::test(flavor = "multi_thread")]
async fn spans_need_no_injection_and_work_without_telemetry() {
    // Before any exporter exists, the work simply runs.
    assert_eq!(rest_rs_otel::span("early", async { 1 }).await, 1);

    let exports = Arc::new(Mutex::new(Vec::new()));
    let received = exports.clone();
    let collector = Router::new().post("/v1/traces", move |mut req: Request| {
        let received = received.clone();
        async move {
            let body = req.bytes().await?;
            received.lock().unwrap().push(body);
            Ok::<_, rest_rs::Error>(StatusCode::OK)
        }
    });
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move {
        let app = collector.build().unwrap();
        let _ = rest_rs::http::serve_with_shutdown(listener, app, std::future::pending()).await;
    });

    let telemetry = Telemetry::builder("jobs")
        .endpoint(endpoint)
        .build()
        .unwrap();
    assert_eq!(rest_rs_otel::span("nightly report", async { 2 }).await, 2);
    telemetry.shutdown().await;

    let exports = exports.lock().unwrap();
    let sent = exports
        .iter()
        .any(|body| body.windows(14).any(|window| window == b"nightly report"));
    assert!(sent, "the span was exported");
}
