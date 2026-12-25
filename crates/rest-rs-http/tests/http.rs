//! The core library on its own.

use std::time::Duration;

use rest_rs_http::middleware::{cors, request_id, timeout, Cors, RequestId};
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
