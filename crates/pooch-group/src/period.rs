//! Period keys (protocol-outline §8) and sealed bodies.
//!
//! A channel's body key for one **period** is derived from its group's MLS
//! exporter secret for the epoch, plus the channel and the week:
//!
//! ```text
//! period_secret = MLS-Exporter("pooch period v1", group_id, 32)   per epoch
//! period_key    = derive_key("pooch period key v1",
//!                            period_secret ‖ channel ‖ week_be64)
//! key_id        = BLAKE3(period_key)[..16]
//! week          = entry.ts / 604_800_000
//! ```
//!
//! So the key changes when the epoch changes (every membership change, so
//! every removal) and when the week changes. Threads use their channel's
//! key. Why the exporter rather than a key sent as an MLS application
//! message: every member derives the same key with no extra message, no
//! race between two members generating one, and nothing for the sequencer
//! to order; and a member who can process the epoch's Commit always has
//! it. A history grant hands out `period_key`s, never `period_secret`s, so
//! a joiner given one channel's last weeks learns nothing else.
//!
//! The week only bounds what a single key (and so a history grant) opens:
//! anyone who holds the epoch's exporter secret can derive every week of
//! that epoch. Cryptographic rotation comes from epochs; see
//! `docs/poc/spike-4.md`.

use pooch_crypto::aead::{open_x, seal_x};
use pooch_crypto::{derive_key, hash_blake3, random_bytes};
use pooch_log::Opened;
use pooch_wire::body::Body;
use pooch_wire::envelope::{Plain, SealHeader, Sealed, aad};
use pooch_wire::file::{Attachment, FileRefs};
use pooch_wire::{ChannelId, EntryId, SignedEntry};

use crate::GroupError;

/// One week in milliseconds.
pub const WEEK_MS: u64 = 604_800_000;

/// The MLS exporter label for period secrets.
pub const EXPORTER_LABEL: &str = "pooch period v1";

/// The week an entry's `ts` falls in.
pub fn week_of(ts_ms: u64) -> u64 {
    ts_ms / WEEK_MS
}

/// A channel's period key for one week of one epoch.
pub fn period_key(period_secret: &[u8; 32], channel: &ChannelId, week: u64) -> [u8; 32] {
    let mut m = Vec::with_capacity(72);
    m.extend_from_slice(period_secret);
    m.extend_from_slice(&channel.0);
    m.extend_from_slice(&week.to_be_bytes());
    derive_key("pooch period key v1", &m)
}

/// A period key's ID.
pub fn key_id(key: &[u8; 32]) -> [u8; 16] {
    let h = hash_blake3(key);
    let mut id = [0u8; 16];
    id.copy_from_slice(&h.0[..16]);
    id
}

/// What an entry with this body says in the clear about files (spike 9). A
/// deletion's reference depends on the message it deletes, so the caller
/// adds that.
fn uses(body: &Body, origin: Option<EntryId>) -> Option<FileRefs> {
    match body {
        Body::Message(m) if !m.files.is_empty() => Some(FileRefs::Uses {
            files: m.files.iter().map(Attachment::file_ref).collect(),
            first: origin,
        }),
        _ => None,
    }
}

/// Seals `body` under `key` for an entry with header `h` (`origin` set on
/// a re-post, `deletes` on a deletion of a message with files: that
/// message's first entry); returns the encoded [`Sealed`].
pub fn seal_body(
    key: &[u8; 32],
    h: &SealHeader,
    body: &Body,
    origin: Option<EntryId>,
    deletes: Option<EntryId>,
) -> Result<Vec<u8>, GroupError> {
    let nonce = random_bytes::<24>().map_err(|_| GroupError::Random)?;
    let plain = Plain {
        origin,
        body: body.encode(),
    };
    let ciphertext =
        seal_x(key, &nonce, &aad(h), &plain.encode()).map_err(|_| GroupError::Crypto)?;
    Ok(Sealed {
        key_id: key_id(key),
        nonce,
        ciphertext,
        refs: uses(body, origin).or(deletes.map(FileRefs::Deletes)),
    }
    .encode())
}

/// The sealed body of `e`, if it has one.
pub fn sealed_of(e: &SignedEntry) -> Option<(SealHeader, Sealed)> {
    let f = e.entry();
    let h = SealHeader::of(f)?;
    let s = Sealed::decode(&f.body).ok()?;
    Some((h, s))
}

