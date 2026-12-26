//! The real server over real sockets.

use std::time::{Duration, Instant};

use rest_rs_http::{Request, Result, Router, Server};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::oneshot;
use tokio::task::JoinHandle;

static DRIP_STOPPED_AFTER: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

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

    async fn drip(_req: Request) -> rest_rs_http::Response {
        let (sender, body) = rest_rs_http::stream::channel(1);
        tokio::spawn(async move {
            let mut sent = 0;
            // Stops as soon as the client is gone.
            while sender.send(format!("chunk {sent};")).await.is_ok() {
                sent += 1;
                tokio::time::sleep(Duration::from_millis(40)).await;
            }
            DRIP_STOPPED_AFTER.store(sent, std::sync::atomic::Ordering::SeqCst);
        });
        rest_rs_http::Response::stream(body)
    }
    async fn cut(_req: Request) -> rest_rs_http::Response {
        let (sender, body) = rest_rs_http::stream::channel(1);
        tokio::spawn(async move {
            let _ = sender.send("partial").await;
            sender
                .fail(rest_rs_http::Error::internal("source failed"))
                .await;
        });
        rest_rs_http::Response::stream(body)
    }

    let app = Router::new()
        .body_limit(16)
        .get("/whoami", |req: Request| async move {
            req.remote_addr()
                .map(|addr| addr.ip().to_string())
                .unwrap_or_default()
        })
        .get("/drip", drip)
        .get("/cut", cut)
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

