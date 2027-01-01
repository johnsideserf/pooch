//! # pooch-crypto
//!
//! The algorithm registry and thin wrappers over vetted crypto crates
//! (protocol-outline §3, §15). There is **no crypto code of our own** here:
//! hashing is [`blake3`], signatures are [`ed25519_dalek`]. This crate only
//!
//! - names the algorithms with stable numeric IDs ([`SigAlg`], [`HashAlg`],
//!   [`AeadAlg`], [`MlsSuite`]) so they can be swapped later (DD §13);
//! - gives fixed-size value types ([`struct@Hash`], [`PublicKey`], [`Signature`])
//!   that the wire format stores;
//! - wraps signing and verification so every caller goes through one place.
//!
//! Verification uses `verify_strict`, which rejects small-order keys and
//! malleable signatures, so one message has exactly one valid signature
//! encoding per key. That matters because entry IDs hash the signature too.
//!
//! Keys come from 32-byte seeds ([`SigningKey::from_seed`]). Spike 3 adds
//! OS randomness ([`random_bytes`]) to make seeds, plus the pieces the
//! invite and device-add flows need, still only as wrappers:
//!
//! - [`derive_key`], [`mac`], [`verify_mac`]: BLAKE3's KDF and keyed (MAC)
//!   modes, with constant-time tag comparison;
//! - [`aead`]: ChaCha20-Poly1305 (registry `aead = 1`) and, from spike 4,
//!   XChaCha20-Poly1305 (`aead = 2`, content bodies) from RustCrypto.

mod alg;
mod hash;
mod kdf;
mod random;
mod sig;

pub mod aead;

pub use alg::{AeadAlg, AlgIds, HashAlg, MlsSuite, SigAlg};
pub use hash::{Hash, hash_blake3, hash_blake3_parts};
pub use kdf::{Mac, derive_key, mac, verify_mac};
pub use random::{RandomError, random_bytes, wipe};
pub use sig::{PublicKey, Signature, SigningKey, VerifyError};

/// Lowercase hex of `bytes` (for display and file names).
pub fn to_hex(bytes: &[u8]) -> String {
    hash::hex(bytes)
}
