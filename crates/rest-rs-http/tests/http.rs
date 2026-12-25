//! The core library on its own.

use std::time::Duration;

use rest_rs_http::middleware::{
    compression, concurrency_limit, cors, request_id, timeout, Cors, RequestId,
};
use rest_rs_http::sse::{self, Event};
use rest_rs_http::{header, stream, HeaderValue};
use rest_rs_http::{Json, Method, Next, Request, Response, Result, Router, StatusCode};
use serde::Deserialize;

#[derive(Deserialize)]
struct Login {
    user: String,
}

async fn hello(req: Request) -> Result<String> {
    let name: String = req.param("name")?;
    Ok(format!("hello, {name}"))
}

#[tokio::test]
async fn routes_params_and_nesting() {
    let api = Router::new().get("/hello/{name}", hello);
    let app = Router::new().nest("/api", api).build().unwrap();

    assert_eq!(
        app.handle(Request::get("/api/hello/ada")).await.body_text(),
        "hello, ada"
    );
    assert_eq!(
        app.handle(Request::get("/api/hello/ada/"))
            .await
            .body_text(),
        "hello, ada"
    );
    assert_eq!(
        app.handle(Request::get("/hello/ada")).await.status,
        StatusCode::NOT_FOUND
    );

    let res = app.handle(Request::post("/api/hello/ada")).await;
    assert_eq!(res.status, StatusCode::METHOD_NOT_ALLOWED);
    assert_eq!(res.headers["allow"], "GET");
}

#[tokio::test]
async fn head_uses_the_get_route_without_a_body() {
    let app = Router::new().get("/hello/{name}", hello).build().unwrap();
    let res = app.handle(Request::new(Method::HEAD, "/hello/ada")).await;
    assert_eq!(res.status, StatusCode::OK);
    assert!(res.body.is_empty());
}

async fn login(mut req: Request) -> Result<String> {
    let login: Login = req.form().await?;
    Ok(login.user)
}

#[tokio::test]
async fn form_bodies() {
    let app = Router::new().post("/login", login).build().unwrap();
    assert_eq!(
        app.handle(Request::post("/login").with_body("user=ada&x=1"))
            .await
            .body_text(),
        "ada"
    );
    assert_eq!(
        app.handle(Request::post("/login").with_body("nope=1"))
            .await
            .status,
        StatusCode::BAD_REQUEST
    );
}

#[tokio::test]
async fn middleware_run_in_order_and_see_unmatched_requests() {
    async fn tag(req: Request, next: Next) -> Response {
        let mut response = next.run(req).await;
        response.headers.insert("x-tagged", "yes".parse().unwrap());
        response
    }

    let app = Router::new()
        .middleware(tag)
        .get("/", |_req: Request| async { "ok" })
        .build()
        .unwrap();
    assert_eq!(
        app.handle(Request::get("/")).await.headers["x-tagged"],
        "yes"
    );
    let missing = app.handle(Request::get("/missing")).await;
    assert_eq!(missing.status, StatusCode::NOT_FOUND);
    assert_eq!(missing.headers["x-tagged"], "yes");
}

#[tokio::test]
async fn request_ids_are_kept_or_created() {
    let app = Router::new()
        .middleware(request_id)
        .get("/", |req: Request| async move {
            Json(req.extension::<RequestId>().map(|id| id.0.clone()))
        })
        .build()
        .unwrap();

    let res = app
        .handle(Request::get("/").with_header("x-request-id", "abc-123"))
        .await;
    assert_eq!(res.headers["x-request-id"], "abc-123");
    assert_eq!(res.body_text(), "\"abc-123\"");

    let first = app.handle(Request::get("/")).await.headers["x-request-id"].clone();
    let second = app.handle(Request::get("/")).await.headers["x-request-id"].clone();
    assert_ne!(first, second);
}

