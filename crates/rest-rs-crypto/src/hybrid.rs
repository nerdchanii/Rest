//! X25519MLKEM768: the two exchanges run side by side, their key shares
//! and secrets concatenated with ML-KEM first.

use rustls::crypto::ring::kx_group::X25519;
use rustls::crypto::{ActiveKeyExchange, CompletedKeyExchange, SharedSecret, SupportedKxGroup};
use rustls::ffdhe_groups::FfdheGroup;
use rustls::{Error, NamedGroup, PeerMisbehaved, ProtocolVersion};

use crate::mlkem;

const X25519_LEN: usize = 32;
const INVALID_KEY_SHARE: Error = Error::PeerMisbehaved(PeerMisbehaved::InvalidKeyShare);

#[derive(Debug)]
pub(crate) struct X25519MlKem768;

impl SupportedKxGroup for X25519MlKem768 {
    /// The client's first step.
    fn start(&self) -> Result<Box<dyn ActiveKeyExchange>, Error> {
        let classical = X25519.start()?;
        let post_quantum = mlkem::KeyPair::generate();
        let share = [&post_quantum.encapsulation_key[..], classical.pub_key()].concat();
        Ok(Box::new(Active {
            classical,
            post_quantum,
            share,
        }))
    }

    /// The server's only step.
    fn start_and_complete(&self, client_share: &[u8]) -> Result<CompletedKeyExchange, Error> {
        if client_share.len() != mlkem::ENCAPSULATION_KEY_LEN + X25519_LEN {
            return Err(INVALID_KEY_SHARE);
        }
        let (encapsulation_key, classical_share) =
            client_share.split_at(mlkem::ENCAPSULATION_KEY_LEN);

        let classical = X25519.start_and_complete(classical_share)?;
        let (ciphertext, post_quantum) =
            mlkem::encapsulate(encapsulation_key).ok_or(INVALID_KEY_SHARE)?;

        Ok(CompletedKeyExchange {
            group: self.name(),
            pub_key: [&ciphertext[..], &classical.pub_key[..]].concat(),
            secret: join(&post_quantum, &classical.secret),
        })
    }

    fn ffdhe_group(&self) -> Option<FfdheGroup<'static>> {
        None
    }

    fn name(&self) -> NamedGroup {
        NamedGroup::X25519MLKEM768
    }

    fn usable_for_version(&self, version: ProtocolVersion) -> bool {
        version == ProtocolVersion::TLSv1_3
    }
}

struct Active {
    classical: Box<dyn ActiveKeyExchange>,
    post_quantum: mlkem::KeyPair,
    share: Vec<u8>,
}

impl ActiveKeyExchange for Active {
    /// The client's second step, with the server's share.
    fn complete(self: Box<Self>, server_share: &[u8]) -> Result<SharedSecret, Error> {
        if server_share.len() != mlkem::CIPHERTEXT_LEN + X25519_LEN {
            return Err(INVALID_KEY_SHARE);
        }
        let (ciphertext, classical_share) = server_share.split_at(mlkem::CIPHERTEXT_LEN);

        let classical = self.classical.complete(classical_share)?;
        let post_quantum = self
            .post_quantum
            .decapsulate(ciphertext)
            .ok_or(INVALID_KEY_SHARE)?;
        Ok(join(&post_quantum, &classical))
    }

    /// A server that does not know the hybrid can pick plain X25519 with
    /// the same key, saving a round trip.
    fn hybrid_component(&self) -> Option<(NamedGroup, &[u8])> {
        Some((self.classical.group(), self.classical.pub_key()))
    }

    fn complete_hybrid_component(
        self: Box<Self>,
        server_share: &[u8],
    ) -> Result<SharedSecret, Error> {
        self.classical.complete(server_share)
    }

    fn pub_key(&self) -> &[u8] {
        &self.share
    }

    fn ffdhe_group(&self) -> Option<FfdheGroup<'static>> {
        None
    }

    fn group(&self) -> NamedGroup {
        NamedGroup::X25519MLKEM768
    }
}

/// `post_quantum || classical`. Both inputs and the result are wiped when
/// dropped.
fn join(post_quantum: &SharedSecret, classical: &SharedSecret) -> SharedSecret {
    let mut joined = [0u8; 64];
    joined[..32].copy_from_slice(post_quantum.secret_bytes());
    joined[32..].copy_from_slice(classical.secret_bytes());
    let secret = SharedSecret::from(&joined[..]);
    // The temporary copy too. (A plain overwrite: the compiler may elide
    // it, which is why the secrets themselves live in wiping types.)
    joined.fill(0);
    secret
}
