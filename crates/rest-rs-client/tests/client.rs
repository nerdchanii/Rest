use std::time::Duration;

use rest_rs::middleware::trace_context;
use rest_rs::{trace, Json, Request, Router, StatusCode};
use rest_rs_client::HttpClient;
use serde_json::{json, Value};

/// Serve `router` on a free port; the address to call it at.
async fn serve(router: Router) -> String {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    tokio::spawn(async move {
        let app = router.build().unwrap();
        let _ = rest_rs::http::serve_with_shutdown(listener, app, std::future::pending()).await;
    });
    format!("http://{address}")
}

fn upstream() -> Router {
    Router::new()
        .get("/users/{id}", |req: Request| async move {
            Json(json!({
                "id": req.param::<String>("id").unwrap(),
                "traceparent": req.header("traceparent"),
                "agent": req.header("user-agent"),
                "q": req.uri.query(),
            }))
        })
        .post("/echo", |mut req: Request| async move {
            let body: Value = req.json().await?;
            Ok::<_, rest_rs::Error>(Json(body))
        })
        .get("/broken", |_req: Request| async {
            (StatusCode::INTERNAL_SERVER_ERROR, "secret stack trace")
        })
        .get("/slow", |_req: Request| async {
            tokio::time::sleep(Duration::from_secs(5)).await;
            "late"
        })
        .get("/big", |_req: Request| async { "x".repeat(100_000) })
        .get("/text", |_req: Request| async { "not json" })
}

#[tokio::test]
async fn calls_succeed_and_carry_json_queries_and_the_base_url() {
    let base = serve(upstream()).await;
    let http = HttpClient::builder()
        .base_url(format!("{base}/"))
        .build()
        .unwrap();

    let user: Value = http
        .get("/users/7")
        .query(&[("page", "2")])
        .send_json()
        .await
        .unwrap();
    assert_eq!(user["id"], "7");
    assert_eq!(user["q"], "page=2");
    assert!(user["agent"]
        .as_str()
        .unwrap()
        .starts_with("rest-rs-client/"));
    // Outside a request there is no trace to pass on.
    assert_eq!(user["traceparent"], Value::Null);

    let echoed: Value = http
        .post("echo")
        .json(&json!({"a": 1}))
        .send_json()
        .await
        .unwrap();
    assert_eq!(echoed, json!({"a": 1}));

    // A full URL ignores the base.
    let response = http.get(&format!("{base}/text")).send().await.unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    assert!(response
        .header("content-type")
        .unwrap()
        .starts_with("text/plain"));
    assert_eq!(response.text().await.unwrap(), "not json");
}

#[tokio::test]
async fn failures_become_gateway_errors_that_reveal_nothing() {
    let base = serve(upstream()).await;
    let http = HttpClient::builder()
        .timeout(Duration::from_millis(300))
        .max_response_bytes(1000)
        .build()
        .unwrap();

    // The status is there to inspect...
    let response = http.get(&format!("{base}/broken")).send().await.unwrap();
    assert_eq!(response.status(), StatusCode::INTERNAL_SERVER_ERROR);
    // ...and `success()` turns it into a 502 without the upstream's body.
    let error = http
        .get(&format!("{base}/broken?token=hunter2"))
        .send_json::<Value>()
        .await
        .unwrap_err();
    assert_eq!(error.status(), StatusCode::BAD_GATEWAY);
    assert_eq!(error.message(), "an upstream service failed");
    let logged = format!("{error:?}");
    assert!(
        logged.contains("/broken") && logged.contains("500"),
        "{logged}"
    );
    assert!(
        !logged.contains("hunter2") && !logged.contains("stack trace"),
        "{logged}"
    );

    let error = http
        .get(&format!("{base}/slow"))
        .send()
        .await
        .err()
        .unwrap();
    assert_eq!(error.status(), StatusCode::GATEWAY_TIMEOUT);
    // One call may take longer than the client's default.
    let error = http
        .get(&format!("{base}/slow?key=hunter2"))
        .timeout(Duration::from_millis(50))
        .send()
        .await
        .err()
        .unwrap();
    assert_eq!(error.status(), StatusCode::GATEWAY_TIMEOUT);
    assert!(!format!("{error:?}").contains("hunter2"));

    let error = http
        .get(&format!("{base}/big"))
        .send()
        .await
        .unwrap()
        .text()
        .await
        .unwrap_err();
    assert_eq!(error.status(), StatusCode::BAD_GATEWAY);
    assert!(format!("{error:?}").contains("larger than"));

    let error = http
        .get(&format!("{base}/text"))
        .send_json::<Value>()
        .await
        .unwrap_err();
    assert_eq!(error.status(), StatusCode::BAD_GATEWAY);

    // Nothing listening.
    let closed = {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        format!("http://{}", listener.local_addr().unwrap())
    };
    let error = http.get(&closed).send().await.err().unwrap();
    assert_eq!(error.status(), StatusCode::BAD_GATEWAY);
    let error = http.get("not a url").send().await.err().unwrap();
    assert_eq!(error.status(), StatusCode::BAD_GATEWAY);
}

#[tokio::test]
async fn the_trace_continues_in_the_service_called() {
    let base = serve(upstream()).await;
    let http = HttpClient::new().unwrap();

    // A service that calls the upstream while handling a request.
    let front = Router::new()
        .middleware(trace_context)
        .get("/", move |_req: Request| {
            let (http, base) = (http.clone(), base.clone());
            async move {
                let user: Value = http.get(&format!("{base}/users/1")).send_json().await?;
                let here = trace::current().unwrap();
                Ok::<_, rest_rs::Error>(Json(json!({
                    "here": here.header(),
                    "upstream": user["traceparent"],
                })))
            }
        });
    let front = serve(front).await;

    let caller = "00-4bf92f3577b34da6a3ce929d0e0e4736-00f067aa0ba902b7-01";
    let seen: Value = HttpClient::new()
        .unwrap()
        .get(&front)
        .header("traceparent", caller)
        .send_json()
        .await
        .unwrap();
    let here = seen["here"].as_str().unwrap();
    let upstream = seen["upstream"].as_str().unwrap();
    // The same trace, a span of this service's own, and the upstream is
    // told that span is its parent.
    assert!(
        here.starts_with("00-4bf92f3577b34da6a3ce929d0e0e4736-"),
        "{here}"
    );
    assert!(here.ends_with("-01"));
    assert_ne!(here, caller);
    assert_eq!(upstream, here);

    // Without a caller's header, a new trace starts and is still passed on.
    let seen: Value = HttpClient::new()
        .unwrap()
        .get(&front)
        .send_json()
        .await
        .unwrap();
    let (here, upstream) = (
        seen["here"].as_str().unwrap(),
        seen["upstream"].as_str().unwrap(),
    );
    assert_eq!(here, upstream);
    assert_ne!(&here[3..35], "4bf92f3577b34da6a3ce929d0e0e4736");
}
