//! Calls over HTTPS, to a server signed by a private authority.

use rest_rs::tls::TlsConfig;
use rest_rs::{Request, Router, Server, StatusCode};
use rest_rs_client::HttpClient;

#[tokio::test]
async fn https_calls_work_and_offer_post_quantum_key_exchange() {
    let made = rcgen::generate_simple_self_signed(vec!["localhost".to_owned()]).unwrap();
    let tls = TlsConfig::from_pem(
        made.cert.pem().as_bytes(),
        made.key_pair.serialize_pem().as_bytes(),
    )
    .unwrap();
    let app = Router::new()
        .get("/", |_req: Request| async { "secret" })
        .build()
        .unwrap();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!(
        "https://localhost:{}/",
        listener.local_addr().unwrap().port()
    );
    tokio::spawn(
        Server::new(app)
            .tls(tls)
            .serve(listener, std::future::pending()),
    );

    // An unknown authority is refused...
    let error = HttpClient::new()
        .unwrap()
        .get(&url)
        .send()
        .await
        .err()
        .unwrap();
    assert_eq!(error.status(), StatusCode::BAD_GATEWAY);
    // ...and accepted once trusted.
    let http = HttpClient::builder()
        .trust_certificate_pem(made.cert.pem())
        .build()
        .unwrap();
    assert_eq!(
        http.get(&url).send().await.unwrap().text().await.unwrap(),
        "secret"
    );

    // What the client offers first.
    let provider = rustls::crypto::CryptoProvider::get_default().unwrap();
    assert_eq!(
        provider.kx_groups[0].name(),
        rustls::NamedGroup::X25519MLKEM768
    );

    // Text that is not a certificate is an error at build time.
    assert!(HttpClient::builder()
        .trust_certificate_pem("nonsense")
        .build()
        .is_err());
}
