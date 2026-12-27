# rest-rs-crypto

The TLS cryptography used by [Rest.rs](https://github.com/nerdchanii/rest): a [rustls](https://docs.rs/rustls) provider with **post-quantum hybrid key exchange** that builds without a C toolchain.

```rust
let provider = rest_rs_crypto::provider();
let config = rustls::ServerConfig::builder_with_provider(provider.into())
    .with_safe_default_protocol_versions()?
    .with_no_client_auth()
    .with_single_cert(chain, key)?;
```

- rustls' *ring* provider, plus **X25519MLKEM768** (the hybrid browsers and large CDNs have deployed), preferred over classical groups
- Peers without it negotiate X25519 or a NIST curve as before, with no extra round trip in the common case
- Usable with any rustls-based library, not only Rest.rs

## What is and is not written here

This crate contains no cryptographic primitive. It joins X25519 (from *ring*) and ML-KEM-768 (from the RustCrypto [`ml-kem`](https://docs.rs/ml-kem) crate) as the standard prescribes.

- `ml-kem` has **not been independently audited**. Because the exchange is a hybrid, a flaw in it leaves a connection as strong as X25519 alone.
- Interoperability is tested against AWS-LC (through rustls' own provider), in both directions.
- This is not a FIPS-validated module.
- It protects key exchange only. Certificates are still RSA or ECDSA.
