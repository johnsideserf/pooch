//! Algorithm ID registry (protocol-outline §15).
//!
//! Every crypto choice on the wire is a small integer so it can change later
//! without a new format. The initial registry is:
//!
//! | family | ID | algorithm                                   | spike 1 |
//! |--------|----|---------------------------------------------|---------|
//! | sig    | 1  | Ed25519                                     | used    |
//! | hash   | 1  | BLAKE3-256                                  | used    |
//! | aead   | 0  | none (plaintext body)                       | used    |
//! | aead   | 1  | ChaCha20-Poly1305                           | ID only |
//! | aead   | 2  | XChaCha20-Poly1305, random 24-byte nonce    | spike 4 |
//! | mls    | 1  | hybrid ML-KEM768+X25519 MLS suite           | spike 4 |
//!
//! `aead = 0` is a Pooch addition: spike 1 bodies are plaintext, and the
//! registry needs a way to say so. `aead = 2` is a spike 4 addition: a
//! period key is shared by every sender in a channel for up to a week, so
//! nonces are random and need the extended 192-bit nonce to stay unique.
//! Pooch never stores raw MLS code points (protocol-outline §7.1);
//! [`MlsSuite`] maps Pooch's own IDs, and `pooch-group` maps
//! `mls = 1` to MLS cipher suite `0x0010`
//! (`MLS_128_MLKEM768X25519_AES128GCM_SHA256_Ed25519`).

/// Signature algorithms.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum SigAlg {
    /// Ed25519 (RFC 8032), strict verification.
    Ed25519,
}

/// Hash algorithms.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum HashAlg {
    /// BLAKE3 with a 256-bit output.
    Blake3,
}

/// AEAD algorithms for entry bodies.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum AeadAlg {
    /// No encryption: the body is plaintext CBOR (spike 1).
    None,
    /// ChaCha20-Poly1305. Registered, not used for entry bodies.
    ChaCha20Poly1305,
    /// XChaCha20-Poly1305 with a random 24-byte nonce: content bodies
    /// sealed under a channel's period key (spike 4).
    XChaCha20Poly1305,
}

/// MLS cipher suites, under Pooch's own IDs.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum MlsSuite {
    /// `MLS_128_MLKEM768X25519_AES128GCM_SHA256_Ed25519`, MLS code point
    /// `0x0010`: X-Wing (ML-KEM-768 + X25519) HPKE, AES-128-GCM, SHA-256,
    /// Ed25519. The mapping lives in `pooch-group`.
    HybridMlKem768X25519,
}

macro_rules! registry {
    ($ty:ident { $($variant:ident = $id:expr),+ $(,)? }) => {
        impl $ty {
            /// The stable numeric ID used on the wire.
            pub const fn id(self) -> u16 {
                match self { $(Self::$variant => $id),+ }
            }

            /// Looks up an algorithm by wire ID. Unknown IDs return `None`,
            /// and callers must reject the entry.
            pub const fn from_id(id: u16) -> Option<Self> {
                match id { $($id => Some(Self::$variant),)+ _ => None }
            }
        }
    };
}

registry!(SigAlg { Ed25519 = 1 });
registry!(HashAlg { Blake3 = 1 });
registry!(AeadAlg {
    None = 0,
    ChaCha20Poly1305 = 1,
    XChaCha20Poly1305 = 2
});
registry!(MlsSuite { HybridMlKem768X25519 = 1 });

/// The algorithm IDs carried by every entry (the `alg` field, §5.2).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct AlgIds {
    /// Signature algorithm for `sig`.
    pub sig: SigAlg,
    /// Hash algorithm for entry IDs and references.
    pub hash: HashAlg,
    /// Body encryption; [`AeadAlg::None`] for plaintext.
    pub aead: AeadAlg,
}

impl AlgIds {
    /// The spike 1 suite: Ed25519, BLAKE3, plaintext bodies.
    pub const SPIKE1: AlgIds = AlgIds {
        sig: SigAlg::Ed25519,
        hash: HashAlg::Blake3,
        aead: AeadAlg::None,
    };
}

impl Default for AlgIds {
    fn default() -> Self {
        Self::SPIKE1
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ids_round_trip() {
        assert_eq!(SigAlg::from_id(SigAlg::Ed25519.id()), Some(SigAlg::Ed25519));
        assert_eq!(HashAlg::from_id(1), Some(HashAlg::Blake3));
        assert_eq!(AeadAlg::from_id(0), Some(AeadAlg::None));
        assert_eq!(AeadAlg::from_id(1), Some(AeadAlg::ChaCha20Poly1305));
        assert_eq!(AeadAlg::from_id(2), Some(AeadAlg::XChaCha20Poly1305));
        assert_eq!(MlsSuite::from_id(1), Some(MlsSuite::HybridMlKem768X25519));
    }

    #[test]
    fn unknown_ids_are_rejected() {
        assert_eq!(SigAlg::from_id(0), None);
        assert_eq!(SigAlg::from_id(2), None);
        assert_eq!(HashAlg::from_id(0), None);
        assert_eq!(AeadAlg::from_id(3), None);
        // Raw MLS code points are never Pooch IDs.
        assert_eq!(MlsSuite::from_id(0x004F), None);
        assert_eq!(MlsSuite::from_id(0x0010), None);
    }

    #[test]
    fn registry_values_are_stable() {
        // These numbers are on the wire. Changing one breaks every entry.
        assert_eq!(SigAlg::Ed25519.id(), 1);
        assert_eq!(HashAlg::Blake3.id(), 1);
        assert_eq!(AeadAlg::None.id(), 0);
        assert_eq!(AeadAlg::ChaCha20Poly1305.id(), 1);
        assert_eq!(AeadAlg::XChaCha20Poly1305.id(), 2);
        assert_eq!(MlsSuite::HybridMlKem768X25519.id(), 1);
    }
}
