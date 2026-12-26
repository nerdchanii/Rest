//! WebSockets over a real socket.

use std::net::SocketAddr;

use futures_util::{SinkExt, StreamExt};
use rest_rs_http::ws::{self, Message, Options};
use rest_rs_http::{Request, Response, Result, Router, Server, StatusCode};
use tokio::net::TcpListener;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::tungstenite::Message as Client;

async fn echo(mut req: Request) -> Result<Response> {
    ws::upgrade(&mut req, |mut socket| async move {
        while let Some(Ok(message)) = socket.recv().await {
            let reply = match message {
                Message::Text(text) if text == "bye" => {
                    socket.close().await;
                    return;
                }
                Message::Text(text) => Message::text(format!("echo: {text}")),
                binary => binary,
            };
            if socket.send(reply).await.is_err() {
                break;
            }
        }
    })
}

async fn guarded(mut req: Request) -> Result<Response> {
    let options = Options::new()
        .allow_origins(["https://app.example.com"])
        .max_message_bytes(16);
    ws::upgrade_with(&mut req, options, |mut socket| async move {
        while let Some(Ok(message)) = socket.recv().await {
            let _ = socket.send(message).await;
        }
    })
}

async fn open(mut req: Request) -> Result<Response> {
    ws::upgrade_with(
        &mut req,
        Options::new().allow_any_origin(),
        |mut socket| async move {
            while let Some(Ok(message)) = socket.recv().await {
                let _ = socket.send(message).await;
            }
        },
    )
}

async fn start() -> SocketAddr {
    let app = Router::new()
        .get("/echo", echo)
        .get("/open", open)
        .get("/guarded", guarded)
        .build()
        .unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(Server::new(app.clone()).serve(listener, std::future::pending()));
    addr
}

#[tokio::test]
async fn messages_flow_both_ways_until_the_server_closes() {
    let addr = start().await;
    let (mut client, response) = tokio_tungstenite::connect_async(format!("ws://{addr}/echo"))
        .await
        .unwrap();
    assert_eq!(response.status(), 101);

    client.send(Client::text("hello")).await.unwrap();
    assert_eq!(
        client.next().await.unwrap().unwrap(),
        Client::text("echo: hello")
    );

    client.send(Client::binary(vec![1u8, 2, 3])).await.unwrap();
    assert_eq!(
        client.next().await.unwrap().unwrap(),
        Client::binary(vec![1u8, 2, 3])
    );

    // Pings are answered without the handler seeing them.
    client.send(Client::Ping(vec![9u8].into())).await.unwrap();
    assert_eq!(
        client.next().await.unwrap().unwrap(),
        Client::Pong(vec![9u8].into())
    );

    client.send(Client::text("bye")).await.unwrap();
    assert!(matches!(client.next().await, Some(Ok(Client::Close(_)))));
}

#[tokio::test]
async fn the_origin_allow_list_is_enforced() {
    let addr = start().await;
    let connect = |origin: Option<&'static str>| async move {
        let mut request = format!("ws://{addr}/guarded")
            .into_client_request()
            .unwrap();
        if let Some(origin) = origin {
            request
                .headers_mut()
                .insert("origin", origin.parse().unwrap());
        }
        tokio_tungstenite::connect_async(request).await
    };

    let refused =
        |result: std::result::Result<_, tokio_tungstenite::tungstenite::Error>| match result {
            Err(tokio_tungstenite::tungstenite::Error::Http(response)) => {
                response.status().as_u16()
            }
            Err(other) => panic!("unexpected error: {other}"),
            Ok::<(tokio_tungstenite::WebSocketStream<_>, _), _>(_) => {
                panic!("the socket was accepted")
            }
        };
    assert_eq!(refused(connect(Some("https://evil.example")).await), 403);
    assert_eq!(refused(connect(None).await), 403);

    let (mut client, _) = connect(Some("https://app.example.com")).await.unwrap();
    client.send(Client::text("ok")).await.unwrap();
    assert_eq!(client.next().await.unwrap().unwrap(), Client::text("ok"));

    // A message over the configured size ends the connection.
    client.send(Client::text("x".repeat(64))).await.unwrap();
    let mut closed = false;
    while let Some(message) = client.next().await {
        if !matches!(message, Ok(Client::Text(_))) {
            closed = true;
            break;
        }
    }
    assert!(closed || client.next().await.is_none());
}

