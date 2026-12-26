//! tower layers used as middleware.

use std::time::Duration;

use rest_rs_http::tower::layer;
use rest_rs_http::{header, HeaderValue, Json, Request, Response, Result, Router, StatusCode};
use tower::limit::ConcurrencyLimitLayer;
use tower::timeout::TimeoutLayer;
use tower_http::compression::CompressionLayer;
use tower_http::set_header::{SetRequestHeaderLayer, SetResponseHeaderLayer};

async fn echo(mut req: Request) -> Result<String> {
    let tenant = req.header("x-tenant").unwrap_or("none").to_owned();
    let id: u32 = req.param("id")?;
    let body = String::from_utf8_lossy(&req.bytes().await?).into_owned();
    Ok(format!("{tenant} {id} {body}"))
}

#[tokio::test]
async fn layers_see_and_change_requests_and_responses() {
    let app = Router::new()
        .middleware(layer(SetResponseHeaderLayer::overriding(
            header::SERVER,
            HeaderValue::from_static("rest-rs"),
        )))
        .middleware(layer(SetRequestHeaderLayer::overriding(
            header::HeaderName::from_static("x-tenant"),
            HeaderValue::from_static("acme"),
        )))
        .post("/items/{id}", echo)
        .build()
        .unwrap();

    // The request reaches the handler intact: headers added by the layer,
    // path parameters, and the body.
    let res = app
        .handle(Request::post("/items/7").with_body("payload"))
        .await;
    assert_eq!(res.status, StatusCode::OK);
    assert_eq!(res.headers["server"], "rest-rs");
    assert!(!res.is_streaming(), "small bodies stay ordinary responses");
    assert_eq!(res.body_text(), "acme 7 payload");

    // Errors from the application pass back out through the layer.
    let res = app.handle(Request::post("/items/x")).await;
    assert_eq!(res.status, StatusCode::BAD_REQUEST);
    assert_eq!(res.headers["server"], "rest-rs");
    let res = app.handle(Request::get("/missing")).await;
    assert_eq!(res.status, StatusCode::NOT_FOUND);
    assert_eq!(res.headers["server"], "rest-rs");
}

#[tokio::test]
async fn a_layer_can_transform_the_response_body() {
    async fn big(_req: Request) -> Json<Vec<&'static str>> {
        Json(vec!["the same words again and again"; 200])
    }
    let app = Router::new()
        .middleware(layer(CompressionLayer::new()))
        .get("/", big)
        .build()
        .unwrap();

    let plain = app
        .handle(Request::get("/"))
        .await
        .into_bytes()
        .await
        .unwrap();
    let res = app
        .handle(Request::get("/").with_header("accept-encoding", "gzip"))
        .await;
    assert_eq!(res.headers["content-encoding"], "gzip");
    let compressed = res.into_bytes().await.unwrap();
    assert!(
        compressed.len() < plain.len() / 4,
        "{} vs {}",
        compressed.len(),
        plain.len()
    );

    use std::io::Read;
    let mut decoded = Vec::new();
    flate2::read::GzDecoder::new(&compressed[..])
        .read_to_end(&mut decoded)
        .unwrap();
    assert_eq!(decoded, plain);
}

#[tokio::test(start_paused = true)]
async fn layer_errors_become_500_and_layer_state_is_shared_across_requests() {
    async fn slow(_req: Request) -> &'static str {
        tokio::time::sleep(Duration::from_secs(5)).await;
        "done"
    }
    let timed = Router::new()
        .middleware(layer(TimeoutLayer::new(Duration::from_secs(1))))
        .get("/slow", slow)
        .get("/fast", |_req: Request| async { "fast" })
        .build()
        .unwrap();
    let res = timed.handle(Request::get("/slow")).await;
    assert_eq!(res.status, StatusCode::INTERNAL_SERVER_ERROR);
    assert!(
        !res.body_text().contains("tower"),
        "the cause stays in the logs: {}",
        res.body_text()
    );
    assert_eq!(
        timed.handle(Request::get("/fast")).await.body_text(),
        "fast"
    );

    // One permit for the whole application: the second request waits for the first.
    let limited = Router::new()
        .middleware(layer(ConcurrencyLimitLayer::new(1)))
        .get("/slow", slow)
        .build()
        .unwrap();
    let started = tokio::time::Instant::now();
    let (first, second) = tokio::join!(
        limited.handle(Request::get("/slow")),
        limited.handle(Request::get("/slow"))
    );
    assert_eq!(
        (first.body_text(), second.body_text()),
        ("done".to_owned(), "done".to_owned())
    );
    assert_eq!(
        started.elapsed(),
        Duration::from_secs(10),
        "the requests must not overlap"
    );
}

#[tokio::test]
async fn streamed_responses_stay_streamed() {
    async fn feed(_req: Request) -> Response {
        let (sender, body) = rest_rs_http::stream::channel(2);
        tokio::spawn(async move {
            for n in 0..3 {
                let _ = sender.send(format!("chunk {n};")).await;
            }
        });
        Response::stream(body)
    }
    let app = Router::new()
        .middleware(layer(SetResponseHeaderLayer::overriding(
            header::SERVER,
            HeaderValue::from_static("rest-rs"),
        )))
        .get("/", feed)
        .build()
        .unwrap();
    let res = app.handle(Request::get("/")).await;
    assert!(res.is_streaming());
    assert_eq!(res.into_bytes().await.unwrap(), "chunk 0;chunk 1;chunk 2;");
}

#[tokio::test]
async fn a_layer_on_a_nested_router_keeps_path_parameters() {
    let items = Router::new()
        .middleware(layer(SetResponseHeaderLayer::overriding(
            header::SERVER,
            HeaderValue::from_static("rest-rs"),
        )))
        .get("/{id}", |req: Request| async move {
            req.param::<u32>("id").map(|id| format!("item {id}"))
        });
    let app = Router::new().nest("/items", items).build().unwrap();
    let res = app.handle(Request::get("/items/7")).await;
    assert_eq!(res.headers["server"], "rest-rs");
    assert_eq!(res.body_text(), "item 7");
}

/// A tower layer hands the body back boxed; the stalled-upload timeout
/// must still apply to it.
#[tokio::test]
async fn a_stalled_body_times_out_behind_a_tower_layer_too() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    async fn read(mut req: Request) -> Result<String> {
        Ok(String::from_utf8_lossy(&req.bytes().await?).into_owned())
    }
    let app = Router::new()
        .middleware(layer(tower::layer::util::Identity::new()))
        .post("/echo", read)
        .build()
        .unwrap();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(
        rest_rs_http::Server::new(app)
            .body_read_timeout(Duration::from_millis(200))
            .serve(listener, std::future::pending()),
    );

    let mut stream = tokio::net::TcpStream::connect(addr).await.unwrap();
    // Ten bytes are promised, three arrive.
    stream
        .write_all(b"POST /echo HTTP/1.1\r\nhost: x\r\ncontent-length: 10\r\n\r\nabc")
        .await
        .unwrap();
    let mut buffer = vec![0u8; 512];
    let read = tokio::time::timeout(Duration::from_secs(3), stream.read(&mut buffer))
        .await
        .expect("the server must not wait forever")
        .unwrap();
    let response = String::from_utf8_lossy(&buffer[..read]).into_owned();
    assert!(response.starts_with("HTTP/1.1 408"), "{response}");
}
