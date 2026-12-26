use std::time::{Duration, SystemTime, UNIX_EPOCH};

use base64::engine::general_purpose::URL_SAFE_NO_PAD as BASE64;
use base64::Engine;
use hmac::{Hmac, Mac};
use serde::de::DeserializeOwned;
use serde::Serialize;
use serde_json::Value;
use sha2::Sha256;

use crate::{Error, Result};

/// The only header this implementation writes and accepts.
const HEADER: &str = r#"{"alg":"HS256","typ":"JWT"}"#;
const MIN_SECRET_BYTES: usize = 32;

/// Signs and verifies JSON Web Tokens with HMAC-SHA256 (`HS256`).
///
/// ```
/// use std::time::Duration;
/// use rest_rs::auth::Jwt;
/// use serde::{Deserialize, Serialize};
///
/// #[derive(Serialize, Deserialize)]
/// struct Claims {
///     sub: String,
///     role: String,
/// }
///
/// # fn main() -> rest_rs::Result<()> {
/// let jwt = Jwt::hs256("a secret of at least thirty-two bytes!")?;
/// let token = jwt.sign(&Claims { sub: "42".into(), role: "admin".into() }, Duration::from_secs(900))?;
/// let claims: Claims = jwt.verify(&token)?;
/// assert_eq!(claims.sub, "42");
/// # Ok(())
/// # }
/// ```
///
/// * every token expires: `sign` always writes `exp`, `verify` always checks it
/// * only `HS256` is accepted, so a token cannot choose a weaker algorithm
/// * a token is signed, not encrypted: anyone holding it can read the claims
/// * a token cannot be revoked before it expires: keep lifetimes short
#[derive(Clone)]
pub struct Jwt {
    key: Hmac<Sha256>,
}

impl Jwt {
    /// `secret` must be at least 32 bytes of random data, the same on every
    /// instance. Load it from the environment, never from source code.
    pub fn hs256(secret: impl AsRef<[u8]>) -> Result<Self> {
        let secret = secret.as_ref();
        if secret.len() < MIN_SECRET_BYTES {
            return Err(Error::internal(format!(
                "the JWT secret must be at least {MIN_SECRET_BYTES} bytes, got {}",
                secret.len()
            )));
        }
        let key = Hmac::new_from_slice(secret)
            .map_err(|e| Error::internal(format!("invalid JWT secret: {e}")))?;
        Ok(Self { key })
    }

    /// A token carrying `claims`, valid for `ttl`. `claims` must serialize
    /// to a JSON object; `iat` and `exp` are added to it, replacing fields
    /// of those names in `claims`.
    pub fn sign<T: Serialize>(&self, claims: &T, ttl: Duration) -> Result<String> {
        let Value::Object(mut claims) = serde_json::to_value(claims)? else {
            return Err(Error::internal(
                "JWT claims must serialize to a JSON object",
            ));
        };
        let now = now();
        claims.insert("iat".to_owned(), now.into());
        claims.insert("exp".to_owned(), now.saturating_add(ttl.as_secs()).into());

        let unsigned = format!(
            "{}.{}",
            BASE64.encode(HEADER),
            BASE64.encode(serde_json::to_vec(&claims)?)
        );
        let mut mac = self.key.clone();
        mac.update(unsigned.as_bytes());
        let signature = BASE64.encode(mac.finalize().into_bytes());
        Ok(format!("{unsigned}.{signature}"))
    }

    /// The claims of a valid, unexpired token. Anything else is a `401`
    /// that does not say why, so an attacker learns nothing from it.
    pub fn verify<T: DeserializeOwned>(&self, token: &str) -> Result<T> {
        self.claims(token)
            .ok_or_else(|| Error::unauthorized("invalid or expired token"))
    }

