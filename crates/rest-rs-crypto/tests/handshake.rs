//! Real TLS handshakes, in memory, between this provider and others.

use std::io::{Read, Write};
use std::sync::Arc;

use rustls::crypto::CryptoProvider;
use rustls::pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer, ServerName};
use rustls::{ClientConfig, ClientConnection, NamedGroup, RootCertStore, ServerConfig};
use rustls::{ProtocolVersion, ServerConnection};

struct Identity {
    certificate: CertificateDer<'static>,
    key: Vec<u8>,
}

fn identity() -> Identity {
    let made = rcgen::generate_simple_self_signed(vec!["localhost".to_owned()]).unwrap();
    Identity {
        certificate: made.cert.der().clone(),
        key: made.key_pair.serialize_der(),
    }
}

fn server(provider: CryptoProvider, identity: &Identity) -> ServerConnection {
    let key = PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(identity.key.clone()));
    let config = ServerConfig::builder_with_provider(Arc::new(provider))
        .with_safe_default_protocol_versions()
        .unwrap()
        .with_no_client_auth()
        .with_single_cert(vec![identity.certificate.clone()], key)
        .unwrap();
    ServerConnection::new(Arc::new(config)).unwrap()
}

fn client(provider: CryptoProvider, identity: &Identity) -> ClientConnection {
    let mut roots = RootCertStore::empty();
    roots.add(identity.certificate.clone()).unwrap();
    let config = ClientConfig::builder_with_provider(Arc::new(provider))
        .with_safe_default_protocol_versions()
        .unwrap()
        .with_root_certificates(roots)
        .with_no_client_auth();
    ClientConnection::new(Arc::new(config), ServerName::try_from("localhost").unwrap()).unwrap()
}

/// What a finished handshake looked like.
#[derive(Debug, PartialEq)]
struct Outcome {
    group: NamedGroup,
    version: ProtocolVersion,
    /// How many times the client had to send a hello.
    client_flights: usize,
    client_hello_bytes: usize,
}

/// Run the handshake, then send data both ways.
fn connect(mut client: ClientConnection, mut server: ServerConnection) -> Result<Outcome, String> {
    let (mut client_flights, mut client_hello_bytes) = (0, 0);
    for _ in 0..20 {
        let mut to_server = Vec::new();
        while client.wants_write() {
            client.write_tls(&mut to_server).unwrap();
        }
        if !to_server.is_empty() {
            if client_flights == 0 {
                client_hello_bytes = to_server.len();
            }
            client_flights += 1;
        }
        let mut reader = &to_server[..];
        while !reader.is_empty() {
            server.read_tls(&mut reader).unwrap();
            server
                .process_new_packets()
                .map_err(|e| format!("server: {e}"))?;
        }
        let mut to_client = Vec::new();
        while server.wants_write() {
            server.write_tls(&mut to_client).unwrap();
        }
        let mut reader = &to_client[..];
        while !reader.is_empty() {
            client.read_tls(&mut reader).unwrap();
            client
                .process_new_packets()
                .map_err(|e| format!("client: {e}"))?;
        }
        if !client.is_handshaking() && !server.is_handshaking() {
            break;
        }
    }
    if client.is_handshaking() || server.is_handshaking() {
        return Err("the handshake did not finish".into());
    }

    // The keys each side derived really are the same: data gets through.
    client.writer().write_all(b"ping").unwrap();
    let mut wire = Vec::new();
    client.write_tls(&mut wire).unwrap();
    server.read_tls(&mut &wire[..]).unwrap();
    server
        .process_new_packets()
        .map_err(|e| format!("server: {e}"))?;
    let mut got = [0u8; 4];
    server.reader().read_exact(&mut got).unwrap();
    assert_eq!(&got, b"ping");
    server.writer().write_all(b"pong").unwrap();
    let mut wire = Vec::new();
    server.write_tls(&mut wire).unwrap();
    client.read_tls(&mut &wire[..]).unwrap();
    client
        .process_new_packets()
        .map_err(|e| format!("client: {e}"))?;
    client.reader().read_exact(&mut got).unwrap();
    assert_eq!(&got, b"pong");

    let group = client.negotiated_key_exchange_group().unwrap().name();
    assert_eq!(
        server.negotiated_key_exchange_group().unwrap().name(),
        group
    );
    Ok(Outcome {
        group,
        version: client.protocol_version().unwrap(),
        client_flights,
        client_hello_bytes,
    })
}

