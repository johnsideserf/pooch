//! Splitting MLS messages that don't fit in one entry.
//!
//! Suite 0x0010 is post-quantum: every HPKE public key is an X-Wing key
//! (1,216 bytes) and every HPKE ciphertext carries 1,120 bytes of KEM
//! output. A Welcome carries the whole ratchet tree, so it passes the
//! ~30 KiB entry budget (the smallest transport frame, protocol-outline
//! §12) at around ten members; a Commit with an update path in a large
//! group with blank nodes can too. Such bytes are cut into `key_blob`
//! entries of at most [`PART`] bytes, addressed by BLAKE3, and the
//! `mls_commit` names the parts in order ([`Blob::Parts`]). The parts are
//! inserted before the Commit, so the Commit's `parents` cover them and
//! sync delivers them first.

use std::collections::HashMap;

use pooch_wire::Hash;
use pooch_wire::body::{Blob, Body, KeyBlob, MlsCommit};

/// Largest blob kept inline in an `mls_commit`.
pub const INLINE_MAX: usize = 12 * 1024;

/// Largest `key_blob` piece (an entry stays well under the 30 KiB frame).
pub const PART: usize = 20 * 1024;

/// `bytes` as a [`Blob`], plus the pieces to publish first.
pub fn split(bytes: &[u8]) -> (Blob, Vec<KeyBlob>) {
    if bytes.len() <= INLINE_MAX {
        return (Blob::Inline(bytes.to_vec()), Vec::new());
    }
    let pieces: Vec<KeyBlob> = bytes
        .chunks(PART)
        .map(|c| KeyBlob { data: c.to_vec() })
        .collect();
    (
        Blob::Parts(pieces.iter().map(KeyBlob::address).collect()),
        pieces,
    )
}

/// The bytes of a [`Blob`], if every piece is at hand.
pub fn resolve(b: &Blob, pieces: &HashMap<Hash, Vec<u8>>) -> Option<Vec<u8>> {
    match b {
        Blob::Inline(v) => Some(v.clone()),
        Blob::Parts(parts) => {
            let mut out = Vec::new();
            for p in parts {
                out.extend_from_slice(pieces.get(p)?);
            }
            Some(out)
        }
    }
}

/// The bodies to publish for a Commit whose bytes are at hand: any
/// `key_blob` pieces, then the `mls_commit`.
pub fn commit_bodies(
    group: pooch_wire::body::GroupRef,
    epoch: u64,
    prev: Option<pooch_wire::EntryId>,
    commit: &[u8],
    welcome: Option<&[u8]>,
) -> Vec<Body> {
    let (c, mut out) = split(commit);
    let w = welcome.map(|w| {
        let (b, more) = split(w);
        out.extend(more);
        b
    });
    let mut bodies: Vec<Body> = out.into_iter().map(Body::KeyBlob).collect();
    bodies.push(Body::MlsCommit(MlsCommit {
        group,
        epoch,
        prev,
        commit: c,
        welcome: w,
    }));
    bodies
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn small_stays_inline_large_splits_and_resolves() {
        let small = vec![7u8; 100];
        let (b, pieces) = split(&small);
        assert_eq!(b, Blob::Inline(small.clone()));
        assert!(pieces.is_empty());

        let large: Vec<u8> = (0..50_000u32).map(|i| i as u8).collect();
        let (b, pieces) = split(&large);
        assert_eq!(pieces.len(), 3);
        assert!(pieces.iter().all(|p| p.data.len() <= PART));
        let mut map = HashMap::new();
        assert_eq!(resolve(&b, &map), None);
        for p in &pieces {
            map.insert(p.address(), p.data.clone());
        }
        assert_eq!(resolve(&b, &map), Some(large));
    }

    #[test]
    fn commit_bodies_put_pieces_first() {
        let big = vec![1u8; INLINE_MAX + 1];
        let bodies = commit_bodies(Hash([1; 32]), 2, None, &[9], Some(&big));
        assert_eq!(bodies.len(), 2);
        assert!(matches!(bodies[0], Body::KeyBlob(_)));
        let Body::MlsCommit(c) = &bodies[1] else {
            panic!("commit last")
        };
        assert_eq!(c.commit, Blob::Inline(vec![9]));
        assert!(matches!(c.welcome, Some(Blob::Parts(_))));
    }
}
