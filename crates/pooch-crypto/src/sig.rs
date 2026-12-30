//! Ed25519 signing keys, public keys and signatures, wrapped so that the
//! rest of Pooch never touches `ed25519_dalek` directly.

use core::fmt;

use ed25519_dalek::Signer as _;

use crate::SigAlg;
use crate::hash::hex;

/// A device's public signing key. In spike 1 the key bytes double as the
/// device key ID carried in an entry's `device` field.
#[derive(Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct PublicKey(pub [u8; 32]);

/// A detached signature.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub struct Signature(pub [u8; 64]);

/// A device's secret signing key. Zeroized on drop by `ed25519_dalek`.
pub struct SigningKey {
    inner: ed25519_dalek::SigningKey,
}

/// Why a signature did not verify.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum VerifyError {
    /// The public key bytes are not a valid (or are a weak) Ed25519 key.
    BadKey,
    /// The signature does not match the message and key.
    BadSignature,
}

impl fmt::Display for VerifyError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            VerifyError::BadKey => f.write_str("invalid public key"),
            VerifyError::BadSignature => f.write_str("signature does not verify"),
        }
    }
}

impl std::error::Error for VerifyError {}

impl SigningKey {
    /// Derives a key from a 32-byte seed (the Ed25519 secret key).
    pub fn from_seed(seed: [u8; 32]) -> SigningKey {
        SigningKey {
            inner: ed25519_dalek::SigningKey::from_bytes(&seed),
        }
    }

    /// A second handle on the same secret key (spike 8: the sync node signs
    /// heads statements with the device key the app signs entries with).
    /// Deliberately not `Clone`, so copies of a secret are explicit.
    pub fn duplicate(&self) -> SigningKey {
        SigningKey {
            inner: self.inner.clone(),
        }
    }

    /// The matching public key.
    pub fn public(&self) -> PublicKey {
        PublicKey(self.inner.verifying_key().to_bytes())
    }

    /// The algorithm this key signs with.
    pub fn alg(&self) -> SigAlg {
        SigAlg::Ed25519
    }

    /// Signs `msg`. Ed25519 signing is deterministic: the same key and
    /// message always give the same signature, which the golden test
    /// vectors rely on.
    pub fn sign(&self, msg: &[u8]) -> Signature {
        Signature(self.inner.sign(msg).to_bytes())
    }
}

impl fmt::Debug for SigningKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        // Never print secret material.
        write!(f, "SigningKey({:?})", self.public())
    }
}

impl PublicKey {
    /// Verifies `sig` over `msg` with algorithm `alg`, strictly (no weak
    /// keys, no malleable signatures).
    pub fn verify(&self, alg: SigAlg, msg: &[u8], sig: &Signature) -> Result<(), VerifyError> {
        match alg {
            SigAlg::Ed25519 => {
                let key = ed25519_dalek::VerifyingKey::from_bytes(&self.0)
                    .map_err(|_| VerifyError::BadKey)?;
                let sig = ed25519_dalek::Signature::from_bytes(&sig.0);
                key.verify_strict(msg, &sig)
                    .map_err(|_| VerifyError::BadSignature)
            }
        }
    }

    /// The raw key bytes.
    pub const fn as_bytes(&self) -> &[u8; 32] {
        &self.0
    }
}

impl fmt::Debug for PublicKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "key:{}", hex(&self.0[..4]))
    }
}

impl fmt::Debug for Signature {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "sig:{}", hex(&self.0[..4]))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(n: u8) -> SigningKey {
        SigningKey::from_seed([n; 32])
    }

    #[test]
    fn sign_and_verify() {
        let k = key(1);
        let sig = k.sign(b"hello");
        assert_eq!(k.public().verify(SigAlg::Ed25519, b"hello", &sig), Ok(()));
    }

    #[test]
    fn wrong_message_or_key_fails() {
        let k = key(1);
        let sig = k.sign(b"hello");
        assert_eq!(
            k.public().verify(SigAlg::Ed25519, b"hellO", &sig),
            Err(VerifyError::BadSignature)
        );
        assert_eq!(
            key(2).public().verify(SigAlg::Ed25519, b"hello", &sig),
            Err(VerifyError::BadSignature)
        );
    }

    #[test]
    fn signing_is_deterministic() {
        assert_eq!(key(3).sign(b"m"), key(3).sign(b"m"));
    }

    #[test]
    fn rfc8032_test_vector_1() {
        // RFC 8032 §7.1, TEST 1 (empty message).
        let seed = parse32("9d61b19deffd5a60ba844af492ec2cc44449c5697b326919703bac031cae7f60");
        let k = SigningKey::from_seed(seed);
        assert_eq!(
            hex(&k.public().0),
            "d75a980182b10ab7d54bfed3c964073a0ee172f3daa62325af021a68f707511a"
        );
        let sig = k.sign(b"");
        assert_eq!(
            hex(&sig.0),
            "e5564300c360ac729086e2cc806e828a84877f1eb8e5d974d873e06522490155\
             5fb8821590a33bacc61e39701cf9b46bd25bf5f0595bbe24655141438e7a100b"
        );
    }

    #[test]
    fn small_order_key_is_rejected() {
        // The identity point is a small-order key; strict verification
        // must refuse it rather than accept forgeries.
        let mut identity = [0u8; 32];
        identity[0] = 1;
        let sig = Signature([0; 64]);
        assert!(
            PublicKey(identity)
                .verify(SigAlg::Ed25519, b"x", &sig)
                .is_err()
        );
    }

    fn parse32(s: &str) -> [u8; 32] {
        let mut out = [0u8; 32];
        for (i, byte) in out.iter_mut().enumerate() {
            *byte = u8::from_str_radix(&s[i * 2..i * 2 + 2], 16).unwrap();
        }
        out
    }
}