#[test]
fn two_ends_with_this_provider_use_the_hybrid() {
    let identity = identity();
    let outcome = connect(
        client(rest_rs_crypto::provider(), &identity),
        server(rest_rs_crypto::provider(), &identity),
    )
    .unwrap();
    assert_eq!(outcome.group, NamedGroup::X25519MLKEM768);
    assert_eq!(outcome.version, ProtocolVersion::TLSv1_3);
    // No extra round trip, and the hello carries the 1184-byte key.
    assert_eq!(outcome.client_flights, 2, "hello, then finished");
    assert!(
        outcome.client_hello_bytes > 1184,
        "{}",
        outcome.client_hello_bytes
    );
}

#[test]
fn peers_without_the_hybrid_fall_back_to_classical_groups() {
    let identity = identity();
    let only = |name: NamedGroup| {
        let mut provider = rest_rs_crypto::classical_provider();
        provider.kx_groups.retain(|group| group.name() == name);
        provider
    };
    // A server that knows X25519 but not the hybrid, like most deployed
    // today: it takes the X25519 half of the share the client already sent.
    let outcome = connect(
        client(rest_rs_crypto::provider(), &identity),
        server(only(NamedGroup::X25519), &identity),
    )
    .unwrap();
    assert_eq!(outcome.group, NamedGroup::X25519);
    assert_eq!(outcome.client_flights, 2, "no second hello was needed");

    // A server that insists on a curve the client sent no share for: one
    // more round trip, and it still works.
    let outcome = connect(
        client(rest_rs_crypto::provider(), &identity),
        server(only(NamedGroup::secp256r1), &identity),
    )
    .unwrap();
    assert_eq!(outcome.group, NamedGroup::secp256r1);
    assert_eq!(outcome.client_flights, 3);

    // An older client.
    let outcome = connect(
        client(only(NamedGroup::X25519), &identity),
        server(rest_rs_crypto::provider(), &identity),
    )
    .unwrap();
    assert_eq!(outcome.group, NamedGroup::X25519);
    // rustls without this crate, either way round.
    for (c, s) in [
        (
            rest_rs_crypto::provider(),
            rest_rs_crypto::classical_provider(),
        ),
        (
            rest_rs_crypto::classical_provider(),
            rest_rs_crypto::provider(),
        ),
    ] {
        let outcome = connect(client(c, &identity), server(s, &identity)).unwrap();
        assert!(!outcome.group.post_quantum_secure());
    }

    // A client that only has NIST curves.
    let outcome = connect(
        client(only(NamedGroup::secp256r1), &identity),
        server(rest_rs_crypto::provider(), &identity),
    )
    .unwrap();
    assert_eq!(outcome.group, NamedGroup::secp256r1);
}

#[test]
fn tls_1_2_still_works_and_never_uses_the_hybrid() {
    let identity = identity();
    let key = PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(identity.key.clone()));
    let config = ServerConfig::builder_with_provider(Arc::new(rest_rs_crypto::provider()))
        .with_protocol_versions(&[&rustls::version::TLS12])
        .unwrap()
        .with_no_client_auth()
        .with_single_cert(vec![identity.certificate.clone()], key)
        .unwrap();
    let old_server = ServerConnection::new(Arc::new(config)).unwrap();
    let outcome = connect(client(rest_rs_crypto::provider(), &identity), old_server).unwrap();
    assert_eq!(outcome.version, ProtocolVersion::TLSv1_2);
    assert!(!outcome.group.post_quantum_secure());
}

#[test]
fn malformed_key_shares_are_refused() {
    let group = rest_rs_crypto::X25519MLKEM768;
    let refused = |result: Result<_, rustls::Error>| {
        matches!(
            result.map(|_: Vec<u8>| ()),
            Err(rustls::Error::PeerMisbehaved(
                rustls::PeerMisbehaved::InvalidKeyShare
            ))
        )
    };
    let as_server = |share: &[u8]| group.start_and_complete(share).map(|done| done.pub_key);
    let as_client = |share: &[u8]| {
        group
            .start()
            .unwrap()
            .complete(share)
            .map(|secret| secret.secret_bytes().to_vec())
    };

    let good_client_share = group.start().unwrap().pub_key().to_vec();
    assert_eq!(good_client_share.len(), 1184 + 32);
    let good_server_share = as_server(&good_client_share).unwrap();
    assert_eq!(good_server_share.len(), 1088 + 32);

    // Wrong lengths, both directions.
    for length in [0, 1, 32, 1184, 1215, 1217, 1120, 4096] {
        assert!(
            refused(as_server(&vec![1u8; length])),
            "client share of {length}"
        );
    }
    for length in [0, 1, 32, 1088, 1119, 1121, 1216, 4096] {
        assert!(
            refused(as_client(&vec![1u8; length])),
            "server share of {length}"
        );
    }
    // The right length, but not an ML-KEM key: coefficients out of range
    // (the check FIPS 203 requires of whoever encapsulates).
    let mut out_of_range = good_client_share.clone();
    out_of_range[..1184].fill(0xff);
    assert!(refused(as_server(&out_of_range)));
    // An all-zero X25519 share gives an all-zero secret: refused by ring.
    let mut zero_point = good_client_share.clone();
    zero_point[1184..].fill(0);
    assert!(as_server(&zero_point).is_err());
}

