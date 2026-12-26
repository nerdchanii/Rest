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
    // No declaration at all is refused too: a cross-site `fetch` in
    // `no-cors` mode can send a body without a content type.
    let res = app.handle(Request::post("/").with_body(body)).await;
    assert_eq!(res.status, StatusCode::UNSUPPORTED_MEDIA_TYPE);
    // An empty body is simply not JSON.
    assert_eq!(
        app.handle(Request::post("/")).await.status,
        StatusCode::BAD_REQUEST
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

// ------------------------------------------------- cookies, auth, helpers

#[tokio::test]
async fn cookies_round_trip_between_response_and_request() {
    use rest_rs_http::{Cookie, SameSite};

    async fn login(_req: Request) -> Response {
        Response::redirect("/me")
            .with_cookie(
                Cookie::new("session", "id with spaces; and=symbols")
                    .max_age(Duration::from_secs(60)),
            )
            .with_cookie(
                Cookie::new("theme", "dark")
                    .http_only(false)
                    .same_site(SameSite::Strict),
            )
    }
    async fn me(req: Request) -> Result<String> {
        req.cookie("session")
            .ok_or_else(|| rest_rs_http::Error::unauthorized("sign in first"))
    }
    async fn logout(_req: Request) -> Response {
        Response::no_content().with_cookie(Cookie::removal("session"))
    }
    let app = Router::new()
        .post("/login", login)
        .get("/me", me)
        .post("/logout", logout)
        .build()
        .unwrap();

    let res = app.handle(Request::post("/login")).await;
    assert_eq!(res.status, StatusCode::SEE_OTHER);
    assert_eq!(res.headers["location"], "/me");
    let cookies: Vec<&str> = res
        .headers
        .get_all("set-cookie")
        .iter()
        .map(|v| v.to_str().unwrap())
        .collect();
    assert_eq!(cookies.len(), 2, "one set-cookie header per cookie");
    assert!(
        cookies[0].ends_with("; Path=/; Max-Age=60; HttpOnly; Secure; SameSite=Lax"),
        "{}",
        cookies[0]
    );
    assert_eq!(cookies[1], "theme=dark; Path=/; Secure; SameSite=Strict");

    // The browser sends back `name=value` pairs.
    let pair = cookies[0].split(';').next().unwrap();
    let res = app
        .handle(Request::get("/me").with_header("cookie", &format!("theme=dark; {pair}")))
        .await;
    assert_eq!(res.body_text(), "id with spaces; and=symbols");
    assert_eq!(
        app.handle(Request::get("/me")).await.status,
        StatusCode::UNAUTHORIZED
    );

    let res = app.handle(Request::post("/logout")).await;
    assert_eq!(res.status, StatusCode::NO_CONTENT);
    assert!(res.headers["set-cookie"]
        .to_str()
        .unwrap()
        .contains("Max-Age=0"));
}

#[tokio::test]
async fn bearer_tokens_and_response_helpers() {
    let with_auth = |value: &str| Request::get("/").with_header("authorization", value);
    assert_eq!(with_auth("Bearer abc.def").bearer_token(), Some("abc.def"));
    assert_eq!(with_auth("bearer abc").bearer_token(), Some("abc"));
    assert_eq!(with_auth("Basic dXNlcg==").bearer_token(), None);
    assert_eq!(with_auth("Bearer ").bearer_token(), None);
    assert_eq!(Request::get("/").bearer_token(), None);

    let res = Response::html("<h1>hi</h1>");
    assert_eq!(res.headers["content-type"], "text/html; charset=utf-8");

    let res = Response::created("/todos/7", &serde_json::json!({ "id": 7 }));
    assert_eq!(res.status, StatusCode::CREATED);
    assert_eq!(res.headers["location"], "/todos/7");
    assert_eq!(res.body_text(), r#"{"id":7}"#);

    assert_eq!(
        Response::redirect_permanent("/new").status,
        StatusCode::PERMANENT_REDIRECT
    );
    // A location that would split the header is refused, not sent.
    let res = Response::redirect("/a\r\nset-cookie: forged=1");
    assert_eq!(res.status, StatusCode::INTERNAL_SERVER_ERROR);
    assert!(!res.headers.contains_key("location"));
}

#[tokio::test]
async fn fallback_replaces_the_default_404_only() {
    let app = Router::new()
        .middleware(request_id)
        .get("/known", |_req: Request| async { "known" })
        .fallback(|req: Request| async move {
            (StatusCode::NOT_FOUND, format!("nothing at {}", req.path()))
        })
        .build()
        .unwrap();

    let res = app.handle(Request::get("/missing/page")).await;
    assert_eq!(res.status, StatusCode::NOT_FOUND);
    assert_eq!(res.body_text(), "nothing at /missing/page");
    assert!(
        res.headers.contains_key("x-request-id"),
        "middleware wraps the fallback"
    );

    assert_eq!(
        app.handle(Request::get("/known")).await.body_text(),
        "known"
    );
    assert_eq!(
        app.handle(Request::post("/known")).await.status,
        StatusCode::METHOD_NOT_ALLOWED
    );
}

// ------------------------------------------------------- security, limits

#[tokio::test]
async fn security_headers_are_added_without_overriding_the_handler() {
    use rest_rs_http::middleware::security_headers;

    async fn framed(_req: Request) -> Response {
        Response::text("embeddable").with_header(
            header::X_FRAME_OPTIONS,
            HeaderValue::from_static("SAMEORIGIN"),
        )
    }
    let app = Router::new()
        .middleware(security_headers)
        .get("/", |_req: Request| async { "ok" })
        .get("/framed", framed)
        .build()
        .unwrap();

    let res = app.handle(Request::get("/")).await;
    assert_eq!(res.headers["x-content-type-options"], "nosniff");
    assert_eq!(res.headers["x-frame-options"], "DENY");
    assert_eq!(res.headers["referrer-policy"], "no-referrer");
    assert_eq!(res.headers["cross-origin-resource-policy"], "same-origin");
    assert!(res.headers["strict-transport-security"]
        .to_str()
        .unwrap()
        .starts_with("max-age=31536000"));

    assert_eq!(
        app.handle(Request::get("/framed")).await.headers["x-frame-options"],
        "SAMEORIGIN"
    );
    // Error responses are covered too.
    assert_eq!(
        app.handle(Request::get("/missing")).await.headers["x-content-type-options"],
        "nosniff"
    );
}

#[tokio::test(start_paused = true)]
async fn rate_limit_counts_per_client_and_resets_after_the_window() {
    use rest_rs_http::middleware::{rate_limit, RateLimit};

    let app = Router::new()
        .middleware(rate_limit(RateLimit::new(2, Duration::from_secs(60))))
        .get("/", |_req: Request| async { "ok" })
        .build()
        .unwrap();
    let from = |ip: &str| Request::get("/").with_remote_addr(format!("{ip}:5000").parse().unwrap());

    let res = app.handle(from("10.0.0.1")).await;
    assert_eq!(res.status, StatusCode::OK);
    assert_eq!(res.headers["x-ratelimit-limit"], "2");
    assert_eq!(res.headers["x-ratelimit-remaining"], "1");
    assert_eq!(
        app.handle(from("10.0.0.1")).await.headers["x-ratelimit-remaining"],
        "0"
    );

    tokio::time::advance(Duration::from_secs(20)).await;
    let res = app.handle(from("10.0.0.1")).await;
    assert_eq!(res.status, StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(res.headers["retry-after"], "40");
    assert_eq!(res.headers["x-ratelimit-remaining"], "0");

    // Another client is unaffected.
    assert_eq!(app.handle(from("10.0.0.2")).await.status, StatusCode::OK);

    // A new window starts once the first one has passed.
    tokio::time::advance(Duration::from_secs(41)).await;
    assert_eq!(app.handle(from("10.0.0.1")).await.status, StatusCode::OK);
}

#[tokio::test]
async fn rate_limit_can_identify_clients_by_proxy_header_or_custom_key() {
    use rest_rs_http::middleware::{rate_limit, RateLimit};

    let behind_proxy = Router::new()
        .middleware(rate_limit(
            RateLimit::new(1, Duration::from_secs(60)).behind_proxy(),
        ))
        .get("/", |_req: Request| async { "ok" })
        .build()
        .unwrap();
    // The client controls everything but the last entry, which the proxy appends.
    let via = |forwarded: &str| Request::get("/").with_header("x-forwarded-for", forwarded);
    assert_eq!(
        behind_proxy
            .handle(via("1.1.1.1, 203.0.113.9"))
            .await
            .status,
        StatusCode::OK
    );
    assert_eq!(
        behind_proxy
            .handle(via("9.9.9.9, 203.0.113.9"))
            .await
            .status,
        StatusCode::TOO_MANY_REQUESTS,
        "a forged first entry must not grant a fresh allowance"
    );
    assert_eq!(
        behind_proxy
            .handle(via("1.1.1.1, 203.0.113.10"))
            .await
            .status,
        StatusCode::OK
    );

    let by_key = Router::new()
        .middleware(rate_limit(
            RateLimit::new(1, Duration::from_secs(60))
                .by(|req| req.header("x-api-key").map(str::to_owned)),
        ))
        .get("/", |_req: Request| async { "ok" })
        .build()
        .unwrap();
    let key = |key: &str| Request::get("/").with_header("x-api-key", key);
    assert_eq!(by_key.handle(key("a")).await.status, StatusCode::OK);
    assert_eq!(
        by_key.handle(key("a")).await.status,
        StatusCode::TOO_MANY_REQUESTS
    );
    assert_eq!(by_key.handle(key("b")).await.status, StatusCode::OK);
}

// ------------------------------------------------------------------ files

/// A fresh directory under the system temp dir, removed on drop.
struct TempDir(std::path::PathBuf);

impl TempDir {
    fn new(name: &str) -> Self {
        let path = std::env::temp_dir().join(format!("rest-rs-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&path);
        std::fs::create_dir_all(&path).unwrap();
        Self(path)
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[tokio::test]
async fn static_files_are_served_and_cannot_escape_the_directory() {
    use rest_rs_http::files;

    let temp = TempDir::new("files");
    let public = temp.0.join("public");
    std::fs::create_dir_all(public.join("css")).unwrap();
    std::fs::write(public.join("index.html"), "<h1>home</h1>").unwrap();
    std::fs::write(public.join("css/site.css"), "body { margin: 0 }").unwrap();
    std::fs::write(public.join(".env"), "SECRET=1").unwrap();
    std::fs::write(public.join("big.bin"), vec![7u8; 300_000]).unwrap();
    std::fs::write(temp.0.join("secret.txt"), "outside the root").unwrap();
    #[cfg(unix)]
    std::os::unix::fs::symlink(temp.0.join("secret.txt"), public.join("link.txt")).unwrap();

    let app = Router::new()
        .get("/assets/{*path}", files::dir(&public))
        .build()
        .unwrap();

    let res = app.handle(Request::get("/assets/css/site.css")).await;
    assert_eq!(res.status, StatusCode::OK);
    assert_eq!(res.headers["content-type"], "text/css; charset=utf-8");
    assert_eq!(res.headers["content-length"], "18");
    assert_eq!(res.into_bytes().await.unwrap(), "body { margin: 0 }");

    // Larger than one chunk: streamed in pieces, complete on arrival.
    let res = app.handle(Request::get("/assets/big.bin")).await;
    assert!(res.is_streaming());
    assert_eq!(res.headers["content-type"], "application/octet-stream");
    assert_eq!(res.into_bytes().await.unwrap().len(), 300_000);

    // HEAD keeps the headers and sends no body.
    let res = app
        .handle(Request::new(Method::HEAD, "/assets/big.bin"))
        .await;
    assert_eq!(res.headers["content-length"], "300000");
    assert!(res.into_bytes().await.unwrap().is_empty());

    for blocked in [
        "/assets/missing.txt",
        "/assets/.env",
        "/assets/../secret.txt",
        "/assets/%2e%2e/secret.txt",
        "/assets/css/..%2f..%2fsecret.txt",
        "/assets/link.txt",
    ] {
        let res = app.handle(Request::get(blocked)).await;
        assert_eq!(res.status, StatusCode::NOT_FOUND, "{blocked}");
    }

    // A single file, and a directory's index.html.
    let res = files::file(public.join("index.html")).await.unwrap();
    assert_eq!(res.headers["content-type"], "text/html; charset=utf-8");
    assert_eq!(res.into_bytes().await.unwrap(), "<h1>home</h1>");
    assert!(
        files::file(&public).await.is_err(),
        "a directory is not a file"
    );

    let nested = Router::new()
        .get("/{*path}", files::dir(&temp.0))
        .build()
        .unwrap();
    let res = nested.handle(Request::get("/public")).await;
    assert_eq!(res.into_bytes().await.unwrap(), "<h1>home</h1>");
}

// ----------------------------------------------------- uploads, body stream

fn multipart_body(boundary: &str, parts: &[(&str, Option<&str>, &[u8])]) -> Vec<u8> {
    let mut body = Vec::new();
    for (name, file_name, content) in parts {
        body.extend_from_slice(
            format!("--{boundary}\r\ncontent-disposition: form-data; name=\"{name}\"").as_bytes(),
        );
        if let Some(file_name) = file_name {
            body.extend_from_slice(
                format!("; filename=\"{file_name}\"\r\ncontent-type: application/octet-stream")
                    .as_bytes(),
            );
        }
        body.extend_from_slice(b"\r\n\r\n");
        body.extend_from_slice(content);
        body.extend_from_slice(b"\r\n");
    }
    body.extend_from_slice(format!("--{boundary}--\r\n").as_bytes());
    body
}

#[tokio::test]
async fn multipart_uploads_are_read_field_by_field() {
    async fn upload(mut req: Request) -> Result<String> {
        let mut form = req.multipart(64 * 1024)?;
        let mut seen = Vec::new();
        while let Some(mut field) = form.next_field().await? {
            if field.file_name().is_some() {
                let label = format!("{}={}", field.name(), field.file_name().unwrap());
                let content_type = field.content_type().unwrap_or("").to_owned();
                let mut size = 0;
                while let Some(chunk) = field.chunk().await? {
                    size += chunk.len();
                }
                seen.push(format!("{label}({content_type},{size})"));
            } else {
                seen.push(format!(
                    "{}={}",
                    field.name().to_owned(),
                    field.text().await?
                ));
            }
        }
        Ok(seen.join(" "))
    }
    let app = Router::new().post("/upload", upload).build().unwrap();
    let post = |body: Vec<u8>| {
        Request::post("/upload")
            .with_header("content-type", "multipart/form-data; boundary=XyZ")
            .with_body(body)
    };

    let photo = vec![9u8; 20_000];
    let body = multipart_body(
        "XyZ",
        &[
            ("title", None, "휴가 사진".as_bytes()),
            ("photo", Some("a.png"), &photo),
        ],
    );
    let res = app.handle(post(body)).await;
    assert_eq!(
        res.body_text(),
        "title=휴가 사진 photo=a.png(application/octet-stream,20000)"
    );

    // Over the limit given to `multipart`, even though it fits the router's body limit.
    let too_big = vec![1u8; 100_000];
    let res = app
        .handle(post(multipart_body(
            "XyZ",
            &[("photo", Some("big.bin"), &too_big)],
        )))
        .await;
    assert_eq!(res.status, StatusCode::PAYLOAD_TOO_LARGE);

    let res = app
        .handle(Request::post("/upload").with_json(&serde_json::json!({})))
        .await;
    assert_eq!(res.status, StatusCode::UNSUPPORTED_MEDIA_TYPE);

    let res = app.handle(post(b"--XyZ\r\nnot a part".to_vec())).await;
    assert_eq!(res.status, StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn request_bodies_can_be_read_as_a_stream() {
    use futures_util::StreamExt;

    async fn count(mut req: Request) -> Result<String> {
        let mut body = std::pin::pin!(req.body_stream(10));
        let mut total = 0;
        while let Some(chunk) = body.next().await {
            total += chunk?.len();
        }
        Ok(total.to_string())
    }
    let app = Router::new().post("/", count).build().unwrap();
    assert_eq!(
        app.handle(Request::post("/").with_body("12345"))
            .await
            .body_text(),
        "5"
    );
    assert_eq!(app.handle(Request::post("/")).await.body_text(), "0");
    let res = app
        .handle(Request::post("/").with_body("12345678901"))
        .await;
    assert_eq!(res.status, StatusCode::PAYLOAD_TOO_LARGE);
}

// --------------------------------------------------- file caching and ranges

#[tokio::test]
async fn files_support_conditional_and_range_requests() {
    use rest_rs_http::files;

    let temp = TempDir::new("ranges");
    std::fs::write(temp.0.join("data.txt"), "0123456789").unwrap();
    let app = Router::new()
        .get("/{*path}", files::dir(&temp.0))
        .build()
        .unwrap();
    let get = |headers: &[(&'static str, &str)]| {
        headers
            .iter()
            .fold(Request::get("/data.txt"), |req, (name, value)| {
                req.with_header(name, value)
            })
    };

    let res = app.handle(get(&[])).await;
    assert_eq!(res.status, StatusCode::OK);
    assert_eq!(res.headers["accept-ranges"], "bytes");
    let etag = res.headers["etag"].to_str().unwrap().to_owned();
    let modified = res.headers["last-modified"].to_str().unwrap().to_owned();
    assert!(etag.starts_with("W/\""), "{etag}");

    // The client's copy is current: no body is sent again.
    for validator in [
        ("if-none-match", etag.as_str()),
        ("if-modified-since", modified.as_str()),
    ] {
        let res = app.handle(get(&[validator])).await;
        assert_eq!(res.status, StatusCode::NOT_MODIFIED, "{validator:?}");
        assert_eq!(res.headers["etag"], etag.as_str());
        assert!(res.into_bytes().await.unwrap().is_empty());
    }
    assert_eq!(
        app.handle(get(&[("if-none-match", "W/\"stale\"")]))
            .await
            .status,
        StatusCode::OK
    );
    assert_eq!(
        app.handle(get(&[(
            "if-modified-since",
            "Thu, 01 Jan 1970 00:00:00 GMT"
        )]))
        .await
        .status,
        StatusCode::OK
    );

    for (range, expected, content_range) in [
        ("bytes=2-5", "2345", "bytes 2-5/10"),
        ("bytes=7-", "789", "bytes 7-9/10"),
        ("bytes=-3", "789", "bytes 7-9/10"),
        ("bytes=8-100", "89", "bytes 8-9/10"),
    ] {
        let res = app.handle(get(&[("range", range)])).await;
        assert_eq!(res.status, StatusCode::PARTIAL_CONTENT, "{range}");
        assert_eq!(res.headers["content-range"], content_range);
        assert_eq!(
            res.headers["content-length"],
            expected.len().to_string().as_str()
        );
        assert_eq!(res.into_bytes().await.unwrap(), expected, "{range}");
    }

    let res = app.handle(get(&[("range", "bytes=10-")])).await;
    assert_eq!(res.status, StatusCode::RANGE_NOT_SATISFIABLE);
    assert_eq!(res.headers["content-range"], "bytes */10");

    // Several ranges at once are answered with the whole file.
    let res = app.handle(get(&[("range", "bytes=0-1,4-5")])).await;
    assert_eq!(res.status, StatusCode::OK);
    assert_eq!(res.into_bytes().await.unwrap(), "0123456789");
}

// ------------------------------------------------------- health and metrics

#[tokio::test]
async fn health_reports_are_up_only_when_every_check_passes() {
    use rest_rs_http::health::Report;
    use rest_rs_http::IntoResponse;

    let res = Report::new().into_response();
    assert_eq!(res.status, StatusCode::OK);
    assert_eq!(res.body_text(), r#"{"checks":{},"status":"up"}"#);

    let res = Report::new()
        .check("database", Ok::<_, String>(()))
        .check("cache", Ok::<_, String>(1))
        .into_response();
    assert_eq!(res.status, StatusCode::OK);
    assert_eq!(res.headers["cache-control"], "no-store");

    let res = Report::new()
        .check("database", Err::<(), _>("password for user app rejected"))
        .check("cache", Ok::<_, String>(()))
        .into_response();
    assert_eq!(res.status, StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(
        res.body_text(),
        r#"{"checks":{"cache":"up","database":"down"},"status":"down"}"#
    );
    assert!(
        !res.body_text().contains("password"),
        "failure details stay in the logs"
    );
}

#[tokio::test]
async fn metrics_are_labelled_by_route_pattern() {
    use rest_rs_http::metrics::Metrics;

    async fn find(req: Request) -> Result<String> {
        let id: u32 = req.param("id")?;
        Ok(format!("{id} via {}", req.route().unwrap_or("?")))
    }
    let metrics = Metrics::new();
    let app = Router::new()
        .middleware(metrics.middleware())
        .get("/todos/{id}", find)
        .get("/metrics", metrics.handler())
        .build()
        .unwrap();

    assert_eq!(
        app.handle(Request::get("/todos/1")).await.body_text(),
        "1 via /todos/{id}"
    );
    app.handle(Request::get("/todos/2")).await;
    app.handle(Request::get("/todos/not-a-number")).await;
    app.handle(Request::get("/nowhere/1")).await;
    app.handle(Request::get("/nowhere/2")).await;
    app.handle(Request::new(
        Method::from_bytes(b"BREW").unwrap(),
        "/todos/1",
    ))
    .await;

    let res = app.handle(Request::get("/metrics")).await;
    assert!(res.headers["content-type"]
        .to_str()
        .unwrap()
        .starts_with("text/plain; version=0.0.4"));
    let text = res.body_text();
    for line in [
        r#"http_requests_total{method="GET",route="/todos/{id}",status="200"} 2"#,
        r#"http_requests_total{method="GET",route="/todos/{id}",status="400"} 1"#,
        r#"http_requests_total{method="GET",route="unmatched",status="404"} 2"#,
        r#"http_requests_total{method="OTHER",route="unmatched",status="405"} 1"#,
        r#"http_request_duration_seconds_bucket{method="GET",route="/todos/{id}",le="+Inf"} 3"#,
        r#"http_request_duration_seconds_count{method="GET",route="/todos/{id}"} 3"#,
        // The request for /metrics itself is still being handled.
        "http_requests_in_flight 1",
    ] {
        assert!(text.contains(line), "missing `{line}` in:\n{text}");
    }
    assert!(
        !text.contains("/todos/1"),
        "raw paths must not become labels"
    );
}

#[tokio::test]
async fn applications_define_their_own_counters_and_gauges() {
    let metrics = rest_rs_http::metrics::Metrics::new();
    let orders = metrics.counter("orders_created_total", "Orders created.");
    orders.inc();
    orders.add(2);
    orders.with(&[("plan", "pro")]).inc();
    orders.with(&[("plan", "say \"hi\"")]).inc();
    // The same name is the same counter.
    metrics.counter("orders_created_total", "ignored").inc();
    assert_eq!(orders.get(), 4);

    let queue = metrics.gauge("queue length", "Jobs waiting.");
    queue.set(10);
    queue.dec();
    assert_eq!(queue.get(), 9);

    let text = metrics.render();
    for line in [
        "# HELP orders_created_total Orders created.",
        "# TYPE orders_created_total counter",
        "orders_created_total 4",
        "orders_created_total{plan=\"pro\"} 1",
        "orders_created_total{plan=\"say \\\"hi\\\"\"} 1",
        "# TYPE queue_length gauge",
        "queue_length 9",
    ] {
        assert!(
            text.lines().any(|l| l == line),
            "missing `{line}` in:\n{text}"
        );
    }
}
