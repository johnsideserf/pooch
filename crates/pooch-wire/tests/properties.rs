//! Property tests for the wire format: random entries round trip exactly,
//! and the decoder never panics, whatever bytes it is given.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use pooch_crypto::{Hash, SigningKey};
use pooch_wire::body::*;
use pooch_wire::envelope::Sealed;
use pooch_wire::file::{Attachment, FileKey, FileMsg, Manifest, Thumb};
use pooch_wire::{Entry, Kind, SignedEntry};
use proptest::prelude::*;
use proptest::test_runner::FileFailurePersistence;

fn hash() -> impl Strategy<Value = Hash> {
    any::<[u8; 32]>().prop_map(Hash)
}

fn entry() -> impl Strategy<Value = (Entry, [u8; 32])> {
    (
        (hash(), hash(), any::<u32>(), hash(), any::<u64>()),
        (
            proptest::collection::vec(hash(), 0..4),
            proptest::collection::vec(hash(), 0..4),
            proptest::option::of(any::<u64>()),
            any::<u64>(),
            proptest::collection::vec(any::<u8>(), 0..64),
        ),
        any::<[u8; 32]>(),
    )
        .prop_map(
            |(
                (community, log, kind, author, seq),
                (parents, auth_heads, epoch, ts, body),
                seed,
            )| {
                (
                    Entry {
                        community,
                        log,
                        kind: Kind(kind),
                        author,
                        seq,
                        parents,
                        auth_heads,
                        epoch,
                        ts,
                        body,
                        ..Entry::default()
                    },
                    seed,
                )
            },
        )
}

fn attachment() -> impl Strategy<Value = Attachment> {
    (
        ("[^\u{0}]{1,30}", "[a-z]{1,8}/[a-z]{1,8}", 1..u64::MAX),
        (any::<[u8; 32]>(), hash()),
        proptest::option::of((1..u32::MAX, 1..u32::MAX)),
        proptest::option::of(".{1,20}"),
        proptest::option::of((any::<[u8; 32]>(), hash(), 1..u32::MAX, 1..u32::MAX)),
    )
        .prop_map(
            |((name, kind, size), (key, id), dims, alt, thumb)| Attachment {
                name,
                kind,
                size,
                key: FileKey(key),
                id,
                dims,
                alt,
                thumb: thumb.map(|(key, id, width, height)| Thumb {
                    key: FileKey(key),
                    id,
                    width,
                    height,
                }),
            },
        )
}

fn message() -> impl Strategy<Value = Body> {
    (
        ".{0,40}",
        proptest::collection::vec(hash(), 0..4),
        proptest::option::of(hash()),
        proptest::collection::vec(attachment(), 0..=10),
    )
        .prop_map(|(text, mentions, reply_to, files)| {
            Body::Message(Message {
                text,
                mentions,
                reply_to,
                files,
            })
        })
}

/// Proptest's defaults (which read `PROPTEST_CASES`), with failures saved
/// in `crates/pooch-wire/proptest-regressions/properties.txt`: the default
/// location rule looks for a `lib.rs` next to the test file, which
/// integration tests do not have.
fn config() -> ProptestConfig {
    ProptestConfig {
        failure_persistence: Some(Box::new(FileFailurePersistence::Direct(
            "proptest-regressions/properties.txt",
        ))),
        ..ProptestConfig::default()
    }
}

proptest! {
    #![proptest_config(config())]

    #[test]
    fn signed_entries_round_trip((e, seed) in entry()) {
        let signed = e.sign(&SigningKey::from_seed(seed));
        let back = SignedEntry::decode(signed.bytes()).unwrap();
        prop_assert_eq!(back.id(), signed.id());
        prop_assert_eq!(back.entry(), signed.entry());
        prop_assert_eq!(back.bytes(), signed.bytes());
    }

    #[test]
    fn message_bodies_round_trip(body in message()) {
        let bytes = body.encode();
        let back = Body::decode(Kind::MESSAGE, &bytes).unwrap();
        prop_assert_eq!(back.encode(), bytes);
    }

    #[test]
    fn decoding_random_bytes_never_panics(bytes in proptest::collection::vec(any::<u8>(), 0..512)) {
        let _ = SignedEntry::decode(&bytes);
        for info in pooch_wire::REGISTRY {
            let _ = Body::decode(info.kind, &bytes);
        }
        let _ = FileMsg::decode(&bytes);
        let _ = Manifest::decode(&bytes);
        let _ = Sealed::decode(&bytes);
    }

    /// Any single-byte change to a valid entry is rejected: it breaks the
    /// structure, the canonical form, or the signature (accepting it would
    /// need an Ed25519 forgery).
    #[test]
    fn mutated_entries_are_rejected(
        (e, seed) in entry(),
        pos in any::<prop::sample::Index>(),
        delta in 1u8..=255,
    ) {
        let signed = e.sign(&SigningKey::from_seed(seed));
        let mut bytes = signed.bytes().to_vec();
        let i = pos.index(bytes.len());
        bytes[i] = bytes[i].wrapping_add(delta);
        prop_assert!(SignedEntry::decode(&bytes).is_err());
    }

    /// Truncating a valid entry anywhere is rejected, never a panic.
    #[test]
    fn truncated_entries_are_rejected((e, seed) in entry(), cut in any::<prop::sample::Index>()) {
        let signed = e.sign(&SigningKey::from_seed(seed));
        let bytes = signed.bytes();
        let n = cut.index(bytes.len());
        prop_assert!(SignedEntry::decode(&bytes[..n]).is_err());
    }
}
