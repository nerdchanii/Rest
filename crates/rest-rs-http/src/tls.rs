//! HTTPS, behind the `tls` feature.
//!
//! ```no_run
//! use rest_rs_http::tls::TlsConfig;
//! use rest_rs_http::{Request, Result, Router, Server};
//!
//! # async fn run() -> Result<()> {
//! let app = Router::new().get("/", |_req: Request| async { "secure" }).build()?;
//! Server::new(app)
//!     .tls(TlsConfig::from_pem_files("cert.pem", "key.pem")?)
//!     .listen("0.0.0.0:443")
//!     .await
//! # }
//! ```
//!
//! TLS 1.2 and 1.3 with rustls defaults; HTTP/2 is negotiated with ALPN.

use std::path::Path;
use std::sync::Arc;

use rustls::pki_types::pem::PemObject;
use rustls::pki_types::{CertificateDer, PrivateKeyDer};
use tokio_rustls::TlsAcceptor;

use crate::error::{Error, Result};

/// A server certificate and its private key.
#[derive(Clone)]
pub struct TlsConfig {
    pub(crate) acceptor: TlsAcceptor,
}

impl TlsConfig {
    /// Read a PEM certificate chain (leaf first) and its PEM private key.
    pub fn from_pem_files(cert: impl AsRef<Path>, key: impl AsRef<Path>) -> Result<Self> {
        let read = |path: &Path| {
            std::fs::read(path)
                .map_err(|e| Error::internal(format!("cannot read `{}`: {e}", path.display())))
        };
        Self::from_pem(&read(cert.as_ref())?, &read(key.as_ref())?)
    }

    /// Like [`TlsConfig::from_pem_files`], from memory.
    pub fn from_pem(cert: &[u8], key: &[u8]) -> Result<Self> {
        let chain = CertificateDer::pem_slice_iter(cert)
            .collect::<std::result::Result<Vec<_>, _>>()
            .map_err(|e| Error::internal(format!("invalid certificate PEM: {e}")))?;
        if chain.is_empty() {
            return Err(Error::internal(
                "the certificate file contains no certificate",
            ));
        }
        let key = PrivateKeyDer::from_pem_slice(key)
            .map_err(|e| Error::internal(format!("invalid private key PEM: {e}")))?;

        // `ring` builds everywhere without a C toolchain setup. rustls marks it
        // deprecated because it has no post-quantum key exchange.
        #[allow(deprecated)]
        let provider = Arc::new(rustls::crypto::ring::default_provider());
        let mut config = rustls::ServerConfig::builder_with_provider(provider)
            .with_safe_default_protocol_versions()
            .map_err(|e| Error::internal(format!("TLS setup failed: {e}")))?
            .with_no_client_auth()
            .with_single_cert(chain, key)
            .map_err(|e| {
                Error::internal(format!("certificate and key do not fit together: {e}"))
            })?;
        config.alpn_protocols = vec![b"h2".to_vec(), b"http/1.1".to_vec()];
        Ok(Self {
            acceptor: TlsAcceptor::from(Arc::new(config)),
        })
    }
}