/// Opens a sealed body with `key`; `None` if it doesn't open or decode, or
/// if what it says about files in the clear isn't what the body says: the
/// server would then look after other files than the ones readers see.
pub fn open_body(key: &[u8; 32], h: &SealHeader, s: &Sealed) -> Option<Opened> {
    if key_id(key) != s.key_id {
        return None;
    }
    let bytes = open_x(key, &s.nonce, &aad(h), &s.ciphertext).ok()?;
    let plain = Plain::decode(&bytes).ok()?;
    let body = Body::decode(h.kind, &plain.body).ok()?;
    let honest = match (&body, &s.refs) {
        (Body::Delete(_), Some(FileRefs::Deletes(_))) => true,
        _ => s.refs == uses(&body, plain.origin),
    };
    if !honest {
        return None;
    }
    Some(Opened {
        body,
        origin: plain.origin,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use pooch_crypto::PublicKey;
    use pooch_wire::body::Message;
    use pooch_wire::{Hash, Kind};

    fn header() -> SealHeader {
        SealHeader {
            community: Hash([1; 32]),
            log: Hash([2; 32]),
            kind: Kind::MESSAGE,
            author: Hash([3; 32]),
            device: PublicKey([4; 32]),
            seq: 5,
            epoch: 6,
        }
    }

    fn msg(t: &str) -> Body {
        Body::Message(Message {
            text: t.into(),
            ..Message::default()
        })
    }

    #[test]
    fn readable_file_references_must_match_the_body() {
        let key = [9; 32];
        let h = header();
        let file = Attachment {
            name: "a.txt".into(),
            kind: "text/plain".into(),
            size: 5,
            key: pooch_wire::file::FileKey([1; 32]),
            id: Hash([7; 32]),
            dims: None,
            alt: None,
            thumb: None,
        };
        let body = Body::Message(Message {
            files: vec![file],
            ..Message::default()
        });
        let origin = Some(Hash([5; 32]));
        let good = Sealed::decode(&seal_body(&key, &h, &body, origin, None).unwrap()).unwrap();
        assert_eq!(open_body(&key, &h, &good).unwrap().body, body);
        let mut refs = vec![None, Some(FileRefs::Deletes(Hash([7; 32])))];
        for (file, first) in [([8; 32], origin), ([7; 32], None)] {
            refs.push(Some(FileRefs::Uses {
                files: vec![pooch_wire::file::FileRef {
                    file: Hash(file),
                    thumb: None,
                }],
                first,
            }));
        }
        for refs in refs {
            let lying = Sealed {
                refs,
                ..good.clone()
            };
            assert_eq!(open_body(&key, &h, &lying), None, "{:?}", lying.refs);
        }
        // A message without files can't claim any.
        let plain = seal_body(&key, &h, &msg("hi"), origin, None).unwrap();
        let lying = Sealed {
            refs: good.refs.clone(),
            ..Sealed::decode(&plain).unwrap()
        };
        assert_eq!(open_body(&key, &h, &lying), None);
    }

    #[test]
    fn keys_differ_by_channel_week_and_secret() {
        let s = [7; 32];
        let k = period_key(&s, &Hash([1; 32]), 10);
        assert_ne!(k, period_key(&s, &Hash([2; 32]), 10));
        assert_ne!(k, period_key(&s, &Hash([1; 32]), 11));
        assert_ne!(k, period_key(&[8; 32], &Hash([1; 32]), 10));
        assert_eq!(week_of(WEEK_MS * 3 + 5), 3);
    }

    #[test]
    fn seal_open_round_trip_and_header_binding() {
        let key = [9; 32];
        let h = header();
        let sealed = Sealed::decode(&seal_body(&key, &h, &msg("hi"), None, None).unwrap()).unwrap();
        assert_eq!(
            open_body(&key, &h, &sealed),
            Some(Opened {
                body: msg("hi"),
                origin: None
            })
        );
        let again =
            Sealed::decode(&seal_body(&key, &h, &msg("hi"), Some(Hash([5; 32])), None).unwrap())
                .unwrap();
        assert_eq!(
            open_body(&key, &h, &again).and_then(|o| o.origin),
            Some(Hash([5; 32]))
        );
        assert_eq!(open_body(&[8; 32], &h, &sealed), None);
        let moved = SealHeader { seq: 99, ..h };
        assert_eq!(open_body(&key, &moved, &sealed), None);
        let mut bad = sealed.clone();
        bad.ciphertext[0] ^= 1;
        assert_eq!(open_body(&key, &h, &bad), None);
    }
}
