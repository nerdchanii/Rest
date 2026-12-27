#![cfg(feature = "jwks")]
//! Keys are downloaded from the identity provider and follow its rotation.

use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use base64::engine::general_purpose::URL_SAFE_NO_PAD as BASE64;
use base64::Engine;
use rest_rs::{Request, Router, StatusCode};
use rest_rs_client::{HttpClient, RemoteJwks};
use ring::rand::SystemRandom;
use ring::signature::{EcdsaKeyPair, KeyPair, ECDSA_P256_SHA256_FIXED_SIGNING};
use serde_json::{json, Value};

struct Key {
    id: &'static str,
    pair: EcdsaKeyPair,
    random: SystemRandom,
}

impl Key {
    fn new(id: &'static str) -> Self {
        let random = SystemRandom::new();
        let pkcs8 =
            EcdsaKeyPair::generate_pkcs8(&ECDSA_P256_SHA256_FIXED_SIGNING, &random).unwrap();
        let pair =
            EcdsaKeyPair::from_pkcs8(&ECDSA_P256_SHA256_FIXED_SIGNING, pkcs8.as_ref(), &random)
                .unwrap();
        Self { id, pair, random }
    }

    fn jwks(&self) -> String {
        let point = self.pair.public_key().as_ref();
        json!({ "keys": [{
            "kty": "EC", "crv": "P-256", "kid": self.id,
            "x": BASE64.encode(&point[1..33]), "y": BASE64.encode(&point[33..]),
        }]})
        .to_string()
    }

    fn token(&self) -> String {
        let expires = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_secs()
            + 600;
        let unsigned = format!(
            "{}.{}",
            BASE64.encode(json!({"alg": "ES256", "kid": self.id}).to_string()),
            BASE64.encode(json!({"sub": "ada", "exp": expires}).to_string())
        );
        let signature = self.pair.sign(&self.random, unsigned.as_bytes()).unwrap();
        format!("{unsigned}.{}", BASE64.encode(signature.as_ref()))
    }
}

#[tokio::test]
async fn keys_are_fetched_and_follow_rotation() {
    let (old, new) = (Key::new("2025"), Key::new("2026"));
    // What the provider serves; `None` means it is broken right now.
    let served = Arc::new(Mutex::new(Some(old.jwks())));
    let provider = {
        let served = served.clone();
        Router::new().get("/jwks.json", move |_req: Request| {
            let served = served.lock().unwrap().clone();
            async move {
                match served {
                    Some(document) => (StatusCode::OK, document),
                    None => (StatusCode::SERVICE_UNAVAILABLE, "down".to_owned()),
                }
            }
        })
    };
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!(
        "http://127.0.0.1:{}/jwks.json",
        listener.local_addr().unwrap().port()
    );
    tokio::spawn(async move {
        let app = provider.build().unwrap();
        let _ = rest_rs::http::serve_with_shutdown(listener, app, std::future::pending()).await;
    });

    let jwks = RemoteJwks::new(HttpClient::new().unwrap(), &url);
    let verifier = Arc::new(jwks.verifier().await.unwrap());
    assert!(verifier.verify::<Value>(&old.token()).is_ok());
    assert!(verifier.verify::<Value>(&new.token()).is_err());

    // The provider is down, then answers rubbish: the keys in hand stay.
    *served.lock().unwrap() = None;
    assert!(jwks.refresh(&verifier).await.is_err());
    *served.lock().unwrap() = Some("{\"keys\": []}".into());
    assert!(jwks.refresh(&verifier).await.is_err());
    assert!(verifier.verify::<Value>(&old.token()).is_ok());

    // The provider rotates; the background refresh picks the new key up.
    *served.lock().unwrap() = Some(new.jwks());
    jwks.refresh_every(Duration::from_millis(50), verifier.clone());
    let mut rotated = false;
    for _ in 0..100 {
        tokio::time::sleep(Duration::from_millis(20)).await;
        if verifier.verify::<Value>(&new.token()).is_ok() {
            rotated = true;
            break;
        }
    }
    assert!(rotated);
    assert!(verifier.verify::<Value>(&old.token()).is_err());
}

#[tokio::test]
async fn keys_are_not_fetched_over_plain_http() {
    let http = HttpClient::new().unwrap();
    for url in [
        "http://login.example.com/jwks.json",
        "http://localhost.evil.example/jwks.json",
        "http://127.0.0.1.evil.example/jwks.json",
        "ftp://login.example.com/jwks.json",
    ] {
        let error = RemoteJwks::new(http.clone(), url)
            .fetch()
            .await
            .unwrap_err();
        assert!(
            format!("{error:?}").contains("https://"),
            "{url}: {error:?}"
        );
    }
}
