//! HTTPS over a real socket, with a certificate generated for the test.

use std::sync::Arc;
use std::time::Duration;

use rest_rs_http::tls::TlsConfig;
use rest_rs_http::{Request, Router, Server};
use rustls::pki_types::{CertificateDer, ServerName};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio_rustls::TlsConnector;

struct Running {
    addr: std::net::SocketAddr,
    certificate: CertificateDer<'static>,
}

async fn start() -> Running {
    let generated = rcgen::generate_simple_self_signed(vec!["localhost".to_owned()]).unwrap();
    let tls = TlsConfig::from_pem(
        generated.cert.pem().as_bytes(),
        generated.key_pair.serialize_pem().as_bytes(),
    )
    .unwrap();
    let app = Router::new().get("/", |_req: Request| async { "over tls" });
    #[cfg(feature = "ws")]
    let app = app.get("/socket", |mut req: Request| async move {
        rest_rs_http::ws::upgrade(&mut req, |_socket| async {})
    });
    let app = app.build().unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(
        Server::new(app)
            .tls(tls)
            .header_read_timeout(Duration::from_millis(300))
            .serve(listener, std::future::pending()),
    );
    Running {
        addr,
        certificate: generated.cert.der().clone(),
    }
}

fn connector(trusted: &CertificateDer<'static>, alpn: &[&[u8]]) -> TlsConnector {
    connector_with(rest_rs_crypto::provider(), trusted, alpn)
}

fn connector_with(
    provider: rustls::crypto::CryptoProvider,
    trusted: &CertificateDer<'static>,
    alpn: &[&[u8]],
) -> TlsConnector {
    let mut roots = rustls::RootCertStore::empty();
    roots.add(trusted.clone()).unwrap();
    let mut config = rustls::ClientConfig::builder_with_provider(Arc::new(provider))
        .with_safe_default_protocol_versions()
        .unwrap()
        .with_root_certificates(roots)
        .with_no_client_auth();
    config.alpn_protocols = alpn.iter().map(|protocol| protocol.to_vec()).collect();
    TlsConnector::from(Arc::new(config))
}

#[tokio::test]
async fn serves_https_and_negotiates_http2() {
    let server = start().await;
    let name = ServerName::try_from("localhost").unwrap();

    let tcp = TcpStream::connect(server.addr).await.unwrap();
    let mut tls = connector(&server.certificate, &[b"http/1.1"])
        .connect(name.clone(), tcp)
        .await
        .unwrap();
    tls.write_all(b"GET / HTTP/1.1\r\nhost: localhost\r\nconnection: close\r\n\r\n")
        .await
        .unwrap();
    let mut response = String::new();
    tls.read_to_string(&mut response).await.unwrap();
    assert!(response.starts_with("HTTP/1.1 200 OK"), "{response}");
    assert!(response.ends_with("over tls"), "{response}");

    let tcp = TcpStream::connect(server.addr).await.unwrap();
    let tls = connector(&server.certificate, &[b"h2", b"http/1.1"])
        .connect(name, tcp)
        .await
        .unwrap();
    assert_eq!(tls.get_ref().1.alpn_protocol(), Some(&b"h2"[..]));
}

#[tokio::test]
async fn plain_http_and_stalled_handshakes_do_not_get_through() {
    let server = start().await;

    // Plain HTTP to the TLS port: no HTTP response comes back.
    let mut plain = TcpStream::connect(server.addr).await.unwrap();
    plain
        .write_all(b"GET / HTTP/1.1\r\nhost: localhost\r\n\r\n")
        .await
        .unwrap();
    let mut received = Vec::new();
    let _ = tokio::time::timeout(Duration::from_secs(2), plain.read_to_end(&mut received)).await;
    assert!(!String::from_utf8_lossy(&received).contains("200 OK"));

    // A client that connects and never starts the handshake is disconnected.
    let mut silent = TcpStream::connect(server.addr).await.unwrap();
    let closed = tokio::time::timeout(Duration::from_secs(3), silent.read(&mut [0u8; 16])).await;
    assert!(
        matches!(closed, Ok(Ok(0)) | Ok(Err(_))),
        "the stalled connection stayed open: {closed:?}"
    );

    // The server is still healthy afterwards.
    let tcp = TcpStream::connect(server.addr).await.unwrap();
    let name = ServerName::try_from("localhost").unwrap();
    assert!(connector(&server.certificate, &[b"http/1.1"])
        .connect(name, tcp)
        .await
        .is_ok());
}

