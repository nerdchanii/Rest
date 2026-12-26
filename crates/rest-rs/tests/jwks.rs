//! Verifying tokens signed by an identity provider's keys.

use std::time::{SystemTime, UNIX_EPOCH};

use base64::engine::general_purpose::URL_SAFE_NO_PAD as BASE64;
use base64::Engine;
use rest_rs::auth::JwtVerifier;
use rest_rs::StatusCode;
use ring::rand::SystemRandom;
use ring::signature::{
    EcdsaKeyPair, KeyPair, RsaKeyPair, ECDSA_P256_SHA256_FIXED_SIGNING, RSA_PKCS1_SHA256,
};
use serde::Deserialize;
use serde_json::{json, Value};

#[derive(Debug, Deserialize, PartialEq)]
struct Claims {
    sub: String,
}

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs()
}

struct Issuer {
    rsa: RsaKeyPair,
    ec: EcdsaKeyPair,
    random: SystemRandom,
}

impl Issuer {
    fn new() -> Self {
        let random = SystemRandom::new();
        let rsa = RsaKeyPair::from_pkcs8(include_bytes!("data/test-rsa-key.pk8")).unwrap();
        let pkcs8 =
            EcdsaKeyPair::generate_pkcs8(&ECDSA_P256_SHA256_FIXED_SIGNING, &random).unwrap();
        let ec =
            EcdsaKeyPair::from_pkcs8(&ECDSA_P256_SHA256_FIXED_SIGNING, pkcs8.as_ref(), &random)
                .unwrap();
        Self { rsa, ec, random }
    }

    fn jwks(&self) -> String {
        let public = ring::rsa::PublicKeyComponents::<Vec<u8>>::from(self.rsa.public());
        let point = self.ec.public_key().as_ref();
        json!({ "keys": [
            {
                "kty": "RSA", "kid": "rsa-1", "use": "sig", "alg": "RS256",
                "n": BASE64.encode(&public.n),
                "e": BASE64.encode(&public.e),
            },
            { "kty": "EC", "crv": "P-256", "kid": "ec-1", "x": BASE64.encode(&point[1..33]), "y": BASE64.encode(&point[33..]) },
            { "kty": "RSA", "kid": "enc-1", "use": "enc", "n": "AQAB", "e": "AQAB" },
            { "kty": "OKP", "crv": "Ed25519", "kid": "ed-1", "x": "AAAA" },
        ]})
        .to_string()
    }

    fn token(&self, header: Value, claims: Value) -> String {
        let unsigned = format!(
            "{}.{}",
            BASE64.encode(header.to_string()),
            BASE64.encode(claims.to_string())
        );
        let signature = match header["alg"].as_str() {
            Some("ES256") => self
                .ec
                .sign(&self.random, unsigned.as_bytes())
                .unwrap()
                .as_ref()
                .to_vec(),
            _ => {
                let mut signature = vec![0; self.rsa.public().modulus_len()];
                self.rsa
                    .sign(
                        &RSA_PKCS1_SHA256,
                        &self.random,
                        unsigned.as_bytes(),
                        &mut signature,
                    )
                    .unwrap();
                signature
            }
        };
        format!("{unsigned}.{}", BASE64.encode(signature))
    }
}

fn claims() -> Value {
    json!({ "sub": "user-1", "iss": "https://issuer.test/", "aud": ["api", "other"], "exp": now() + 600 })
}

#[test]
fn verifies_rs256_and_es256_tokens() {
    let issuer = Issuer::new();
    let verifier = JwtVerifier::from_jwks(&issuer.jwks())
        .unwrap()
        .issuer("https://issuer.test/")
        .audience("api");

    let rs = issuer.token(json!({ "alg": "RS256", "kid": "rsa-1" }), claims());
    assert_eq!(
        verifier.verify::<Claims>(&rs).unwrap(),
        Claims {
            sub: "user-1".into()
        }
    );
    let es = issuer.token(json!({ "alg": "ES256", "kid": "ec-1" }), claims());
    assert_eq!(
        verifier.verify::<Claims>(&es).unwrap(),
        Claims {
            sub: "user-1".into()
        }
    );

    // A single string audience works too.
    let mut single = claims();
    single["aud"] = "api".into();
    assert!(verifier
        .verify::<Claims>(&issuer.token(json!({ "alg": "RS256", "kid": "rsa-1" }), single))
        .is_ok());
}