#[tokio::test]
async fn slow_requests_time_out() {
    let app = Router::new()
        .middleware(timeout(Duration::from_millis(20)))
        .get("/fast", |_req: Request| async { "ok" })
        .get("/slow", |_req: Request| async {
            tokio::time::sleep(Duration::from_secs(5)).await;
            "late"
        })
        .build()
        .unwrap();
    assert_eq!(
        app.handle(Request::get("/fast")).await.status,
        StatusCode::OK
    );
    assert_eq!(
        app.handle(Request::get("/slow")).await.status,
        StatusCode::SERVICE_UNAVAILABLE
    );
}

#[tokio::test]
async fn cors_allows_listed_origins_only() {
    let app = Router::new()
        .middleware(cors(Cors::new().allow_origin("https://app.example.com")))
        .get("/", |_req: Request| async { "ok" })
        .build()
        .unwrap();

    let res = app
        .handle(Request::get("/").with_header("origin", "https://app.example.com"))
        .await;
    assert_eq!(
        res.headers["access-control-allow-origin"],
        "https://app.example.com"
    );

    let res = app
        .handle(Request::get("/").with_header("origin", "https://evil.example.com"))
        .await;
    assert_eq!(res.body_text(), "ok");
    assert!(!res.headers.contains_key("access-control-allow-origin"));

    let preflight = Request::new(Method::OPTIONS, "/")
        .with_header("origin", "https://app.example.com")
        .with_header("access-control-request-method", "POST");
    let res = app.handle(preflight).await;
    assert_eq!(res.status, StatusCode::NO_CONTENT);
    assert!(res.headers["access-control-allow-methods"]
        .to_str()
        .unwrap()
        .contains("POST"));
}

#[test]
#[should_panic(expected = "cannot be combined")]
fn cors_refuses_any_origin_with_credentials() {
    let _ = cors(Cors::new().allow_any_origin().allow_credentials());
}

#[tokio::test]
async fn json_bodies_must_be_declared_as_json() {
    async fn name(mut req: Request) -> Result<String> {
        let login: Login = req.json().await?;
        Ok(login.user)
    }
    let app = Router::new().post("/", name).build().unwrap();
    let body = r#"{"user":"ada"}"#;

    for accepted in [
        "application/json",
        "application/json; charset=utf-8",
        "application/vnd.api+json",
    ] {
        let res = app
            .handle(
                Request::post("/")
                    .with_header("content-type", accepted)
                    .with_body(body),
            )
            .await;
        assert_eq!(res.body_text(), "ada", "{accepted}");
    }
    // No declaration at all is accepted (non-browser clients often omit it).
    assert_eq!(
        app.handle(Request::post("/").with_body(body))
            .await
            .body_text(),
        "ada"
    );

    // What a cross-site HTML form can send without a preflight is refused.
    for refused in [
        "text/plain",
        "application/x-www-form-urlencoded",
        "multipart/form-data; boundary=x",
    ] {
        let res = app
            .handle(
                Request::post("/")
                    .with_header("content-type", refused)
                    .with_body(body),
            )
            .await;
        assert_eq!(res.status, StatusCode::UNSUPPORTED_MEDIA_TYPE, "{refused}");
    }
}

#[tokio::test]
async fn streamed_bodies_arrive_in_order_and_end_when_the_sender_is_dropped() {
    async fn rows(_req: Request) -> Response {
        let (sender, body) = stream::channel(2);
        tokio::spawn(async move {
            for row in 0..5 {
                if sender.send(format!("row {row}\n")).await.is_err() {
                    break;
                }
            }
        });
        Response::stream(body)
    }
    let app = Router::new().get("/rows", rows).build().unwrap();

    let res = app.handle(Request::get("/rows")).await;
    assert!(res.is_streaming());
    assert!(res.body.is_empty());
    assert_eq!(
        res.into_bytes().await.unwrap(),
        "row 0\nrow 1\nrow 2\nrow 3\nrow 4\n"
    );

    // HEAD gets the headers only.
    let res = app.handle(Request::new(Method::HEAD, "/rows")).await;
    assert!(!res.is_streaming());
}

