//! 32-byte hashes (entry IDs, identity IDs, community IDs).

use core::fmt;

/// A 256-bit hash value. With [`HashAlg::Blake3`](crate::HashAlg) this is a
/// BLAKE3-256 digest. Ordering is plain byte order, which the protocol uses
/// for deterministic tiebreaks ("ties break by entry ID").
#[derive(Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Default)]
pub struct Hash(pub [u8; 32]);

impl Hash {
    /// The all-zero hash. The wire format uses it as a sentinel for "this
    /// entry itself", in fields that a genesis entry cannot fill (a genesis
    /// cannot name its own hash).
    pub const ZERO: Hash = Hash([0; 32]);

    /// The raw bytes.
    pub const fn as_bytes(&self) -> &[u8; 32] {
        &self.0
    }

    /// Builds a hash from a slice, if it is exactly 32 bytes long.
    pub fn from_slice(bytes: &[u8]) -> Option<Hash> {
        <[u8; 32]>::try_from(bytes).ok().map(Hash)
    }

    /// Lowercase hex of all 32 bytes.
    pub fn to_hex(&self) -> String {
        hex(&self.0)
    }

    /// True for the [`Hash::ZERO`] sentinel.
    pub fn is_zero(&self) -> bool {
        self.0 == [0; 32]
    }
}

/// BLAKE3-256 of `data`.
pub fn hash_blake3(data: &[u8]) -> Hash {
    Hash(*blake3::hash(data).as_bytes())
}

/// BLAKE3-256 of `parts`, one after the other, without a copy of them.
pub fn hash_blake3_parts(parts: &[&[u8]]) -> Hash {
    let mut h = blake3::Hasher::new();
    for p in parts {
        h.update(p);
    }
    Hash(*h.finalize().as_bytes())
}

impl fmt::Debug for Hash {
    // Short form keeps test output readable; `to_hex` has the full value.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "#{}", hex(&self.0[..6]))
    }
}

impl fmt::Display for Hash {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.to_hex())
    }
}

pub(crate) fn hex(bytes: &[u8]) -> String {
    const DIGITS: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        out.push(DIGITS[usize::from(b >> 4)] as char);
        out.push(DIGITS[usize::from(b & 0x0f)] as char);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn blake3_known_answer() {
        // BLAKE3 of the empty input, from the BLAKE3 test vectors.
        assert_eq!(
            hash_blake3(b"").to_hex(),
            "af1349b9f5f9a1a6a0404dea36dcc9499bcb25c9adc112b7cc9a93cae41f3262"
        );
    }

    #[test]
    fn zero_and_slices() {
        assert!(Hash::ZERO.is_zero());
        assert!(!hash_blake3(b"x").is_zero());
        assert_eq!(Hash::from_slice(&[7; 32]), Some(Hash([7; 32])));
        assert_eq!(Hash::from_slice(&[7; 31]), None);
    }

    #[test]
    fn ordering_is_byte_order() {
        let mut a = [0u8; 32];
        let mut b = [0u8; 32];
        a[0] = 1;
        b[31] = 9;
        assert!(Hash(b) < Hash(a));
    }
}
