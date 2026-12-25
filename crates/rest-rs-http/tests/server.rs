//! The real server over real sockets.

use std::time::{Duration, Instant};

use rest_rs_http::{Request, Result, Router, Server};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::oneshot;
use tokio::task::JoinHandle;

struct Running {
    addr: std::net::SocketAddr,
    stop: oneshot::Sender<()>,
    done: JoinHandle<Result<()>>,
}

async fn start(configure: impl FnOnce(Server) -> Server) -> Running {
    async fn echo(mut req: Request) -> Result<String> {
        Ok(String::from_utf8_lossy(&req.bytes().await?).into_owned())
    }
    async fn slow(_req: Request) -> &'static str {
        tokio::time::sleep(Duration::from_millis(300)).await;
        "slow done"
    }
    async fn boom(_req: Request) -> &'static str {
        panic!("kaboom")
    }

    let app = Router::new()
        .body_limit(16)
        .get("/", |_req: Request| async { "ok" })
        .post("/echo", echo)
        .get("/slow", slow)
        .get("/boom", boom)
        .build()
        .unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let (stop, stopped) = oneshot::channel::<()>();
    let server = configure(Server::new(app));
    let done = tokio::spawn(server.serve(listener, async {
        let _ = stopped.await;
    }));
    Running { addr, stop, done }
}

/// Send raw bytes, return everything the server sends before closing.
async fn exchange(addr: std::net::SocketAddr, request: &str) -> String {
    let mut stream = TcpStream::connect(addr).await.unwrap();
    stream.write_all(request.as_bytes()).await.unwrap();
    let mut response = String::new();
    let _ = stream.read_to_string(&mut response).await;
    response
}

fn get(path: &str) -> String {
    format!("GET {path} HTTP/1.1\r\nhost: test\r\nconnection: close\r\n\r\n")
}

#[tokio::test]
async fn serves_requests() {
    let server = start(|s| s).await;
    let response = exchange(server.addr, &get("/")).await;
    assert!(response.starts_with("HTTP/1.1 200 OK"), "{response}");
    assert!(response.ends_with("ok"), "{response}");
}

#[tokio::test]
async fn keeps_serving_after_a_handler_panics() {
    let server = start(|s| s).await;
    let response = exchange(server.addr, &get("/boom")).await;
    assert!(response.starts_with("HTTP/1.1 500"), "{response}");
    assert!(
        !response.contains("kaboom"),
        "panic messages must not reach the client: {response}"
    );

    let response = exchange(server.addr, &get("/")).await;
    assert!(response.starts_with("HTTP/1.1 200 OK"), "{response}");
}

#[tokio::test]
async fn rejects_bodies_over_the_limit() {
    let server = start(|s| s).await;
    let post = |body: &str| {
        format!(
            "POST /echo HTTP/1.1\r\nhost: test\r\nconnection: close\r\ncontent-length: {}\r\n\r\n{body}",
            body.len()
        )
    };
    let response = exchange(server.addr, &post("small")).await;
    assert!(
        response.starts_with("HTTP/1.1 200 OK") && response.ends_with("small"),
        "{response}"
    );

    let response = exchange(server.addr, &post(&"x".repeat(17))).await;
    assert!(response.starts_with("HTTP/1.1 413"), "{response}");

    // Chunked bodies declare no length; the limit must still hold.
    let chunked = format!(
        "POST /echo HTTP/1.1\r\nhost: test\r\nconnection: close\r\ntransfer-encoding: chunked\r\n\r\n14\r\n{}\r\n0\r\n\r\n",
        "y".repeat(20)
    );
    let response = exchange(server.addr, &chunked).await;
    assert!(response.starts_with("HTTP/1.1 413"), "{response}");
}

#[tokio::test]
async fn malformed_requests_get_a_400_and_do_not_hurt_the_server() {
    let server = start(|s| s).await;
    let response = exchange(server.addr, "this is not http\r\n\r\n").await;
    assert!(response.starts_with("HTTP/1.1 400"), "{response}");
    assert!(exchange(server.addr, &get("/"))
        .await
        .starts_with("HTTP/1.1 200 OK"));
}

#[tokio::test]
async fn closes_connections_that_never_finish_their_headers() {
    let server = start(|s| s.header_read_timeout(Duration::from_millis(100))).await;
    let started = Instant::now();
    // No blank line: the request head never completes.
    let response = exchange(server.addr, "GET / HTTP/1.1\r\nhost: test\r\n").await;
    assert!(
        started.elapsed() < Duration::from_secs(3),
        "connection was held open: {:?}",
        started.elapsed()
    );
    assert!(!response.contains("200 OK"), "{response}");
}

#[tokio::test]
async fn shutdown_lets_in_flight_requests_finish() {
    let server = start(|s| s).await;
    let addr = server.addr;
    let in_flight = tokio::spawn(async move { exchange(addr, &get("/slow")).await });
    tokio::time::sleep(Duration::from_millis(50)).await;

    server.stop.send(()).unwrap();
    let response = in_flight.await.unwrap();
    assert!(response.ends_with("slow done"), "{response}");
    server.done.await.unwrap().unwrap();

    assert!(
        TcpStream::connect(addr).await.is_err(),
        "no new connections after shutdown"
    );
}

#[tokio::test]
async fn shutdown_does_not_wait_past_the_grace_period() {
    let server = start(|s| s.shutdown_grace(Duration::from_millis(50))).await;
    let addr = server.addr;
    let in_flight = tokio::spawn(async move { exchange(addr, &get("/slow")).await });
    tokio::time::sleep(Duration::from_millis(50)).await;

    let started = Instant::now();
    server.stop.send(()).unwrap();
    server.done.await.unwrap().unwrap();
    assert!(
        started.elapsed() < Duration::from_millis(250),
        "{:?}",
        started.elapsed()
    );
    let _ = in_flight.await;
}