#[tokio::test]
async fn a_failed_stream_surfaces_as_an_error_not_a_short_body() {
    async fn broken(_req: Request) -> Response {
        let (sender, body) = stream::channel(2);
        tokio::spawn(async move {
            let _ = sender.send("partial").await;
            sender
                .fail(rest_rs_http::Error::internal("disk read failed"))
                .await;
        });
        Response::stream(body)
    }
    let app = Router::new().get("/", broken).build().unwrap();
    assert!(app
        .handle(Request::get("/"))
        .await
        .into_bytes()
        .await
        .is_err());
}

#[tokio::test]
async fn server_sent_events() {
    async fn feed(_req: Request) -> Response {
        let (events, response) = sse::channel(4);
        tokio::spawn(async move {
            let _ = events.send(Event::new("hello")).await;
            let _ = events
                .send(
                    Event::json(&serde_json::json!({ "n": 1 }))
                        .unwrap()
                        .event("count")
                        .id("1"),
                )
                .await;
        });
        response
    }
    let app = Router::new().get("/feed", feed).build().unwrap();

    let res = app.handle(Request::get("/feed")).await;
    assert_eq!(res.headers["content-type"], "text/event-stream");
    assert_eq!(res.headers["cache-control"], "no-cache");
    let body = res.into_bytes().await.unwrap();
    assert_eq!(
        body,
        "data: hello\n\nevent: count\nid: 1\ndata: {\"n\":1}\n\n"
    );
}

#[tokio::test(start_paused = true)]
async fn idle_event_streams_send_keep_alive_comments() {
    use futures_util::StreamExt;

    let (events, response) = sse::channel(1);
    let mut body =
        Box::pin(futures_util::stream::once(async { response }).then(|r| r.into_bytes()));
    let reader = tokio::spawn(async move { body.next().await });

    // Nothing is sent for 31 seconds: two keep-alives, then one event.
    tokio::time::sleep(Duration::from_secs(31)).await;
    events.send(Event::new("late")).await.unwrap();
    drop(events);

    let bytes = reader.await.unwrap().unwrap().unwrap();
    assert_eq!(bytes, ": keep-alive\n\n: keep-alive\n\ndata: late\n\n");
}

fn gunzip(bytes: &[u8]) -> String {
    use std::io::Read;
    let mut out = String::new();
    flate2::read::GzDecoder::new(bytes)
        .read_to_string(&mut out)
        .unwrap();
    out
}

#[tokio::test]
async fn compression_applies_only_where_it_helps() {
    async fn big_json(_req: Request) -> Json<Vec<String>> {
        Json(vec!["the same words again and again".to_owned(); 100])
    }
    async fn small(_req: Request) -> &'static str {
        "tiny"
    }
    async fn image(_req: Request) -> Response {
        Response::new(StatusCode::OK)
            .with_header(header::CONTENT_TYPE, HeaderValue::from_static("image/png"))
            .with_body(vec![7u8; 4096])
    }
    async fn events(_req: Request) -> Response {
        let (sender, response) = sse::channel(1);
        tokio::spawn(async move {
            let _ = sender.send(Event::new("x".repeat(4096))).await;
        });
        response
    }
    let app = Router::new()
        .middleware(compression)
        .get("/big", big_json)
        .get("/small", small)
        .get("/image", image)
        .get("/events", events)
        .build()
        .unwrap();
    let gzip = |path: &str| Request::get(path).with_header("accept-encoding", "gzip, br");

    let plain = app.handle(Request::get("/big")).await;
    assert!(!plain.headers.contains_key("content-encoding"));
    assert_eq!(
        plain.headers["vary"], "accept-encoding",
        "caches must know the body varies"
    );

    let res = app.handle(gzip("/big")).await;
    assert_eq!(res.headers["content-encoding"], "gzip");
    assert_eq!(res.headers["vary"], "accept-encoding");
    assert!(
        res.body.len() < plain.body.len() / 4,
        "{} vs {}",
        res.body.len(),
        plain.body.len()
    );
    assert_eq!(gunzip(&res.body), plain.body_text());

    let res = app
        .handle(Request::get("/big").with_header("accept-encoding", "gzip;q=0"))
        .await;
    assert!(!res.headers.contains_key("content-encoding"));

    for untouched in ["/small", "/image", "/events"] {
        let res = app.handle(gzip(untouched)).await;
        assert!(!res.headers.contains_key("content-encoding"), "{untouched}");
    }
}

