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
//!
//! An `mls_commit` of a few kB can name hundreds of pieces, and many of them
//! can name the same. So nobody puts one together before looking at it:
//! [`MlsBytes`] says where the bytes are. And one that is larger than
//! [`MOST_BYTES`] is no Commit at all.

use std::collections::HashMap;

use pooch_log::CommunityStore;
use pooch_wire::body::{Blob, Body, KeyBlob, MlsCommit};
use pooch_wire::{EntryId, Hash, SignedEntry};

/// Largest blob kept inline in an `mls_commit`.
pub const INLINE_MAX: usize = 12 * 1024;

/// Largest `key_blob` piece (an entry stays well under the 30 KiB frame).
pub const PART: usize = 20 * 1024;

/// The most that a Commit and its Welcome may have together, once put
/// together. A larger one is none, for everybody alike: the number is part
/// of the rules (protocol-outline §7.4).
///
/// The largest honest ones are those of a group's first Commit: 1.1 MB with
/// 200 devices, 5.4 MB with 1,000, 10.7 MB with 2,000. The names of the
/// pieces of 17 MB would fill an entry anyway.
pub const MOST_BYTES: usize = 16 * 1024 * 1024;

/// Where the bytes of an MLS message are in the key log.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MlsBytes {
    /// The `mls_commit` entry.
    entry: EntryId,
    /// The Welcome in it, or the Commit.
    welcome: bool,
    /// The `key_blob` entries with its pieces. Empty: it is in the
    /// `mls_commit` itself.
    pieces: Vec<EntryId>,
    size: usize,
}

impl MlsBytes {
    /// A Commit in the entry itself.
    #[cfg(test)]
    pub(crate) fn inline(entry: EntryId, size: usize) -> MlsBytes {
        MlsBytes {
            entry,
            welcome: false,
            pieces: Vec::new(),
            size,
        }
    }

    /// How many there are.
    pub fn size(&self) -> usize {
        self.size
    }

    /// How much this takes itself (tests).
    pub(crate) fn held(&self) -> usize {
        self.pieces.len() * size_of::<EntryId>()
    }

    /// The bytes, put together.
    pub fn read(&self, store: &CommunityStore) -> Option<Vec<u8>> {
        let mut out = Vec::with_capacity(self.size);
        self.each(store, |piece| {
            out.extend_from_slice(piece);
            true
        })?;
        Some(out)
    }

    /// Whether they are these. (Without putting them together, and no
    /// further than the first piece that differs.)
    pub fn is(&self, store: &CommunityStore, bytes: &[u8]) -> bool {
        let mut left = bytes;
        self.size == bytes.len()
            && self
                .each(store, |piece| match left.strip_prefix(piece) {
                    Some(rest) => {
                        left = rest;
                        true
                    }
                    None => false,
                })
                .is_some()
    }

    /// Hands over piece by piece, as long as `go_on` says so. `None` if it
    /// didn't, or if one isn't there.
    fn each(&self, store: &CommunityStore, mut go_on: impl FnMut(&[u8]) -> bool) -> Option<()> {
        let body = |id: &EntryId| {
            let e = store.get(id)?.entry();
            Body::decode(e.kind, &e.body).ok()
        };
        if self.pieces.is_empty() {
            let Body::MlsCommit(b) = body(&self.entry)? else {
                return None;
            };
            let blob = if self.welcome { b.welcome? } else { b.commit };
            let Blob::Inline(bytes) = blob else {
                return None;
            };
            return go_on(&bytes).then_some(());
        }
        for p in &self.pieces {
            let Body::KeyBlob(b) = body(p)? else {
                return None;
            };
            if !go_on(&b.data) {
                return None;
            }
        }
        Some(())
    }
}

/// The pieces in a key log, by the hash of what is in them: the first entry
/// with each, and its size.
#[derive(Debug, Default)]
pub(crate) struct Pieces(HashMap<Hash, (EntryId, usize)>);

impl Pieces {
    /// Notes a `key_blob` entry. (Whoever it is by: what is in it is what
    /// counts.)
    pub(crate) fn take(&mut self, e: &SignedEntry) -> Option<Hash> {
        let Ok(Body::KeyBlob(b)) = Body::decode(e.entry().kind, &e.entry().body) else {
            return None;
        };
        let piece = b.address();
        self.0.entry(piece).or_insert((e.id(), b.data.len()));
        Some(piece)
    }

    pub(crate) fn has(&self, piece: &Hash) -> bool {
        self.0.contains_key(piece)
    }
}

/// The pieces that an `mls_commit` names.
pub(crate) fn names(b: &MlsCommit) -> Vec<Hash> {
    let blobs = [Some(&b.commit), b.welcome.as_ref()];
    let parts = blobs.into_iter().flatten().map(|blob| match blob {
        Blob::Parts(parts) => parts.as_slice(),
        Blob::Inline(_) => &[],
    });
    parts.flatten().copied().collect()
}

/// Where the Commit and the Welcome of an `mls_commit` entry are. `None` if
/// it is no candidate:
///
/// - a piece isn't there (yet);
/// - both together have more than [`MOST_BYTES`]. That depends on nothing but
///   the entry and its pieces, so all devices agree.
///
/// A piece that is named again counts again, and is allowed: somebody could
/// fill their key packages in such a way that an honest Welcome has the same
/// 20 kB twice, and then nobody could be let in any more.
pub(crate) fn place(
    e: &SignedEntry,
    b: &MlsCommit,
    pieces: &Pieces,
) -> Option<(MlsBytes, Option<MlsBytes>)> {
    let one = |blob: &Blob, welcome: bool| {
        let mut out = MlsBytes {
            entry: e.id(),
            welcome,
            pieces: Vec::new(),
            size: 0,
        };
        match blob {
            Blob::Inline(bytes) => out.size = bytes.len(),
            Blob::Parts(parts) => {
                for p in parts {
                    let (entry, size) = pieces.0.get(p)?;
                    out.pieces.push(*entry);
                    out.size += size;
                }
            }
        }
        Some(out)
    };
    let commit = one(&b.commit, false)?;
    let welcome = match &b.welcome {
        Some(w) => Some(one(w, true)?),
        None => None,
    };
    let whole = commit.size + welcome.as_ref().map_or(0, MlsBytes::size);
    (whole <= MOST_BYTES).then_some((commit, welcome))
}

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
    fn small_stays_inline_and_large_splits() {
        let small = vec![7u8; 100];
        let (b, pieces) = split(&small);
        assert_eq!(b, Blob::Inline(small.clone()));
        assert!(pieces.is_empty());

        let large: Vec<u8> = (0..50_000u32).map(|i| (i / 7) as u8).collect();
        let (b, pieces) = split(&large);
        assert_eq!(pieces.len(), 3);
        assert!(pieces.iter().all(|p| p.data.len() <= PART));
        assert_eq!(pieces.iter().flat_map(|p| p.data.clone()).count(), 50_000);
        assert!(matches!(b, Blob::Parts(names) if names.len() == 3));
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
