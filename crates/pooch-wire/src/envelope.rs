//! The sealed body of an encrypted content entry (spike 4).
//!
//! A content entry (channel or thread kinds) carries its real body sealed
//! under the channel's **period key** (protocol-outline §8). Everything an
//! authority check needs stays in the signed, readable entry header:
//! `author`, `device`, `seq`, `parents`, `auth_heads`, `kind` and `epoch`.
//! Only the body is hidden.
//!
//! Such an entry has `alg.aead = 2` (XChaCha20-Poly1305), `epoch =
//! Some(n)` where `n` is the MLS epoch whose exporter secret the period key
//! comes from, and `body` = the canonical CBOR of [`Sealed`]:
//!
//! ```text
//! sealed = [
//!   v: 1,
//!   key_id: bstr .size 16,   ; first 16 bytes of BLAKE3(period key)
//!   nonce: bstr .size 24,    ; random
//!   ciphertext: bstr,        ; XChaCha20-Poly1305(plaintext body, aad)
//!   ? refs: file-refs,       ; spike 9: see `crate::file::FileRefs`
//! ]
//! ```
//!
//! `refs` is there only on a message with files and on a deletion of one.
//! It is readable by everyone who holds the entry, and covered by the
//! entry's signature; readers check it against the opened body.
//!
//! `key_id` tells a reader which key to try without trial decryption, and
//! tells apart two keys for the same epoch number on two sides of a fork.
//! The associated data, [`aad`], binds the ciphertext to the entry header,
//! so a member can't lift another member's ciphertext into an entry of
//! their own.
//!
//! The plaintext is a [`Plain`]:
//!
//! ```text
//! plain = [
//!   origin: entry-id / null,   ; set on a re-post: the first entry of it
//!   body: bstr,                ; the body's canonical encoding
//! ]
//! ```
//!
//! `origin` is set when an author re-seals one of their own entries that
//! was sealed on the losing side of a split brain (decided 21 Dec
//! 2026; `docs/poc/spike-4.md`). It names the **first** entry of the
//! message (never a re-post), so it is a stable message ID: readers show
//! one entry per `(author, origin)` and keep the others as superseded.
//! It sits inside the ciphertext, so only key holders see the link.

use pooch_crypto::PublicKey;

use crate::codec::{Dec, Enc, decode_canonical};
use crate::file::FileRefs;
use crate::{CommunityId, EntryId, Kind, LogId, WireError};

/// The plaintext of a sealed body.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Plain {
    /// For a re-post: the entry it re-seals (the message's first entry).
    pub origin: Option<EntryId>,
    /// The body's canonical encoding.
    pub body: Vec<u8>,
}

impl Plain {
    /// Canonical encoding.
    pub fn encode(&self) -> Vec<u8> {
        let mut e = Enc::new();
        e.array(2)
            .opt(&self.origin, |e, h| {
                e.hash(h);
            })
            .bytes(&self.body);
        e.into_bytes()
    }

    /// Strict decode.
    pub fn decode(bytes: &[u8]) -> Result<Plain, WireError> {
        decode_canonical(
            bytes,
            |d: &mut Dec<'_>| {
                d.array_of(2)?;
                let origin = d.opt(|d| d.hash())?;
                let body = d.bytes()?.to_vec();
                Ok(Plain { origin, body })
            },
            Plain::encode,
        )
    }
}

/// The envelope format version.
pub const SEALED_VERSION: u64 = 1;

/// A sealed content body.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Sealed {
    /// Which period key: the first 16 bytes of its BLAKE3 hash.
    pub key_id: [u8; 16],
    /// The random XChaCha20 nonce.
    pub nonce: [u8; 24],
    /// The ciphertext with its 16-byte tag.
    pub ciphertext: Vec<u8>,
    /// The files a message uses, or the message with files a deletion
    /// deletes, in the clear (spike 9).
    pub refs: Option<FileRefs>,
}

impl Sealed {
    /// Canonical encoding.
    pub fn encode(&self) -> Vec<u8> {
        let mut e = Enc::new();
        e.array(if self.refs.is_some() { 5 } else { 4 })
            .u64(SEALED_VERSION)
            .bytes(&self.key_id)
            .bytes(&self.nonce)
            .bytes(&self.ciphertext);
        if let Some(r) = &self.refs {
            r.write(&mut e);
        }
        e.into_bytes()
    }

    /// Strict decode.
    pub fn decode(bytes: &[u8]) -> Result<Sealed, WireError> {
        decode_canonical(
            bytes,
            |d: &mut Dec<'_>| {
                let n = d.array_any()?;
                if n != 4 && n != 5 {
                    return Err(WireError::Shape("sealed body length".into()));
                }
                let v = d.u64()?;
                if v != SEALED_VERSION {
                    return Err(WireError::Shape(format!("unknown sealed body version {v}")));
                }
                let key_id = <[u8; 16]>::try_from(d.bytes()?)
                    .map_err(|_| WireError::Shape("key id must be 16 bytes".into()))?;
                let nonce = <[u8; 24]>::try_from(d.bytes()?)
                    .map_err(|_| WireError::Shape("nonce must be 24 bytes".into()))?;
                let ciphertext = d.bytes()?.to_vec();
                let refs = if n == 5 {
                    Some(FileRefs::read(d)?)
                } else {
                    None
                };
                Ok(Sealed {
                    key_id,
                    nonce,
                    ciphertext,
                    refs,
                })
            },
            Sealed::encode,
        )
    }
}

