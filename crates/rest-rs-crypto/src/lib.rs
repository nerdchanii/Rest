//! The TLS cryptography Rest.rs uses: a [rustls] provider that needs no C
//! toolchain to build and still offers post-quantum key exchange.
//!
//! ```
//! let provider = rest_rs_crypto::provider();
//! // Offered first; classical X25519 remains as the fallback.
//! assert_eq!(provider.kx_groups[0].name(), rustls::NamedGroup::X25519MLKEM768);
//! ```
//!
//! # What it is
//!
//! rustls' *ring* provider, plus one key exchange group: **X25519MLKEM768**
//! ([draft-ietf-tls-ecdhe-mlkem]), the hybrid that browsers and the large
//! CDNs have deployed. Both halves must be broken to recover a session's
//! keys:
//!
//! * X25519, from *ring* — what TLS has used for years
//! * ML-KEM-768 ([FIPS 203]), from the RustCrypto [`ml-kem`](ml_kem) crate
//!
//! This protects recorded traffic from being decrypted later by a quantum
//! computer. It changes nothing about certificates: authentication is
//! still RSA or ECDSA.
//!
//! # What this crate does and does not write itself
//!
//! It contains no cryptographic primitive. It joins two existing ones in
//! the way the standard prescribes (key shares and secrets concatenated,
//! ML-KEM first) and checks lengths. The `ml-kem` crate has **not been
//! independently audited**; because the exchange is a hybrid, a flaw in
//! it leaves a connection as strong as X25519 alone, which is what the
//! plain *ring* provider gives.
//!
//! A peer that does not know the hybrid group (older clients and servers)
//! negotiates X25519 or a NIST curve as before.
//!
//! [rustls]: https://docs.rs/rustls
//! [draft-ietf-tls-ecdhe-mlkem]: https://datatracker.ietf.org/doc/draft-ietf-tls-ecdhe-mlkem/
//! [FIPS 203]: https://csrc.nist.gov/pubs/fips/203/final

#![forbid(unsafe_code)]

mod hybrid;
mod mlkem;

use rustls::crypto::ring::kx_group::{SECP256R1, SECP384R1, X25519};
use rustls::crypto::{CryptoProvider, SupportedKxGroup};

pub use rustls;

/// The hybrid post-quantum key exchange group, TLS 1.3 only.
pub static X25519MLKEM768: &dyn SupportedKxGroup = &hybrid::X25519MlKem768;

/// The provider: *ring*'s cipher suites, signatures and key exchange, with
/// [`X25519MLKEM768`] preferred.
pub fn provider() -> CryptoProvider {
    // rustls deprecates this function for one reason: the provider it
    // returns has no post-quantum key exchange. Adding one is what this
    // crate is for.
    #[allow(deprecated)]
    let mut provider = rustls::crypto::ring::default_provider();
    // As a client, a share is sent for the first post-quantum group and
    // the first classical one. With X25519 as that classical group, the
    // share is the hybrid's own X25519 half (no extra bytes), and a server
    // without the hybrid — most of them, today — answers at once instead
    // of asking for another hello. This is the order browsers use.
    provider.kx_groups = vec![X25519MLKEM768, X25519, SECP256R1, SECP384R1];
    provider
}

/// [`provider`] without the post-quantum group, for talking to a peer that
/// fails on the larger handshake (rare middleboxes drop a ClientHello that
/// does not fit in one packet).
pub fn classical_provider() -> CryptoProvider {
    #[allow(deprecated)]
    rustls::crypto::ring::default_provider()
}

/// Make [`provider`] the process-wide default, unless the application has
/// already chosen one. Libraries that build TLS configurations without
/// being given a provider (HTTP clients, database drivers) then use it.
pub fn install_default() {
    let _ = provider().install_default();
}