#[test]
fn rejects_tokens_that_do_not_check_out() {
    let issuer = Issuer::new();
    let verifier = JwtVerifier::from_jwks(&issuer.jwks())
        .unwrap()
        .issuer("https://issuer.test/")
        .audience("api");
    let rs = json!({ "alg": "RS256", "kid": "rsa-1" });
    let change = |name: &str, value: Value| {
        let mut changed = claims();
        changed[name] = value;
        changed
    };
    let mut without_exp = claims();
    without_exp.as_object_mut().unwrap().remove("exp");

    let good = issuer.token(rs.clone(), claims());
    let (head, signature) = good.rsplit_once('.').unwrap();
    let forged_payload = BASE64.encode(change("sub", "admin".into()).to_string());
    let cases = [
        (
            "expired",
            issuer.token(rs.clone(), change("exp", (now() - 1).into())),
        ),
        ("no exp", issuer.token(rs.clone(), without_exp)),
        (
            "not yet valid",
            issuer.token(rs.clone(), change("nbf", (now() + 600).into())),
        ),
        (
            "unreadable nbf",
            issuer.token(rs.clone(), change("nbf", "9999999999".into())),
        ),
        (
            "critical extension nobody understands",
            issuer.token(
                json!({ "alg": "RS256", "kid": "rsa-1", "crit": ["exp"] }),
                claims(),
            ),
        ),
        (
            "wrong issuer",
            issuer.token(rs.clone(), change("iss", "https://evil.test/".into())),
        ),
        (
            "wrong audience",
            issuer.token(rs.clone(), change("aud", "someone-else".into())),
        ),
        (
            "unknown kid",
            issuer.token(json!({ "alg": "RS256", "kid": "nope" }), claims()),
        ),
        (
            "no kid among several keys",
            issuer.token(json!({ "alg": "RS256" }), claims()),
        ),
        // Signed with the EC key while naming the RSA key, and the reverse.
        (
            "alg does not match key",
            issuer.token(json!({ "alg": "ES256", "kid": "rsa-1" }), claims()),
        ),
        (
            "alg does not match key 2",
            issuer.token(json!({ "alg": "RS256", "kid": "ec-1" }), claims()),
        ),
        (
            "encryption key",
            issuer.token(json!({ "alg": "RS256", "kid": "enc-1" }), claims()),
        ),
        (
            "alg none",
            format!(
                "{}.{}.",
                BASE64.encode(r#"{"alg":"none","kid":"rsa-1"}"#),
                BASE64.encode(claims().to_string())
            ),
        ),
        (
            "changed payload",
            format!(
                "{}.{forged_payload}.{signature}",
                head.split('.').next().unwrap()
            ),
        ),
        ("extra part", format!("{good}.x")),
        ("garbage", "not-a-token".to_owned()),
    ];
    for (name, token) in cases {
        let error = verifier.verify::<Claims>(&token).expect_err(name);
        assert_eq!(error.status(), StatusCode::UNAUTHORIZED, "{name}");
    }
    assert!(verifier.verify::<Claims>(&good).is_ok());
}

#[test]
fn keys_can_be_rotated_and_bad_documents_are_refused() {
    let issuer = Issuer::new();
    let verifier = JwtVerifier::from_jwks(&issuer.jwks())
        .unwrap()
        .leeway_seconds(30);
    let token = issuer.token(json!({ "alg": "ES256", "kid": "ec-1" }), claims());
    assert!(verifier.verify::<Claims>(&token).is_ok());
    // Leeway covers a token that expired a moment ago.
    let mut just_expired = claims();
    just_expired["exp"] = (now() - 5).into();
    assert!(verifier
        .verify::<Claims>(&issuer.token(json!({ "alg": "ES256", "kid": "ec-1" }), just_expired))
        .is_ok());

    // A failed replacement keeps the old keys.
    assert!(verifier.replace_keys(r#"{"keys":[]}"#).is_err());
    assert!(verifier.replace_keys("not json").is_err());
    assert!(verifier.verify::<Claims>(&token).is_ok());

    // After rotation to another issuer's keys the old token is refused.
    let other = Issuer::new();
    verifier.replace_keys(&other.jwks()).unwrap();
    assert!(verifier.verify::<Claims>(&token).is_err());
    assert!(verifier
        .verify::<Claims>(&other.token(json!({ "alg": "ES256", "kid": "ec-1" }), claims()))
        .is_ok());

    // With a single key, a token without `kid` is accepted.
    let point = issuer.ec.public_key().as_ref();
    let single = json!({ "keys": [{ "kty": "EC", "crv": "P-256", "x": BASE64.encode(&point[1..33]), "y": BASE64.encode(&point[33..]) }] });
    let verifier = JwtVerifier::from_jwks(&single.to_string()).unwrap();
    assert!(verifier
        .verify::<Claims>(&issuer.token(json!({ "alg": "ES256" }), claims()))
        .is_ok());
}

#[test]
fn keys_declared_for_another_algorithm_are_not_used() {
    let issuer = Issuer::new();
    // The same RSA key, but published for RS512 only.
    let jwks = issuer
        .jwks()
        .replace("\"alg\":\"RS256\"", "\"alg\":\"RS512\"");
    assert_ne!(jwks, issuer.jwks(), "the document was changed");
    let verifier = JwtVerifier::from_jwks(&jwks).unwrap();
    let token = issuer.token(json!({ "alg": "RS256", "kid": "rsa-1" }), claims());
    assert!(verifier.verify::<Value>(&token).is_err());
    // The other key in the document still works.
    let token = issuer.token(json!({ "alg": "ES256", "kid": "ec-1" }), claims());
    assert!(verifier.verify::<Value>(&token).is_ok());
}