#[tokio::test]
async fn ordinary_requests_to_a_websocket_route_are_refused() {
    let app = Router::new().get("/echo", echo).build().unwrap();
    let res = app.handle(Request::get("/echo")).await;
    assert_eq!(res.status, StatusCode::BAD_REQUEST);

    // A handshake that cannot be completed (no real connection) is an error, not a hang.
    let res = app
        .handle(
            Request::get("/echo")
                .with_header("connection", "Upgrade")
                .with_header("upgrade", "websocket")
                .with_header("sec-websocket-version", "13")
                .with_header("sec-websocket-key", "dGhlIHNhbXBsZSBub25jZQ=="),
        )
        .await;
    assert_eq!(res.status, StatusCode::INTERNAL_SERVER_ERROR);

    let res = app
        .handle(
            Request::get("/echo")
                .with_header("connection", "Upgrade")
                .with_header("upgrade", "websocket")
                .with_header("sec-websocket-version", "8")
                .with_header("sec-websocket-key", "dGhlIHNhbXBsZSBub25jZQ=="),
        )
        .await;
    assert_eq!(res.status, StatusCode::UPGRADE_REQUIRED);
}

/// The handshake status for `path` with the given `origin` header: 101 when
/// the socket opens.
async fn handshake(addr: SocketAddr, path: &str, origin: Option<String>) -> u16 {
    handshake_with(addr, path, origin, &[]).await
}

async fn handshake_with(
    addr: SocketAddr,
    path: &str,
    origin: Option<String>,
    headers: &[(&'static str, &'static str)],
) -> u16 {
    let mut request = format!("ws://{addr}{path}").into_client_request().unwrap();
    for (name, value) in headers {
        request.headers_mut().insert(*name, value.parse().unwrap());
    }
    if let Some(origin) = origin {
        request
            .headers_mut()
            .insert("origin", origin.parse().unwrap());
    }
    match tokio_tungstenite::connect_async(request).await {
        Ok((_, response)) => response.status().as_u16(),
        Err(tokio_tungstenite::tungstenite::Error::Http(response)) => response.status().as_u16(),
        Err(other) => panic!("unexpected error: {other}"),
    }
}

#[tokio::test]
async fn by_default_only_pages_of_the_same_site_may_connect() {
    let addr = start().await;
    // Another site's page, riding on the user's cookies: refused.
    assert_eq!(
        handshake(addr, "/echo", Some("https://evil.example".into())).await,
        403
    );
    // The site's own pages, and clients that are not browsers: accepted.
    assert_eq!(
        handshake(addr, "/echo", Some(format!("http://{addr}"))).await,
        101
    );
    assert_eq!(handshake(addr, "/echo", None).await, 101);
    // Opting out is explicit.
    assert_eq!(
        handshake(addr, "/open", Some("https://evil.example".into())).await,
        101
    );
}

#[tokio::test]
async fn a_malformed_handshake_key_is_refused() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let addr = start().await;
    let mut stream = tokio::net::TcpStream::connect(addr).await.unwrap();
    stream
        .write_all(
            b"GET /echo HTTP/1.1\r\nhost: x\r\nconnection: upgrade\r\nupgrade: websocket\r\n\
              sec-websocket-version: 13\r\nsec-websocket-key: not-a-key\r\n\r\n",
        )
        .await
        .unwrap();
    let mut buffer = [0u8; 256];
    let read = stream.read(&mut buffer).await.unwrap();
    let response = String::from_utf8_lossy(&buffer[..read]).into_owned();
    assert!(response.starts_with("HTTP/1.1 400"), "{response}");
}

#[tokio::test]
async fn an_encrypted_site_refuses_its_own_unencrypted_pages() {
    let addr = start().await;
    // Behind a proxy that terminates HTTPS, a plain-http page on the same
    // host may have been altered on the network: not the same site.
    let https = [("x-forwarded-proto", "https")];
    assert_eq!(
        handshake_with(addr, "/echo", Some(format!("http://{addr}")), &https).await,
        403
    );
    assert_eq!(
        handshake_with(addr, "/echo", Some(format!("https://{addr}")), &https).await,
        101
    );
}
