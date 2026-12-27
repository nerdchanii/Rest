use std::sync::Arc;
use std::time::Duration;

use rest_rs_auth::JwtVerifier;
use rest_rs_error::{Error, Result};

use crate::HttpClient;

/// Downloads an identity provider's signing keys (its JWKS document) and
/// keeps them fresh, so tokens signed with a rotated key keep verifying.
///
/// ```no_run
/// # async fn example() -> rest_rs::Result<()> {
/// use std::time::Duration;
/// use rest_rs_client::{HttpClient, RemoteJwks};
///
/// let http = HttpClient::new()?;
/// let jwks = RemoteJwks::new(http, "https://login.example.com/.well-known/jwks.json");
/// // Fails at startup when the keys cannot be fetched.
/// let verifier = jwks
///     .verifier()
///     .await?
///     .issuer("https://login.example.com/")
///     .audience("my-api");
/// let verifier = std::sync::Arc::new(verifier);
/// // Fetch again every hour, for as long as the application runs.
/// jwks.refresh_every(Duration::from_secs(3600), verifier.clone());
/// # Ok(()) }
/// ```
///
/// Only `https://` addresses are accepted (and `http://localhost` for
/// development): keys fetched over plain HTTP could be swapped by anyone
/// on the path, who could then sign their own tokens.
pub struct RemoteJwks {
    http: HttpClient,
    url: String,
}

impl RemoteJwks {
    pub fn new(http: HttpClient, url: impl Into<String>) -> Self {
        Self {
            http,
            url: url.into(),
        }
    }

    /// The document as text.
    pub async fn fetch(&self) -> Result<String> {
        let local = ["http://localhost", "http://127.0.0.1", "http://[::1]"]
            .iter()
            .any(|prefix| {
                self.url
                    .strip_prefix(prefix)
                    .is_some_and(|rest| rest.is_empty() || rest.starts_with([':', '/']))
            });
        if !self.url.starts_with("https://") && !local {
            return Err(Error::internal(
                "the JWKS address must be https:// (keys fetched over plain HTTP can be replaced in transit)",
            ));
        }
        self.http
            .get(&self.url)
            .send()
            .await?
            .success()?
            .text()
            .await
    }

    /// Fetch the keys and make a verifier from them. Set the issuer and
    /// audience on the result.
    pub async fn verifier(&self) -> Result<JwtVerifier> {
        JwtVerifier::from_jwks(&self.fetch().await?)
    }

    /// Fetch the keys once more and give them to `verifier`. When the
    /// fetch fails, or the document has no usable key, the verifier keeps
    /// the keys it has.
    pub async fn refresh(&self, verifier: &JwtVerifier) -> Result<()> {
        verifier.replace_keys(&self.fetch().await?)
    }

    /// Refresh `verifier` every `interval` in the background, until the
    /// verifier is dropped. A failed refresh is logged and tried again at
    /// the next interval; tokens keep verifying against the old keys.
    pub fn refresh_every(self, interval: Duration, verifier: Arc<JwtVerifier>) {
        let verifier = Arc::downgrade(&verifier);
        tokio::spawn(async move {
            loop {
                tokio::time::sleep(interval).await;
                let Some(verifier) = verifier.upgrade() else {
                    return;
                };
                if let Err(error) = self.refresh(&verifier).await {
                    tracing::warn!(
                        ?error,
                        "could not refresh the JWKS; keeping the current keys"
                    );
                }
            }
        });
    }
}
