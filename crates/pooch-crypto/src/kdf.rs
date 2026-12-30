//! Key derivation and message authentication, over BLAKE3's `derive_key`
//! and keyed modes (both are part of the BLAKE3 specification and are
//! designed as a KDF and a PRF/MAC respectively).
//!
//! Every derivation takes a **context string** that names what the key is
//! for, so one secret can safely feed several keys (domain separation).
//! Context strings are fixed, hard-coded and globally unique, in the form
//! BLAKE3 recommends: `"pooch <purpose> v1"`.

use core::fmt;

/// A 256-bit message authentication tag.
#[derive(Clone, Copy)]
pub struct Mac(pub [u8; 32]);

impl Mac {
    /// Compares two tags in constant time (BLAKE3's `Hash` equality is
    /// constant time).
    pub fn ct_eq(&self, other: &Mac) -> bool {
        blake3::Hash::from_bytes(self.0) == blake3::Hash::from_bytes(other.0)
    }
}

/// Equality is the constant-time comparison.
impl PartialEq for Mac {
    fn eq(&self, other: &Mac) -> bool {
        self.ct_eq(other)
    }
}

impl Eq for Mac {}

impl fmt::Debug for Mac {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        // Tags are not secret, but there is no reason to print them whole.
        write!(f, "mac:{}", crate::hash::hex(&self.0[..4]))
    }
}

/// Derives a 32-byte key for `context` from `material`.
pub fn derive_key(context: &str, material: &[u8]) -> [u8; 32] {
    blake3::derive_key(context, material)
}

/// A MAC over `msg` with a 32-byte `key` (BLAKE3 keyed hash).
pub fn mac(key: &[u8; 32], msg: &[u8]) -> Mac {
    Mac(*blake3::keyed_hash(key, msg).as_bytes())
}

/// Checks a MAC in constant time.
pub fn verify_mac(key: &[u8; 32], msg: &[u8], tag: &Mac) -> bool {
    mac(key, msg).ct_eq(tag)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn contexts_separate_keys() {
        let a = derive_key("pooch test a v1", b"secret");
        let b = derive_key("pooch test b v1", b"secret");
        assert_ne!(a, b);
        assert_eq!(a, derive_key("pooch test a v1", b"secret"));
    }

    #[test]
    fn mac_verifies_and_rejects() {
        let k = derive_key("pooch test mac v1", b"k");
        let t = mac(&k, b"hello");
        assert!(verify_mac(&k, b"hello", &t));
        assert!(!verify_mac(&k, b"hellO", &t));
        let other = derive_key("pooch test mac v1", b"j");
        assert!(!verify_mac(&other, b"hello", &t));
    }

    #[test]
    fn blake3_keyed_known_answer() {
        // BLAKE3 test vector: keyed_hash with key
        // "whats the Elvish word for friend", input of length 0.
        let key = *b"whats the Elvish word for friend";
        assert_eq!(
            crate::hash::hex(&mac(&key, b"").0),
            "92b2b75604ed3c761f9d6f62392c8a9227ad0ea3f09573e783f1498a4ed60d26"
        );
    }
}