#[test]
fn bad_certificates_are_reported_at_startup() {
    let error =
        |cert: &[u8], key: &[u8]| format!("{:?}", TlsConfig::from_pem(cert, key).err().unwrap());
    assert!(error(b"", b"").contains("no certificate"));
    assert!(error(b"not pem", b"not pem").contains("no certificate"));

    let a = rcgen::generate_simple_self_signed(vec!["a.test".to_owned()]).unwrap();
    let b = rcgen::generate_simple_self_signed(vec!["b.test".to_owned()]).unwrap();
    assert!(error(a.cert.pem().as_bytes(), b"").contains("private key"));
    assert!(TlsConfig::from_pem(
        a.cert.pem().as_bytes(),
        b.key_pair.serialize_pem().as_bytes()
    )
    .is_err());
    assert!(TlsConfig::from_pem_files("/nonexistent/cert.pem", "/nonexistent/key.pem").is_err());
}

/// On a server that encrypts, the default WebSocket origin check wants an
/// encrypted page: `http://` on the same host is not the same site.
#[cfg(feature = "ws")]
#[tokio::test]
async fn websockets_over_tls_refuse_unencrypted_pages_of_the_same_host() {
    let server = start().await;
    let handshake = |origin: &'static str| {
        let certificate = server.certificate.clone();
        let addr = server.addr;
        async move {
            let tcp = TcpStream::connect(addr).await.unwrap();
            let mut tls = connector(&certificate, &[b"http/1.1"])
                .connect(ServerName::try_from("localhost").unwrap(), tcp)
                .await
                .unwrap();
            let request = format!(
                "GET /socket HTTP/1.1\r\nhost: localhost\r\nconnection: upgrade\r\nupgrade: websocket\r\n\
                 sec-websocket-version: 13\r\nsec-websocket-key: dGhlIHNhbXBsZSBub25jZQ==\r\norigin: {origin}\r\n\r\n"
            );
            tls.write_all(request.as_bytes()).await.unwrap();
            let mut buffer = [0u8; 64];
            let read = tls.read(&mut buffer).await.unwrap();
            String::from_utf8_lossy(&buffer[..read]).into_owned()
        }
    };
    let plain = handshake("http://localhost").await;
    assert!(plain.starts_with("HTTP/1.1 403"), "{plain}");
    let encrypted = handshake("https://localhost").await;
    assert!(encrypted.starts_with("HTTP/1.1 101"), "{encrypted}");
}

#[tokio::test]
async fn key_exchange_is_post_quantum_with_a_capable_client_and_classical_otherwise() {
    use rustls::NamedGroup;

    let server = start().await;
    let name = ServerName::try_from("localhost").unwrap();
    let group_with = |provider: rustls::crypto::CryptoProvider| {
        let (server, name) = (&server, name.clone());
        async move {
            let tcp = tokio::net::TcpStream::connect(server.addr).await.unwrap();
            let mut tls = connector_with(provider, &server.certificate, &[b"http/1.1"])
                .connect(name, tcp)
                .await
                .unwrap();
            // The connection carries a request, not only a handshake.
            tls.write_all(b"GET / HTTP/1.1\r\nhost: localhost\r\nconnection: close\r\n\r\n")
                .await
                .unwrap();
            let mut response = Vec::new();
            tls.read_to_end(&mut response).await.unwrap();
            assert!(String::from_utf8_lossy(&response).ends_with("over tls"));
            tls.get_ref()
                .1
                .negotiated_key_exchange_group()
                .unwrap()
                .name()
        }
    };

    assert_eq!(
        group_with(rest_rs_crypto::provider()).await,
        NamedGroup::X25519MLKEM768
    );
    // A client that has never heard of it is served as before.
    let classical = group_with(rest_rs_crypto::classical_provider()).await;
    assert!(!classical.post_quantum_secure(), "{classical:?}");
}