/// The header fields a sealed body is bound to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SealHeader {
    /// The community.
    pub community: CommunityId,
    /// The channel or thread log.
    pub log: LogId,
    /// The entry kind.
    pub kind: Kind,
    /// The author identity.
    pub author: crate::IdentityId,
    /// The signing device.
    pub device: PublicKey,
    /// The device's `seq`.
    pub seq: u64,
    /// The epoch field.
    pub epoch: u64,
}

impl SealHeader {
    /// The header of an entry (its `epoch` must be set).
    pub fn of(e: &crate::Entry) -> Option<SealHeader> {
        Some(SealHeader {
            community: e.community,
            log: e.log,
            kind: e.kind,
            author: e.author,
            device: e.device,
            seq: e.seq,
            epoch: e.epoch?,
        })
    }
}

/// What a sealed entry says about files in the clear, if anything.
pub fn file_refs(e: &crate::Entry) -> Option<FileRefs> {
    if !matches!(e.kind, Kind::MESSAGE | Kind::DELETE) || e.epoch.is_none() {
        return None;
    }
    Sealed::decode(&e.body).ok()?.refs
}

/// The AEAD associated data for a sealed body.
pub fn aad(h: &SealHeader) -> Vec<u8> {
    let mut e = Enc::new();
    e.array(8)
        .str("pooch sealed body v1")
        .hash(&h.community)
        .hash(&h.log)
        .u64(u64::from(h.kind.0))
        .hash(&h.author)
        .key(&h.device)
        .u64(h.seq)
        .u64(h.epoch);
    e.into_bytes()
}

/// The key log's ID for a community: a fixed derivation from the community
/// ID, so every member names the same log without an entry creating it.
pub fn key_log_id(community: &CommunityId) -> LogId {
    crate::Hash(pooch_crypto::derive_key(
        "pooch key log id v1",
        &community.0,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Hash;

    #[test]
    fn sealed_round_trips_and_is_strict() {
        let s = Sealed {
            key_id: [1; 16],
            nonce: [2; 24],
            ciphertext: vec![3; 20],
            refs: None,
        };
        assert_eq!(Sealed::decode(&s.encode()).unwrap(), s);
        // Spike 9: with file references, at most ten files.
        let with = |n: usize| Sealed {
            refs: Some(FileRefs::Uses {
                files: vec![
                    crate::file::FileRef {
                        file: Hash([4; 32]),
                        thumb: Some(Hash([5; 32])),
                    };
                    n
                ],
                first: None,
            }),
            ..s.clone()
        };
        assert_eq!(Sealed::decode(&with(10).encode()).unwrap(), with(10));
        assert!(Sealed::decode(&with(11).encode()).is_err());
        assert!(Sealed::decode(&with(0).encode()).is_err());
        let mut e = Enc::new();
        e.array(4).u64(2).bytes(&[1; 16]).bytes(&[2; 24]).bytes(&[]);
        assert!(Sealed::decode(&e.into_bytes()).is_err());
        let mut e = Enc::new();
        e.array(4).u64(1).bytes(&[1; 15]).bytes(&[2; 24]).bytes(&[]);
        assert!(Sealed::decode(&e.into_bytes()).is_err());
    }

    #[test]
    fn plain_round_trips_and_is_strict() {
        for p in [
            Plain {
                origin: None,
                body: vec![1, 2],
            },
            Plain {
                origin: Some(Hash([7; 32])),
                body: Vec::new(),
            },
        ] {
            assert_eq!(Plain::decode(&p.encode()).unwrap(), p);
        }
        let mut e = Enc::new();
        e.array(2).bytes(&[1; 31]).bytes(&[]);
        assert!(Plain::decode(&e.into_bytes()).is_err());
        let mut e = Enc::new();
        e.array(3).null().bytes(&[]).null();
        assert!(Plain::decode(&e.into_bytes()).is_err());
    }

    #[test]
    fn aad_binds_every_header_field() {
        let h = SealHeader {
            community: Hash([1; 32]),
            log: Hash([2; 32]),
            kind: Kind::MESSAGE,
            author: Hash([3; 32]),
            device: PublicKey([4; 32]),
            seq: 5,
            epoch: 6,
        };
        let base = aad(&h);
        let variants = [
            SealHeader {
                community: Hash([9; 32]),
                ..h
            },
            SealHeader {
                log: Hash([9; 32]),
                ..h
            },
            SealHeader {
                kind: Kind::EDIT,
                ..h
            },
            SealHeader {
                author: Hash([9; 32]),
                ..h
            },
            SealHeader {
                device: PublicKey([9; 32]),
                ..h
            },
            SealHeader { seq: 9, ..h },
            SealHeader { epoch: 9, ..h },
        ];
        for v in variants {
            assert_ne!(aad(&v), base);
        }
    }

    #[test]
    fn key_log_ids_differ_per_community() {
        assert_ne!(key_log_id(&Hash([1; 32])), key_log_id(&Hash([2; 32])));
        assert_ne!(key_log_id(&Hash([1; 32])), Hash([1; 32]));
    }
}