#[tokio::test]
async fn streams_chunks_as_they_are_produced_and_stops_when_the_client_leaves() {
    let server = start(|s| s).await;
    let mut stream = TcpStream::connect(server.addr).await.unwrap();
    stream
        .write_all(b"GET /drip HTTP/1.1\r\nhost: test\r\n\r\n")
        .await
        .unwrap();

    // Read until the third chunk has arrived, then hang up mid-response.
    let mut received = String::new();
    let mut buffer = [0u8; 1024];
    while !received.contains("chunk 2;") {
        let read = stream.read(&mut buffer).await.unwrap();
        assert!(read > 0, "connection closed early: {received}");
        received.push_str(&String::from_utf8_lossy(&buffer[..read]));
    }
    assert!(received.starts_with("HTTP/1.1 200 OK"), "{received}");
    assert!(
        received
            .to_ascii_lowercase()
            .contains("transfer-encoding: chunked"),
        "{received}"
    );
    assert!(
        !received.contains("chunk 9;"),
        "chunks must arrive as produced, not all at the end"
    );
    drop(stream);

    // The producer notices the disconnect and stops instead of running forever.
    for _ in 0..100 {
        if DRIP_STOPPED_AFTER.load(std::sync::atomic::Ordering::SeqCst) > 0 {
            return;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    panic!("the producer kept running after the client disconnected");
}

#[tokio::test]
async fn a_failed_stream_ends_without_the_final_chunk_marker() {
    let server = start(|s| s).await;
    let response = exchange(server.addr, &get("/cut")).await;
    assert!(response.contains("partial"), "{response}");
    assert!(
        !response.ends_with("0\r\n\r\n"),
        "a failed body must not look complete: {response:?}"
    );
}

#[tokio::test]
async fn connections_over_the_limit_wait_for_a_free_slot() {
    let server = start(|s| s.max_connections(1)).await;

    // The first connection stays open (keep-alive) and holds the only slot.
    let mut first = TcpStream::connect(server.addr).await.unwrap();
    first
        .write_all(b"GET / HTTP/1.1\r\nhost: test\r\n\r\n")
        .await
        .unwrap();
    let mut buffer = [0u8; 256];
    let read = first.read(&mut buffer).await.unwrap();
    assert!(String::from_utf8_lossy(&buffer[..read]).starts_with("HTTP/1.1 200 OK"));

    // The second connects (the OS queues it) but is not served yet.
    let addr = server.addr;
    let mut second = tokio::spawn(async move { exchange(addr, &get("/")).await });
    let waited = tokio::time::timeout(Duration::from_millis(200), &mut second).await;
    assert!(
        waited.is_err(),
        "the second connection was served past the limit"
    );

    // Closing the first frees the slot and the second is served.
    drop(first);
    let response = tokio::time::timeout(Duration::from_secs(3), second)
        .await
        .unwrap()
        .unwrap();
    assert!(response.starts_with("HTTP/1.1 200 OK"), "{response}");
}

#[tokio::test]
async fn handlers_can_see_the_client_address() {
    let server = start(|s| s).await;
    let response = exchange(server.addr, &get("/whoami")).await;
    assert!(response.ends_with("127.0.0.1"), "{response}");
}

#[tokio::test]
async fn requests_still_running_after_the_grace_period_are_aborted() {
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::Arc;

    let finished = Arc::new(AtomicBool::new(false));
    let flag = finished.clone();
    let app = Router::new()
        .get("/slow", move |_req: Request| {
            let flag = flag.clone();
            async move {
                tokio::time::sleep(Duration::from_millis(400)).await;
                flag.store(true, Ordering::SeqCst);
                "done"
            }
        })
        .build()
        .unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let (stop, stopped) = oneshot::channel::<()>();
    let server = Server::new(app).shutdown_grace(Duration::from_millis(50));
    let done = tokio::spawn(server.serve(listener, async {
        let _ = stopped.await;
    }));

    let in_flight = tokio::spawn(async move { exchange(addr, &get("/slow")).await });
    tokio::time::sleep(Duration::from_millis(50)).await;
    stop.send(()).unwrap();
    done.await.unwrap().unwrap();

    // Once `serve` has returned nothing of the request may still run:
    // the caller is free to close pools the handler would have used.
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert!(
        !finished.load(Ordering::SeqCst),
        "the handler outlived the server"
    );
    assert!(!in_flight.await.unwrap().contains("done"));
}

#[tokio::test]
async fn a_stalled_request_body_is_answered_with_408() {
    let server = start(|s| s.body_read_timeout(Duration::from_millis(100))).await;
    let mut stream = TcpStream::connect(server.addr).await.unwrap();
    // Ten bytes are promised, three arrive.
    stream
        .write_all(b"POST /echo HTTP/1.1\r\nhost: x\r\ncontent-length: 10\r\n\r\nabc")
        .await
        .unwrap();
    let mut response = vec![0u8; 512];
    let read = tokio::time::timeout(Duration::from_secs(2), stream.read(&mut response))
        .await
        .expect("the server must not wait forever")
        .unwrap();
    let response = String::from_utf8_lossy(&response[..read]).into_owned();
    assert!(response.starts_with("HTTP/1.1 408"), "{response}");
}

#[tokio::test]
async fn a_client_that_stops_reading_is_disconnected() {
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::Arc;

    // An endless download; `dropped` flips when the server gives up on it.
    struct Flag(Arc<AtomicBool>);
    impl Drop for Flag {
        fn drop(&mut self) {
            self.0.store(true, Ordering::SeqCst);
        }
    }
    let dropped = Arc::new(AtomicBool::new(false));
    let flag = dropped.clone();
    let app = rest_rs_http::Router::new()
        .get("/endless", move |_req: Request| {
            let flag = Flag(flag.clone());
            async move {
                let chunk = rest_rs_http::Bytes::from(vec![b'x'; 64 * 1024]);
                rest_rs_http::Response::stream(futures_util::stream::unfold(flag, move |flag| {
                    let chunk = chunk.clone();
                    async move { Some((Ok::<_, rest_rs_http::Error>(chunk), flag)) }
                }))
            }
        })
        .build()
        .unwrap();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(
        Server::new(app)
            .write_timeout(Duration::from_millis(200))
            .serve(listener, std::future::pending()),
    );

    // Ask, then never read: the socket buffers fill and writes stall.
    let mut stream = TcpStream::connect(addr).await.unwrap();
    stream
        .write_all(b"GET /endless HTTP/1.1\r\nhost: x\r\n\r\n")
        .await
        .unwrap();
    let gave_up = async {
        while !dropped.load(Ordering::SeqCst) {
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    };
    tokio::time::timeout(Duration::from_secs(10), gave_up)
        .await
        .expect("the server must stop producing for a client that does not read");
    drop(stream);
}

/// HTTP/2 has its own flow control: a client can stop a stream without the
/// socket ever filling up. Such a stream must be given up on too.
#[tokio::test]
async fn an_http2_client_that_stops_reading_a_stream_is_given_up_on() {
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::Arc;

    struct Flag(Arc<AtomicBool>);
    impl Drop for Flag {
        fn drop(&mut self) {
            self.0.store(true, Ordering::SeqCst);
        }
    }
    let dropped = Arc::new(AtomicBool::new(false));
    let flag = dropped.clone();
    let app = rest_rs_http::Router::new()
        .get("/endless", move |_req: Request| {
            let flag = Flag(flag.clone());
            async move {
                let chunk = rest_rs_http::Bytes::from(vec![b'x'; 16 * 1024]);
                rest_rs_http::Response::stream(futures_util::stream::unfold(flag, move |flag| {
                    let chunk = chunk.clone();
                    async move { Some((Ok::<_, rest_rs_http::Error>(chunk), flag)) }
                }))
            }
        })
        .build()
        .unwrap();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(
        Server::new(app)
            .write_timeout(Duration::from_millis(300))
            .serve(listener, std::future::pending()),
    );

    let tcp = TcpStream::connect(addr).await.unwrap();
    let (mut client, connection) = h2::client::handshake(tcp).await.unwrap();
    // The connection itself stays healthy: pings and window updates flow.
    tokio::spawn(connection);
    let request = http::Request::get(format!("http://{addr}/endless"))
        .body(())
        .unwrap();
    let (response, _) = client.send_request(request, true).unwrap();
    // Headers arrive; the body is never read, so its window never reopens.
    let response = response.await.unwrap();
    assert_eq!(response.status(), 200);

    let gave_up = async {
        while !dropped.load(Ordering::SeqCst) {
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    };
    tokio::time::timeout(Duration::from_secs(5), gave_up)
        .await
        .expect("the server must stop producing for a stream nobody reads");
    drop(response);
}

/// The stream watchdog counts only time the client spends not taking
/// data. A quiet event stream, read by a client that keeps up, lives on.
#[tokio::test]
async fn a_quiet_stream_with_an_attentive_client_is_not_cut() {
    let app = rest_rs_http::Router::new()
        .get("/quiet", |_req: Request| async {
            let (sender, body) = rest_rs_http::stream::channel(4);
            tokio::spawn(async move {
                let _ = sender.send("first ").await;
                // Far longer than the write timeout below.
                tokio::time::sleep(Duration::from_millis(600)).await;
                let _ = sender.send("second").await;
            });
            rest_rs_http::Response::stream(body)
        })
        .build()
        .unwrap();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(
        Server::new(app)
            .write_timeout(Duration::from_millis(100))
            .serve(listener, std::future::pending()),
    );
    let mut stream = TcpStream::connect(addr).await.unwrap();
    stream
        .write_all(b"GET /quiet HTTP/1.1\r\nhost: x\r\nconnection: close\r\n\r\n")
        .await
        .unwrap();
    let mut response = String::new();
    stream.read_to_string(&mut response).await.unwrap();
    assert!(response.contains("first "), "{response}");
    assert!(response.contains("second"), "{response}");
    // The body ended properly (the final chunk marker), not by a cut.
    assert!(response.ends_with("0\r\n\r\n"), "{response}");
}

/// A buffered response is in memory whole. An HTTP/2 client that never
/// opens its window must not keep it there for as long as it likes.
#[tokio::test]
async fn an_http2_client_that_never_takes_a_buffered_response_is_disconnected() {
    let app = rest_rs_http::Router::new()
        .get("/big", |_req: Request| async {
            rest_rs_http::Bytes::from(vec![b'x'; 4 * 1024 * 1024])
        })
        .get("/small", |_req: Request| async { "ok" })
        .build()
        .unwrap();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(
        Server::new(app)
            .write_timeout(Duration::from_millis(300))
            .serve(listener, std::future::pending()),
    );

    let tcp = TcpStream::connect(addr).await.unwrap();
    let (mut client, connection) = h2::client::Builder::new()
        .initial_window_size(0)
        .handshake::<_, bytes::Bytes>(tcp)
        .await
        .unwrap();
    let closed = tokio::spawn(connection);
    let request = http::Request::get(format!("http://{addr}/big"))
        .body(())
        .unwrap();
    let (response, _) = client.send_request(request, true).unwrap();
    let _response = response.await.unwrap();
    tokio::time::timeout(Duration::from_secs(5), closed)
        .await
        .expect("the server must close a connection whose response is never taken")
        .unwrap()
        .ok();

    // A client that reads gets the whole body, in pieces.
    let tcp = TcpStream::connect(addr).await.unwrap();
    let (mut client, connection) = h2::client::handshake(tcp).await.unwrap();
    tokio::spawn(connection);
    let request = http::Request::get(format!("http://{addr}/big"))
        .body(())
        .unwrap();
    let (response, _) = client.send_request(request, true).unwrap();
    let response = response.await.unwrap();
    assert_eq!(response.headers()["content-length"], "4194304");
    let mut body = response.into_body();
    let mut received = 0;
    while let Some(chunk) = body.data().await {
        let chunk = chunk.unwrap();
        received += chunk.len();
        body.flow_control().release_capacity(chunk.len()).unwrap();
    }
    assert_eq!(received, 4 * 1024 * 1024);
}

/// An HTTP/2 connection that asks for nothing is closed; one with an open
/// stream is not idle, however quiet the stream is.
#[tokio::test]
async fn idle_http2_connections_are_closed_and_busy_ones_are_not() {
    let app = rest_rs_http::Router::new()
        .get("/quiet", |_req: Request| async {
            rest_rs_http::Response::stream(futures_util::stream::pending::<
                rest_rs_http::Result<rest_rs_http::Bytes>,
            >())
        })
        .build()
        .unwrap();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(
        Server::new(app)
            .idle_timeout(Duration::from_millis(200))
            .serve(listener, std::future::pending()),
    );

    let tcp = TcpStream::connect(addr).await.unwrap();
    let (_client, connection) = h2::client::handshake(tcp).await.unwrap();
    tokio::time::timeout(Duration::from_secs(3), connection)
        .await
        .expect("an idle connection must be closed")
        .ok();

    let tcp = TcpStream::connect(addr).await.unwrap();
    let (mut client, connection) = h2::client::handshake(tcp).await.unwrap();
    let mut closed = tokio::spawn(connection);
    let request = http::Request::get(format!("http://{addr}/quiet"))
        .body(())
        .unwrap();
    let (response, _) = client.send_request(request, true).unwrap();
    let _response = response.await.unwrap();
    assert!(
        tokio::time::timeout(Duration::from_millis(800), &mut closed)
            .await
            .is_err(),
        "a connection with an open stream is not idle"
    );
}
