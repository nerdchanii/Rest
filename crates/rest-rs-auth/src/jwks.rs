//! Verifying tokens issued by someone else (an identity provider), behind
//! the `jwks` feature.

use std::collections::HashMap;
use std::sync::RwLock;
use std::time::{SystemTime, UNIX_EPOCH};

use base64::engine::general_purpose::URL_SAFE_NO_PAD as BASE64;
use base64::Engine;
use ring::signature;
use serde::de::DeserializeOwned;
use serde_json::Value;

use rest_rs_error::{Error, Result};

/// Verifies `RS256` and `ES256` tokens against a set of public keys (a
/// JWKS), as published by identity providers such as Auth0, Cognito,
/// Keycloak, Google or Supabase.
///
/// ```
/// # fn demo(jwks_json: &str, token: &str) -> rest_rs::Result<()> {
/// use rest_rs::auth::JwtVerifier;
///
/// #[derive(serde::Deserialize)]
/// struct Claims {
///     sub: String,
/// }
///
/// // `jwks_json` is the body of the provider's `/.well-known/jwks.json`.
/// let verifier = JwtVerifier::from_jwks(jwks_json)?
///     .issuer("https://example.auth0.com/")
///     .audience("https://api.example.com");
/// let claims: Claims = verifier.verify(token)?;
/// # Ok(())
/// # }
/// ```
///
/// * the key is chosen by the token's `kid`; a token without one is accepted
///   only when the set holds a single key
/// * the token's `alg` must match the key's type: a token cannot pick its
///   own algorithm, and `none` and `HS256` are never accepted
/// * `exp` is required; `nbf` is honoured; `iss` and `aud` are checked when
///   set here — set both, or tokens issued for other applications pass
/// * this type does not download anything: fetch the JWKS with your HTTP
///   client at startup and call [`JwtVerifier::replace_keys`] when the
///   provider rotates keys (for example from a scheduled job)
pub struct JwtVerifier {
    keys: RwLock<HashMap<String, Key>>,
    issuer: Option<String>,
    audience: Option<String>,
    leeway: u64,
}

enum Key {
    Rsa {
        n: Vec<u8>,
        e: Vec<u8>,
    },
    /// The uncompressed P-256 point: `0x04 || x || y`.
    P256(Vec<u8>),
}

impl JwtVerifier {
    /// Parse a JWKS document. Keys of other types are skipped; a document
    /// with no usable key is an error.
    pub fn from_jwks(json: &str) -> Result<Self> {
        Ok(Self {
            keys: RwLock::new(parse(json)?),
            issuer: None,
            audience: None,
            leeway: 0,
        })
    }

    /// Require the `iss` claim to be exactly this.
    pub fn issuer(mut self, issuer: impl Into<String>) -> Self {
        self.issuer = Some(issuer.into());
        self
    }

    /// Require the `aud` claim to be, or contain, this.
    pub fn audience(mut self, audience: impl Into<String>) -> Self {
        self.audience = Some(audience.into());
        self
    }

    /// Tolerate this many seconds of clock difference with the issuer when
    /// checking `exp` and `nbf`. The default is none.
    pub fn leeway_seconds(mut self, seconds: u64) -> Self {
        self.leeway = seconds;
        self
    }

    /// Swap in a newly fetched JWKS. On error the current keys are kept.
    pub fn replace_keys(&self, json: &str) -> Result<()> {
        let keys = parse(json)?;
        *self
            .keys
            .write()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = keys;
        Ok(())
    }

    /// The claims of a valid token. Anything else is a `401` that does not
    /// say why.
    pub fn verify<T: DeserializeOwned>(&self, token: &str) -> Result<T> {
        self.claims(token)
            .ok_or_else(|| Error::unauthorized("invalid or expired token"))
    }