#[tokio::test]
async fn large_bodies_are_compressed_too() {
    async fn huge(_req: Request) -> String {
        "lorem ipsum dolor sit amet ".repeat(20_000) // ~540 KiB, compressed off the worker thread
    }
    let app = Router::new()
        .middleware(compression)
        .get("/", huge)
        .build()
        .unwrap();
    let res = app
        .handle(Request::get("/").with_header("accept-encoding", "gzip"))
        .await;
    assert_eq!(res.headers["content-encoding"], "gzip");
    assert_eq!(gunzip(&res.body).len(), 27 * 20_000);
}

#[tokio::test]
async fn excess_requests_are_refused_instead_of_piling_up() {
    use std::sync::Arc;
    use tokio::sync::Notify;

    let release = Arc::new(Notify::new());
    let entered = Arc::new(tokio::sync::Semaphore::new(0));
    let (gate, arrived) = (release.clone(), entered.clone());
    let app = Router::new()
        .middleware(concurrency_limit(2))
        .get("/work", move |_req: Request| {
            let (gate, arrived) = (gate.clone(), arrived.clone());
            async move {
                arrived.add_permits(1);
                gate.notified().await;
                "done"
            }
        })
        .build()
        .unwrap();

    // Two requests occupy both slots.
    let first = tokio::spawn({
        let app = app.clone();
        async move { app.handle(Request::get("/work")).await }
    });
    let second = tokio::spawn({
        let app = app.clone();
        async move { app.handle(Request::get("/work")).await }
    });
    let _both_inside = entered.acquire_many(2).await.unwrap();

    // The third is refused at once, with a hint to retry.
    let refused = app.handle(Request::get("/work")).await;
    assert_eq!(refused.status, StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(refused.headers["retry-after"], "1");

    // Once the slots free up, requests are admitted again.
    release.notify_waiters();
    assert_eq!(first.await.unwrap().body_text(), "done");
    assert_eq!(second.await.unwrap().body_text(), "done");
    let admitted = tokio::spawn({
        let app = app.clone();
        async move { app.handle(Request::get("/work")).await }
    });
    entered.acquire().await.unwrap().forget();
    release.notify_waiters();
    assert_eq!(admitted.await.unwrap().status, StatusCode::OK);
}

#[tokio::test(flavor = "current_thread")]
async fn blocking_work_does_not_stall_other_requests() {
    use rest_rs_http::blocking;

    async fn slow(_req: Request) -> Result<&'static str> {
        blocking(|| std::thread::sleep(Duration::from_millis(300))).await?;
        Ok("slow")
    }
    async fn panics(_req: Request) -> Result<&'static str> {
        blocking(|| panic!("worker blew up")).await?;
        Ok("unreachable")
    }
    let app = Router::new()
        .get("/slow", slow)
        .get("/fast", |_req: Request| async { "fast" })
        .get("/panics", panics)
        .build()
        .unwrap();

    // Even with a single worker thread, the fast request finishes while the
    // slow one is still sleeping on the blocking pool.
    let slow = tokio::spawn({
        let app = app.clone();
        async move { app.handle(Request::get("/slow")).await }
    });
    tokio::time::sleep(Duration::from_millis(20)).await;
    let started = std::time::Instant::now();
    assert_eq!(app.handle(Request::get("/fast")).await.body_text(), "fast");
    assert!(
        started.elapsed() < Duration::from_millis(150),
        "{:?}",
        started.elapsed()
    );
    assert_eq!(slow.await.unwrap().body_text(), "slow");

    let res = app.handle(Request::get("/panics")).await;
    assert_eq!(res.status, StatusCode::INTERNAL_SERVER_ERROR);
    assert!(!res.body_text().contains("blew up"));
}
