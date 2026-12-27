//! ML-KEM-768 behind the two operations a TLS key exchange needs.

use ml_kem::kem::{Decapsulate, Encapsulate, Kem, KeyExport, TryKeyInit};
use ml_kem::{DecapsulationKey768, EncapsulationKey768, MlKem768};
use rustls::crypto::SharedSecret;

/// The client's key share: an encapsulation key.
pub(crate) const ENCAPSULATION_KEY_LEN: usize = 1184;
/// The server's key share: a ciphertext.
pub(crate) const CIPHERTEXT_LEN: usize = 1088;

/// The client's side: a fresh key pair. The secret half is wiped when
/// dropped.
pub(crate) struct KeyPair {
    decapsulation_key: DecapsulationKey768,
    pub(crate) encapsulation_key: [u8; ENCAPSULATION_KEY_LEN],
}

impl KeyPair {
    pub(crate) fn generate() -> Self {
        let (decapsulation_key, encapsulation_key) = MlKem768::generate_keypair();
        Self {
            decapsulation_key,
            encapsulation_key: encapsulation_key.to_bytes().into(),
        }
    }

    /// The secret the server put in `ciphertext`. `None` only for a
    /// ciphertext of the wrong length: any other input yields a secret
    /// (ML-KEM rejects implicitly, so a forged ciphertext gives a secret
    /// the forger does not know and the handshake fails later).
    pub(crate) fn decapsulate(&self, ciphertext: &[u8]) -> Option<SharedSecret> {
        let shared = self.decapsulation_key.decapsulate_slice(ciphertext).ok()?;
        Some(SharedSecret::from(shared.as_slice()))
    }
}

/// The server's side: a secret for the holder of `encapsulation_key`, and
/// the ciphertext that carries it. `None` when the key is the wrong length
/// or not a valid ML-KEM key (FIPS 203 §7.2 requires the check).
pub(crate) fn encapsulate(encapsulation_key: &[u8]) -> Option<(Vec<u8>, SharedSecret)> {
    let key = EncapsulationKey768::new_from_slice(encapsulation_key).ok()?;
    let (ciphertext, shared) = key.encapsulate();
    Some((
        ciphertext.as_slice().to_vec(),
        SharedSecret::from(shared.as_slice()),
    ))
}