    fn claims<T: DeserializeOwned>(&self, token: &str) -> Option<T> {
        let mut parts = token.split('.');
        let (header_part, payload_part, signature_part) =
            (parts.next()?, parts.next()?, parts.next()?);
        if parts.next().is_some() {
            return None;
        }
        let header: Value = serde_json::from_slice(&BASE64.decode(header_part).ok()?).ok()?;
        let algorithm = header.get("alg")?.as_str()?;
        // `crit` lists extensions the verifier must understand; none are.
        if header.get("crit").is_some() {
            return None;
        }
        let signature = BASE64.decode(signature_part).ok()?;
        let message = &token.as_bytes()[..header_part.len() + 1 + payload_part.len()];

        {
            let keys = self
                .keys
                .read()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            let key = match header.get("kid").and_then(Value::as_str) {
                Some(id) => keys.get(id)?,
                None if keys.len() == 1 => keys.values().next()?,
                None => return None,
            };
            // The key decides the algorithm; the header only has to agree.
            match (key, algorithm) {
                (Key::Rsa { n, e }, "RS256") => signature::RsaPublicKeyComponents { n, e }
                    .verify(&signature::RSA_PKCS1_2048_8192_SHA256, message, &signature)
                    .ok()?,
                (Key::P256(point), "ES256") => {
                    signature::UnparsedPublicKey::new(&signature::ECDSA_P256_SHA256_FIXED, point)
                        .verify(message, &signature)
                        .ok()?
                }
                _ => return None,
            }
        }

        let claims: Value = serde_json::from_slice(&BASE64.decode(payload_part).ok()?).ok()?;
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |elapsed| elapsed.as_secs());
        // Providers write these as integers; some write a decimal point.
        let seconds = |name: &str| {
            claims
                .get(name)
                .and_then(Value::as_f64)
                .map(|value| value as u64)
        };
        if seconds("exp")?.saturating_add(self.leeway) <= now {
            return None;
        }
        // A `nbf` that is there but unreadable is not "no restriction".
        if claims.get("nbf").is_some_and(|value| !value.is_null())
            && seconds("nbf")? > now.saturating_add(self.leeway)
        {
            return None;
        }
        if let Some(issuer) = &self.issuer {
            if claims.get("iss")?.as_str()? != issuer {
                return None;
            }
        }
        if let Some(audience) = &self.audience {
            let matches = match claims.get("aud")? {
                Value::String(one) => one == audience,
                Value::Array(many) => many.iter().any(|value| value.as_str() == Some(audience)),
                _ => false,
            };
            if !matches {
                return None;
            }
        }
        serde_json::from_value(claims).ok()
    }
}

fn parse(json: &str) -> Result<HashMap<String, Key>> {
    let invalid = |reason: &str| Error::internal(format!("invalid JWKS: {reason}"));
    let document: Value = serde_json::from_str(json).map_err(|e| invalid(&e.to_string()))?;
    let list = document
        .get("keys")
        .and_then(Value::as_array)
        .ok_or_else(|| invalid("no `keys` array"))?;

    let mut keys = HashMap::new();
    for (index, jwk) in list.iter().enumerate() {
        // Keys meant for encryption are not for checking signatures.
        if jwk
            .get("use")
            .and_then(Value::as_str)
            .is_some_and(|usage| usage != "sig")
        {
            continue;
        }
        let part = |name: &str| {
            jwk.get(name)
                .and_then(Value::as_str)
                .and_then(|text| BASE64.decode(text).ok())
        };
        // A key declared for another algorithm (RS512, PS256, ...) must
        // not be used for the ones checked here.
        let declared = jwk.get("alg").and_then(Value::as_str);
        let fits = |algorithm: &str| declared.is_none_or(|alg| alg == algorithm);
        let key = match jwk.get("kty").and_then(Value::as_str) {
            Some("RSA") if !fits("RS256") => continue,
            Some("EC") if !fits("ES256") => continue,
            Some("RSA") => match (part("n"), part("e")) {
                (Some(n), Some(e)) => Key::Rsa { n, e },
                _ => continue,
            },
            Some("EC") if jwk.get("crv").and_then(Value::as_str) == Some("P-256") => {
                match (part("x"), part("y")) {
                    (Some(x), Some(y)) if x.len() == 32 && y.len() == 32 => {
                        let mut point = Vec::with_capacity(65);
                        point.push(4);
                        point.extend(x);
                        point.extend(y);
                        Key::P256(point)
                    }
                    _ => continue,
                }
            }
            _ => continue,
        };
        // A key without an id can only be found when it is the only one.
        let id = jwk
            .get("kid")
            .and_then(Value::as_str)
            .map_or_else(|| format!("#{index}"), str::to_owned);
        keys.insert(id, key);
    }
    if keys.is_empty() {
        return Err(invalid("no RSA or P-256 signing key found"));
    }
    Ok(keys)
}