    fn claims<T: DeserializeOwned>(&self, token: &str) -> Option<T> {
        let mut parts = token.split('.');
        let (header, payload, signature) = (parts.next()?, parts.next()?, parts.next()?);
        if parts.next().is_some() {
            return None;
        }

        // The signature is checked first, in constant time.
        let mut mac = self.key.clone();
        mac.update(header.as_bytes());
        mac.update(b".");
        mac.update(payload.as_bytes());
        mac.verify_slice(&BASE64.decode(signature).ok()?).ok()?;

        let header: Value = serde_json::from_slice(&BASE64.decode(header).ok()?).ok()?;
        if header.get("alg").and_then(Value::as_str) != Some("HS256") {
            return None;
        }

        let claims: Value = serde_json::from_slice(&BASE64.decode(payload).ok()?).ok()?;
        // Times may be written with a decimal point. One that is present
        // but not a number makes the token invalid rather than unchecked.
        let now = now() as f64;
        if claims.get("exp")?.as_f64()? <= now {
            return None;
        }
        if let Some(not_before) = claims.get("nbf") {
            if not_before.as_f64()? > now {
                return None;
            }
        }
        serde_json::from_value(claims).ok()
    }
}

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde::Deserialize;

    const SECRET: &str = "0123456789abcdef0123456789abcdef";

    #[derive(Debug, PartialEq, Serialize, Deserialize)]
    struct Claims {
        sub: String,
    }

    fn claims() -> Claims {
        Claims {
            sub: "user-1".into(),
        }
    }

    /// A token signed with `secret` from raw header and payload JSON.
    fn forge(secret: &str, header: &str, payload: &str) -> String {
        let unsigned = format!("{}.{}", BASE64.encode(header), BASE64.encode(payload));
        let mut mac = Hmac::<Sha256>::new_from_slice(secret.as_bytes()).unwrap();
        mac.update(unsigned.as_bytes());
        format!("{unsigned}.{}", BASE64.encode(mac.finalize().into_bytes()))
    }

    #[test]
    fn signs_and_verifies() {
        let jwt = Jwt::hs256(SECRET).unwrap();
        let token = jwt.sign(&claims(), Duration::from_secs(60)).unwrap();
        assert_eq!(token.split('.').count(), 3);
        assert_eq!(jwt.verify::<Claims>(&token).unwrap(), claims());
        // Interoperable: a standard HS256 token made elsewhere verifies too.
        let foreign = forge(
            SECRET,
            r#"{"typ":"JWT","alg":"HS256"}"#,
            r#"{"sub":"user-1","exp":99999999999}"#,
        );
        assert_eq!(jwt.verify::<Claims>(&foreign).unwrap(), claims());
    }

    #[test]
    fn rejects_everything_that_is_not_a_valid_unexpired_token() {
        let jwt = Jwt::hs256(SECRET).unwrap();
        let token = jwt.sign(&claims(), Duration::from_secs(60)).unwrap();
        let (unsigned, signature) = token.rsplit_once('.').unwrap();
        let payload = r#"{"sub":"user-1","exp":99999999999}"#;

        let rejected = [
            // signed with another key
            Jwt::hs256("another secret, also 32 bytes long!!")
                .unwrap()
                .sign(&claims(), Duration::from_secs(60))
                .unwrap(),
            // payload swapped under the original signature
            format!(
                "{}.{}.{signature}",
                unsigned.split('.').next().unwrap(),
                BASE64.encode(r#"{"sub":"admin","exp":99999999999}"#)
            ),
            // the "none" algorithm, with and without a signature
            format!(
                "{}.{}.",
                BASE64.encode(r#"{"alg":"none"}"#),
                BASE64.encode(payload)
            ),
            forge(SECRET, r#"{"alg":"none"}"#, payload),
            // correctly signed but for another algorithm
            forge(SECRET, r#"{"alg":"HS512","typ":"JWT"}"#, payload),
            // expired, no expiry, not yet valid
            jwt.sign(&claims(), Duration::ZERO).unwrap(),
            forge(SECRET, HEADER, r#"{"sub":"user-1"}"#),
            forge(
                SECRET,
                HEADER,
                r#"{"sub":"user-1","exp":99999999999,"nbf":99999999998}"#,
            ),
            // malformed
            String::new(),
            "a.b".to_owned(),
            format!("{token}.extra"),
            "not base64!.x.y".to_owned(),
        ];
        for token in rejected {
            let error = jwt.verify::<Claims>(&token).unwrap_err();
            assert_eq!(error.status(), crate::StatusCode::UNAUTHORIZED, "{token}");
            assert_eq!(error.message(), "invalid or expired token");
        }
    }

    #[test]
    fn short_secrets_and_non_object_claims_are_refused() {
        assert!(Jwt::hs256("too short").is_err());
        let jwt = Jwt::hs256(SECRET).unwrap();
        assert!(jwt.sign(&"just a string", Duration::from_secs(60)).is_err());
    }
}
