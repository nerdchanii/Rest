//! Bugs found in review, each pinned by a test.

use std::path::PathBuf;
use std::time::Duration;

use rest_rs_http::middleware::{compression, rate_limit, RateLimit};
use rest_rs_http::sse::Event;
use rest_rs_http::{files, Json, Request, Result, Router, StatusCode};

struct TempDir(PathBuf);

impl TempDir {
    fn new(name: &str) -> Self {
        let path =
            std::env::temp_dir().join(format!("rest-rs-regress-{name}-{}", std::process::id()));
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

#[cfg(unix)]
#[tokio::test]
async fn a_symlinked_index_cannot_leave_the_served_directory() {
    let dir = TempDir::new("symlink");
    let public = dir.0.join("public");
    std::fs::create_dir_all(public.join("evil")).unwrap();
    std::fs::create_dir_all(public.join("fine")).unwrap();
    std::fs::write(dir.0.join("secret.txt"), "top secret").unwrap();
    std::fs::write(public.join("real.html"), "inside").unwrap();
    std::os::unix::fs::symlink(dir.0.join("secret.txt"), public.join("evil/index.html")).unwrap();
    std::os::unix::fs::symlink(public.join("real.html"), public.join("fine/index.html")).unwrap();

    let app = Router::new()
        .get("/assets/{*path}", files::dir(&public))
        .build()
        .unwrap();
    let res = app.handle(Request::get("/assets/evil")).await;
    assert_eq!(res.status, StatusCode::NOT_FOUND);
    // A symlink that stays inside the directory is still served.
    let res = app.handle(Request::get("/assets/fine")).await;
    assert_eq!(res.into_bytes().await.unwrap(), "inside");
}

#[tokio::test]
async fn a_catch_all_route_also_answers_its_bare_prefix() {
    let dir = TempDir::new("root-index");
    std::fs::write(dir.0.join("index.html"), "home").unwrap();
    let app = Router::new()
        .get("/assets/{*path}", files::dir(&dir.0))
        .get("/echo/{*rest}", |req: Request| async move {
            req.param::<String>("rest")
        })
        // A route for the prefix itself wins over the catch-all.
        .get("/own/{*rest}", |_req: Request| async { "catch-all" })
        .get("/own", |_req: Request| async { "explicit" })
        .build()
        .unwrap();
    for path in ["/assets", "/assets/"] {
        let res = app.handle(Request::get(path)).await;
        assert_eq!(res.into_bytes().await.unwrap(), "home", "{path}");
    }
    assert_eq!(app.handle(Request::get("/echo")).await.body_text(), "");
    assert_eq!(
        app.handle(Request::get("/echo/a/b")).await.body_text(),
        "a/b"
    );
    assert_eq!(
        app.handle(Request::get("/own")).await.body_text(),
        "explicit"
    );
}

#[tokio::test]
async fn if_range_with_a_stale_validator_sends_the_whole_file() {
    let dir = TempDir::new("if-range");
    std::fs::write(dir.0.join("data.txt"), "0123456789").unwrap();
    let app = Router::new()
        .get("/{*path}", files::dir(&dir.0))
        .build()
        .unwrap();

    let first = app.handle(Request::get("/data.txt")).await;
    let modified = first.headers["last-modified"].to_str().unwrap().to_owned();

    let partial = |if_range: &str| {
        Request::get("/data.txt")
            .with_header("range", "bytes=1-2")
            .with_header("if-range", if_range)
    };
    let res = app.handle(partial(&modified)).await;
    assert_eq!(res.status, StatusCode::PARTIAL_CONTENT);
    assert_eq!(res.into_bytes().await.unwrap(), "12");

    for stale in ["\"some-other-version\"", "Wed, 21 Oct 2015 07:28:00 GMT"] {
        let res = app.handle(partial(stale)).await;
        assert_eq!(res.status, StatusCode::OK, "{stale}");
        assert_eq!(res.into_bytes().await.unwrap(), "0123456789");
    }
}

#[tokio::test]
async fn event_data_cannot_start_new_fields_with_a_carriage_return() {
    let (events, response) = rest_rs_http::sse::channel(1);
    tokio::spawn(async move {
        let _ = events
            .send(Event::new("hello\rid: forged\r\nevent: admin\nlast"))
            .await;
    });
    let wire = String::from_utf8(response.into_bytes().await.unwrap().to_vec()).unwrap();
    assert_eq!(
        wire,
        "data: hello\ndata: id: forged\ndata: event: admin\ndata: last\n\n"
    );
}

#[tokio::test]
async fn an_explicit_refusal_of_gzip_beats_the_wildcard() {
    async fn big(_req: Request) -> Json<Vec<&'static str>> {
        Json(vec!["the same words again and again"; 200])
    }
    let app = Router::new()
        .middleware(compression)
        .get("/", big)
        .build()
        .unwrap();
    for refused in ["gzip;q=0, *", "identity, gzip;q=0.0, *;q=0.5", "br"] {
        let res = app
            .handle(Request::get("/").with_header("accept-encoding", refused))
            .await;
        assert!(!res.headers.contains_key("content-encoding"), "{refused}");
    }
    for accepted in ["gzip", "*", "br, *;q=0.1", "gzip;q=0.5, *;q=0"] {
        let res = app
            .handle(Request::get("/").with_header("accept-encoding", accepted))
            .await;
        assert_eq!(res.headers["content-encoding"], "gzip", "{accepted}");
    }
}

#[tokio::test]
async fn head_reports_the_length_get_would_send() {
    let app = Router::new()
        .get("/", |_req: Request| async { "hello" })
        .build()
        .unwrap();
    let res = app
        .handle(Request::new(rest_rs_http::Method::HEAD, "/"))
        .await;
    assert_eq!(res.headers["content-length"], "5");
    assert!(res.body.is_empty());
}

#[tokio::test]
async fn hand_built_requests_obey_the_body_limit_and_take_any_header_case() {
    async fn echo(mut req: Request) -> Result<String> {
        let kind = req.header("content-type").unwrap_or("none").to_owned();
        Ok(format!("{kind} {}", req.bytes().await?.len()))
    }
    let app = Router::new()
        .body_limit(10)
        .post("/", echo)
        .build()
        .unwrap();
    let res = app
        .handle(Request::post("/").with_body(vec![b'x'; 100]))
        .await;
    assert_eq!(res.status, StatusCode::PAYLOAD_TOO_LARGE);
    let res = app
        .handle(
            Request::post("/")
                .with_header("Content-Type", "text/plain")
                .with_body("hi"),
        )
        .await;
    assert_eq!(res.body_text(), "text/plain 2");
}

#[tokio::test]
async fn the_proxy_entry_is_the_last_one_even_across_header_lines() {
    let limit = RateLimit::new(1, Duration::from_secs(60)).behind_proxy();
    let app = Router::new()
        .middleware(rate_limit(limit))
        .get("/", |_req: Request| async { "ok" })
        .build()
        .unwrap();
    let mut statuses = Vec::new();
    for attempt in 0..3 {
        // The client invents a first line; the proxy adds its own after it.
        let mut req = Request::get("/");
        req.headers.append(
            "x-forwarded-for",
            format!("spoof-{attempt}").parse().unwrap(),
        );
        req.headers
            .append("x-forwarded-for", "203.0.113.7".parse().unwrap());
        statuses.push(app.handle(req).await.status.as_u16());
    }
    assert_eq!(statuses, [200, 429, 429]);
}

#[tokio::test]
async fn one_ipv6_network_is_one_client() {
    let limit = RateLimit::new(1, Duration::from_secs(60));
    let app = Router::new()
        .middleware(rate_limit(limit))
        .get("/", |_req: Request| async { "ok" })
        .build()
        .unwrap();
    let from =
        |ip: &str| Request::get("/").with_remote_addr(format!("[{ip}]:4000").parse().unwrap());
    assert_eq!(
        app.handle(from("2001:db8:1:2::1")).await.status,
        StatusCode::OK
    );
    assert_eq!(
        app.handle(from("2001:db8:1:2:ffff::9")).await.status,
        StatusCode::TOO_MANY_REQUESTS
    );
    assert_eq!(
        app.handle(from("2001:db8:1:3::1")).await.status,
        StatusCode::OK,
        "another /64"
    );
}

#[tokio::test]
async fn rate_limiting_stays_fast_with_many_live_clients() {
    let limit = RateLimit::new(5, Duration::from_secs(3600))
        .by(|req| req.header("x-client").map(str::to_owned));
    let app = Router::new()
        .middleware(rate_limit(limit))
        .get("/", |_req: Request| async { "ok" })
        .build()
        .unwrap();
    let started = std::time::Instant::now();
    for client in 0..30_000 {
        let res = app
            .handle(Request::get("/").with_header("x-client", &client.to_string()))
            .await;
        assert_eq!(res.status, StatusCode::OK);
    }
    // Sweeping on every request made this take many seconds.
    assert!(
        started.elapsed() < Duration::from_secs(5),
        "{:?}",
        started.elapsed()
    );
}

#[tokio::test]
async fn a_body_that_failed_to_read_does_not_turn_into_an_empty_one() {
    // The first read is refused as too large; a second read (say, by an
    // error-handling middleware) must not see an empty, valid-looking body.
    async fn twice(mut req: Request) -> String {
        let first = req.bytes().await.map(|bytes| bytes.len());
        let second = req.bytes().await.map(|bytes| bytes.len());
        format!(
            "{:?} {:?}",
            first.map_err(|e| e.status().as_u16()),
            second.map_err(|e| e.status().as_u16())
        )
    }
    let app = Router::new()
        .post("/twice", twice)
        .body_limit(4)
        .build()
        .unwrap();
    let res = app
        .handle(Request::post("/twice").with_body("far too long"))
        .await;
    assert_eq!(res.body_text(), "Err(413) Err(413)");
}

#[test]
fn nesting_reports_settings_it_cannot_keep() {
    let with_fallback = Router::new().fallback(|_req: Request| async { "inner 404" });
    let error = Router::new()
        .nest("/api", with_fallback)
        .build()
        .err()
        .expect("a nested fallback would silently never run");
    assert!(error.to_string().contains("/api"), "{error}");
    assert!(error.to_string().contains("fallback"), "{error}");

    let with_limit = Router::new().body_limit(10);
    let error = Router::new()
        .nest("/upload", with_limit)
        .build()
        .err()
        .expect("a nested body limit would silently not apply");
    assert!(error.to_string().contains("body limit"), "{error}");

    // Plain nesting still works.
    assert!(Router::new()
        .nest(
            "/ok",
            Router::new().get("/", |_req: Request| async { "ok" })
        )
        .build()
        .is_ok());
}

#[test]
fn response_headers_from_text_are_checked_not_panicked_on() {
    use rest_rs_http::Response;
    let response = Response::text("x")
        .try_with_header("X-Report-Name", "summer.csv")
        .unwrap();
    assert_eq!(response.headers["x-report-name"], "summer.csv");
    let error = Response::text("x")
        .try_with_header("x-name", "evil\r\nset-cookie: a=b")
        .expect_err("a line break cannot go into a header");
    assert_eq!(error.status(), StatusCode::INTERNAL_SERVER_ERROR);
    assert!(Response::text("x")
        .try_with_header("bad name", "v")
        .is_err());
}

#[tokio::test]
async fn try_blocking_flattens_the_two_results() {
    use rest_rs_http::{try_blocking, Error};
    let ok: Result<u32> = try_blocking(|| Ok::<_, Error>(7)).await;
    assert_eq!(ok.unwrap(), 7);
    let failed: Result<u32> = try_blocking(|| Err(Error::not_found("no such report"))).await;
    assert_eq!(failed.unwrap_err().status(), StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn a_star_origin_means_any_origin() {
    use rest_rs_http::middleware::{cors, Cors};
    let app = Router::new()
        .get("/", |_req: Request| async { "ok" })
        .middleware(cors(Cors::new().allow_origin("*")))
        .build()
        .unwrap();
    let res = app
        .handle(Request::get("/").with_header("origin", "https://anywhere.example"))
        .await;
    assert_eq!(res.headers["access-control-allow-origin"], "*");
}

#[tokio::test]
async fn head_requests_keep_their_method() {
    async fn method(req: Request) -> String {
        format!("handler saw {}", req.method)
    }
    let app = Router::new()
        .get("/page", method)
        .fallback(|req: Request| async move { format!("fallback saw {}", req.method) })
        .build()
        .unwrap();

    // Answered by the GET route, without a body, with GET's length...
    let res = app
        .handle(Request::new(rest_rs_http::Method::HEAD, "/page"))
        .await;
    assert_eq!(res.status, StatusCode::OK);
    assert!(res.body_text().is_empty());
    // ...computed from what the handler wrote when it saw HEAD.
    assert_eq!(
        res.headers["content-length"],
        "handler saw HEAD".len().to_string()
    );

    let res = app
        .handle(Request::new(rest_rs_http::Method::HEAD, "/nope"))
        .await;
    assert!(res.body_text().is_empty());
    assert_eq!(
        res.headers["content-length"],
        "fallback saw HEAD".len().to_string()
    );
}

#[test]
fn custom_metrics_render_valid_text_whatever_the_calls() {
    let metrics = rest_rs_http::metrics::Metrics::new();
    let orders = metrics.counter("orders_total", "Orders.");

    // Label order does not make a second series, and labels add up.
    orders.with(&[("plan", "pro"), ("region", "eu")]).inc();
    orders.with(&[("region", "eu"), ("plan", "pro")]).inc();
    orders
        .with(&[("plan", "pro")])
        .with(&[("region", "eu")])
        .inc();
    // The same label twice: the last value wins, no duplicate name.
    orders.with(&[("plan", "a"), ("plan", "b")]).inc();

    // A second meaning for a name is not exported under the first one's type.
    let clash = metrics.gauge("orders_total", "Not a counter.");
    clash.set(-5);
    assert_eq!(clash.get(), -5, "it still works for the code holding it");
    // Built-in names are taken.
    metrics.counter("http_requests_total", "Mine.").inc();

    let text = metrics.render();
    assert!(
        text.contains(r#"orders_total{plan="pro",region="eu"} 3"#),
        "{text}"
    );
    assert!(text.contains(r#"orders_total{plan="b"} 1"#), "{text}");
    assert!(!text.contains("-5"), "{text}");
    assert!(!text.contains("Mine."), "{text}");
    assert_eq!(text.matches("# TYPE orders_total").count(), 1, "{text}");
    assert_eq!(
        text.matches("# TYPE http_requests_total").count(),
        1,
        "{text}"
    );
}

#[tokio::test]
async fn applications_define_their_own_histograms() {
    let metrics = rest_rs_http::metrics::Metrics::new();
    let sizes =
        metrics.histogram_with_buckets("upload_bytes", "Upload sizes.", &[1000.0, 10.0, 100.0]);
    for size in [5.0, 50.0, 50.0, 5000.0, f64::NAN] {
        sizes.observe(size);
    }
    sizes.with(&[("kind", "image")]).observe(7.0);
    assert_eq!(sizes.count(), 4, "NaN is not a measurement");

    let jobs = metrics.histogram("job_seconds", "Job time.");
    assert_eq!(jobs.time(async { 42 }).await, 42);
    // A name means one thing: this counter is not exported.
    metrics.counter("upload_bytes", "Clash.").inc();

    let text = metrics.render();
    for line in [
        "# TYPE upload_bytes histogram",
        // Buckets are sorted and cumulative.
        r#"upload_bytes_bucket{le="10"} 1"#,
        r#"upload_bytes_bucket{le="100"} 3"#,
        r#"upload_bytes_bucket{le="1000"} 3"#,
        r#"upload_bytes_bucket{le="+Inf"} 4"#,
        "upload_bytes_sum 5105",
        "upload_bytes_count 4",
        r#"upload_bytes_bucket{kind="image",le="10"} 1"#,
        r#"upload_bytes_count{kind="image"} 1"#,
        r#"job_seconds_bucket{le="0.005"} 1"#,
        "job_seconds_count 1",
    ] {
        assert!(text.contains(line), "missing `{line}` in:\n{text}");
    }
    assert!(!text.contains("Clash."), "{text}");
    assert_eq!(text.matches("# TYPE upload_bytes").count(), 1);
}

// --- found by sending hostile traffic to a running server ----------------

/// A handler's panic becomes a `500` where it happens, so the middleware
/// around it still do their work: it is counted, and it gets its headers.
#[tokio::test]
async fn a_panicking_handler_is_still_seen_by_the_middleware() {
    use rest_rs_http::metrics::Metrics;
    use rest_rs_http::middleware::request_id;

    let metrics = Metrics::new();
    let app = Router::new()
        .middleware(metrics.middleware())
        .middleware(request_id)
        .get("/boom", |_req: Request| async {
            if true {
                panic!("secret detail");
            }
            "unreachable"
        })
        .build()
        .unwrap();
    let res = app.handle(Request::get("/boom")).await;
    assert_eq!(res.status, StatusCode::INTERNAL_SERVER_ERROR);
    assert!(res.headers.contains_key("x-request-id"));
    assert!(!res.body_text().contains("secret"));
    let rendered = metrics.render();
    assert!(
        rendered
            .lines()
            .any(|line| line.contains("/boom") && line.contains("500")),
        "{rendered}"
    );
}

/// `HEAD` must describe what `GET` sends, compression included.
#[tokio::test]
async fn head_reports_the_compressed_response_that_get_sends() {
    let app = Router::new()
        .middleware(compression)
        .get("/big", |_req: Request| async {
            Json(vec!["the same words again and again"; 2000])
        })
        .build()
        .unwrap();
    let ask =
        |method| app.handle(Request::new(method, "/big").with_header("accept-encoding", "gzip"));
    let get = ask(rest_rs_http::Method::GET).await;
    let head = ask(rest_rs_http::Method::HEAD).await;
    assert_eq!(get.headers["content-encoding"], "gzip");
    for name in ["content-encoding", "vary", "content-type"] {
        assert_eq!(head.headers.get(name), get.headers.get(name), "{name}");
    }
    // The server adds the length to `GET` when it sends the body.
    assert_eq!(
        head.headers["content-length"].to_str().unwrap(),
        get.body.len().to_string()
    );
    assert!(head.body.is_empty());
}

/// A link inside the served directory must not reach a hidden file in it.
#[cfg(unix)]
#[tokio::test]
async fn a_link_to_a_hidden_file_is_not_served() {
    let dir = TempDir::new("hidden-link");
    std::fs::create_dir_all(dir.0.join(".git")).unwrap();
    std::fs::write(dir.0.join(".env"), "PASSWORD=1").unwrap();
    std::fs::write(dir.0.join(".git/config"), "token").unwrap();
    std::fs::write(dir.0.join("page.txt"), "public").unwrap();
    std::os::unix::fs::symlink(dir.0.join(".env"), dir.0.join("alias.txt")).unwrap();
    std::os::unix::fs::symlink(dir.0.join(".git"), dir.0.join("repo")).unwrap();
    std::os::unix::fs::symlink(dir.0.join("page.txt"), dir.0.join("copy.txt")).unwrap();

    let app = Router::new()
        .get("/assets/{*path}", files::dir(&dir.0))
        .build()
        .unwrap();
    for hidden in ["/assets/alias.txt", "/assets/repo/config", "/assets/.env"] {
        let res = app.handle(Request::get(hidden)).await;
        assert_eq!(res.status, StatusCode::NOT_FOUND, "{hidden}");
    }
    let res = app.handle(Request::get("/assets/copy.txt")).await;
    assert_eq!(res.into_bytes().await.unwrap(), "public");
}

/// A proxy that writes the client's port must not turn one client into many.
#[tokio::test]
async fn forwarded_addresses_with_ports_are_one_client() {
    let app = Router::new()
        .middleware(rate_limit(
            RateLimit::new(2, Duration::from_secs(60)).behind_proxy(),
        ))
        .get("/", |_req: Request| async { "ok" })
        .build()
        .unwrap();
    let mut statuses = Vec::new();
    for forwarded in [
        "203.0.113.7:1000",
        "203.0.113.7:1001",
        "203.0.113.7",
        "[2001:db8::1]:1",
        "[2001:db8::2]:2",
        "2001:db8::3",
    ] {
        let req = Request::get("/").with_header("x-forwarded-for", forwarded);
        statuses.push(app.handle(req).await.status.as_u16());
    }
    // Two per client: the third from the same address (or the same /64) is refused.
    assert_eq!(statuses, [200, 200, 429, 200, 200, 429]);
}

#[tokio::test]
async fn redirects_and_bodies_with_awkward_input() {
    use rest_rs_http::Response;

    let app = Router::new()
        .get("/go", |_req: Request| async {
            Response::redirect("/한글?q=값")
        })
        .get("/split", |_req: Request| async {
            Response::redirect("/a\r\nset-cookie: x=1")
        })
        .post("/json", |mut req: Request| async move {
            let value: serde_json::Value = req.json().await?;
            Ok::<_, rest_rs_http::Error>(Json(value))
        })
        .build()
        .unwrap();

    let res = app.handle(Request::get("/go")).await;
    assert_eq!(res.status, StatusCode::SEE_OTHER);
    assert_eq!(res.headers["location"], "/%ED%95%9C%EA%B8%80?q=%EA%B0%92");
    // A line break is still refused, never sent.
    let res = app.handle(Request::get("/split")).await;
    assert_eq!(res.status, StatusCode::INTERNAL_SERVER_ERROR);
    assert!(!res.headers.contains_key("set-cookie"));

    // A compressed body is refused by name, not parsed as broken JSON.
    let req = Request::post("/json")
        .with_json(&serde_json::json!({ "a": 1 }))
        .with_header("content-encoding", "gzip");
    let res = app.handle(req).await;
    assert_eq!(res.status, StatusCode::UNSUPPORTED_MEDIA_TYPE);
    assert!(res.body_text().contains("content-encoding"));
}

mod tracing_context {
    use rest_rs_http::middleware::trace_context;
    use rest_rs_http::trace::{self, TraceContext};
    use rest_rs_http::{Method, Request, Router};

    #[tokio::test]
    async fn a_request_joins_its_callers_trace_or_starts_one() {
        let app = Router::new()
            .middleware(trace_context)
            .get("/", |req: Request| async move {
                let current = trace::current().unwrap();
                // The extension and the ambient context agree.
                assert_eq!(req.extension::<TraceContext>(), Some(&current));
                // It follows the request across awaits and into scoped tasks.
                tokio::task::yield_now().await;
                let inside = tokio::spawn(trace::scope(current, async { trace::current() }))
                    .await
                    .unwrap();
                assert_eq!(inside, Some(current));
                // A bare spawned task does not inherit it.
                assert_eq!(
                    tokio::spawn(async { trace::current() }).await.unwrap(),
                    None
                );
                current.header()
            })
            .build()
            .unwrap();

        let caller = "00-4bf92f3577b34da6a3ce929d0e0e4736-00f067aa0ba902b7-00";
        let mut req = Request::new(Method::GET, "/");
        req.headers.insert("traceparent", caller.parse().unwrap());
        let seen = app.handle(req).await.body_text();
        assert!(seen.starts_with("00-4bf92f3577b34da6a3ce929d0e0e4736-"));
        assert!(
            seen.ends_with("-00"),
            "the caller's sampling decision is kept"
        );
        assert_ne!(seen, caller);

        // Rubbish from the client starts a fresh trace instead of failing.
        for header in [None, Some("garbage"), Some("00-0-0-00")] {
            let mut req = Request::new(Method::GET, "/");
            if let Some(header) = header {
                req.headers.insert("traceparent", header.parse().unwrap());
            }
            let seen = app.handle(req).await.body_text();
            assert!(TraceContext::parse(&seen).is_some(), "{seen}");
            assert!(!seen.contains("4bf92f3577b34da6a3ce929d0e0e4736"));
        }
        assert_eq!(trace::current(), None);
    }
}