#[test]
fn both_sides_derive_the_same_64_byte_secret_and_never_the_same_twice() {
    let group = rest_rs_crypto::X25519MLKEM768;
    let mut seen = std::collections::HashSet::new();
    for _ in 0..50 {
        let client = group.start().unwrap();
        let server = group.start_and_complete(client.pub_key()).unwrap();
        let client_secret = client.complete(&server.pub_key).unwrap();
        assert_eq!(client_secret.secret_bytes(), server.secret.secret_bytes());
        assert_eq!(client_secret.secret_bytes().len(), 64);
        assert!(seen.insert(client_secret.secret_bytes().to_vec()));
    }

    // A ciphertext altered in transit gives the two sides different
    // secrets (so the handshake fails), not an error that would tell an
    // attacker which alterations are "valid".
    let client = group.start().unwrap();
    let mut server = group.start_and_complete(client.pub_key()).unwrap();
    server.pub_key[10] ^= 1;
    let client_secret = client.complete(&server.pub_key).unwrap();
    assert_ne!(client_secret.secret_bytes(), server.secret.secret_bytes());
    // Only the post-quantum half differs.
    assert_ne!(
        client_secret.secret_bytes()[..32],
        server.secret.secret_bytes()[..32]
    );
    assert_eq!(
        client_secret.secret_bytes()[32..],
        server.secret.secret_bytes()[32..]
    );
}

#[test]
fn a_tampered_handshake_fails() {
    // Flip a byte of the server's first flight: the transcript no longer
    // matches and the client must refuse.
    let identity = identity();
    let mut client = client(rest_rs_crypto::provider(), &identity);
    let mut server = server(rest_rs_crypto::provider(), &identity);
    let mut wire = Vec::new();
    client.write_tls(&mut wire).unwrap();
    server.read_tls(&mut &wire[..]).unwrap();
    server.process_new_packets().unwrap();
    let mut reply = Vec::new();
    while server.wants_write() {
        server.write_tls(&mut reply).unwrap();
    }
    // Inside the key share of the ServerHello.
    reply[200] ^= 1;
    let mut reader = &reply[..];
    let mut failed = false;
    while !reader.is_empty() {
        client.read_tls(&mut reader).unwrap();
        if client.process_new_packets().is_err() {
            failed = true;
            break;
        }
    }
    assert!(failed);
}

/// Against an independent implementation of the same standard (AWS-LC,
/// through rustls' own provider).
#[cfg(target_os = "linux")]
mod interoperability {
    use super::*;

    fn other() -> CryptoProvider {
        let provider = rustls::crypto::aws_lc_rs::default_provider();
        assert_eq!(provider.kx_groups[0].name(), NamedGroup::X25519MLKEM768);
        provider
    }

    #[test]
    fn our_client_and_their_server_agree_on_the_hybrid() {
        let identity = identity();
        for _ in 0..20 {
            let outcome = connect(
                client(rest_rs_crypto::provider(), &identity),
                server(other(), &identity),
            )
            .unwrap();
            assert_eq!(outcome.group, NamedGroup::X25519MLKEM768);
        }
    }

    #[test]
    fn their_client_and_our_server_agree_on_the_hybrid() {
        let identity = identity();
        for _ in 0..20 {
            let outcome = connect(
                client(other(), &identity),
                server(rest_rs_crypto::provider(), &identity),
            )
            .unwrap();
            assert_eq!(outcome.group, NamedGroup::X25519MLKEM768);
        }
    }

    #[test]
    fn the_two_implementations_compute_the_same_secrets_directly() {
        let (ours, theirs) = (rest_rs_crypto::X25519MLKEM768, other().kx_groups[0]);
        for (client_side, server_side) in [(ours, theirs), (theirs, ours)] {
            for _ in 0..50 {
                let client = client_side.start().unwrap();
                let server = server_side.start_and_complete(client.pub_key()).unwrap();
                let secret = client.complete(&server.pub_key).unwrap();
                assert_eq!(secret.secret_bytes(), server.secret.secret_bytes());
            }
        }
    }
}
