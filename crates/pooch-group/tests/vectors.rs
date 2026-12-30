//! Pinned derivations for spike 4: values another implementation must
//! reproduce byte for byte. If one changes, every existing group, period
//! key and history grant becomes unreadable, so change them only with a
//! protocol version bump.
#![allow(clippy::unwrap_used)]

use pooch_crypto::PublicKey;
use pooch_group::GroupKind;
use pooch_group::history::{decode_keys, encode_keys, grant_aad, grant_info};
use pooch_group::ids::credential_identity;
use pooch_group::period::{key_id, period_key, week_of};
use pooch_wire::Hash;

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

const C: Hash = Hash([0x01; 32]);

#[test]
fn group_ids_are_pinned() {
    // One group per channel, open or restricted (tag 1; tag 0 reserved).
    assert_eq!(
        GroupKind::Channel(Hash([0x02; 32])).group_ref(&C).to_hex(),
        "3070b1af11aa2042cb79680276671726fdb5b8f78597afc727f168a7fd89a3cc",
        "channel"
    );
    assert_eq!(
        GroupKind::Dm(Hash([0x03; 32])).group_ref(&C).to_hex(),
        "1a1c81cb701c50758415ea56ac280bef875404175b79033000869dea0a774aad",
        "dm"
    );
}

#[test]
fn leaf_credential_is_pinned() {
    assert_eq!(
        hex(&credential_identity(&C, &Hash([0x22; 32]))),
        "836d706f6f6368206c6561662076315820010101010101010101010101010101010101010101010101010101010101010158202222222222222222222222222222222222222222222222222222222222222222",
        "credential identity"
    );
}

#[test]
fn period_keys_are_pinned() {
    // 2026-01-01T00:00:00Z starts week 2922 since the Unix epoch.
    let week = week_of(1_767_225_600_000);
    assert_eq!(week, 2922);
    let k = period_key(&[0x07; 32], &Hash([0x02; 32]), week);
    assert_eq!(
        hex(&k),
        "cc265992e2ba9f2f00f1fec4bbed11baa231773675c9942def2f732890a5e007",
        "period key"
    );
    assert_eq!(
        hex(&key_id(&k)),
        "0521b105b785fa40176f33513814c8cb",
        "key id"
    );
}

#[test]
fn history_grant_framing_is_pinned() {
    let info = grant_info(&C, &Hash([0x70; 32]), &PublicKey([0x04; 32]));
    assert_eq!(
        hex(&info),
        "8476706f6f636820686973746f7279206772616e74207631582001010101010101010101010101010101010101010101010101010101010101015820707070707070707070707070707070707070707070707070707070707070707058200404040404040404040404040404040404040404040404040404040404040404",
        "grant info"
    );
    // The AAD is the key_package entry ID itself.
    assert_eq!(
        hex(&grant_aad(&Hash([0x75; 32]))),
        "7575757575757575757575757575757575757575757575757575757575757575",
        "grant aad"
    );
    let keys = encode_keys(&[[0x0a; 32], [0x0b; 32]]);
    assert_eq!(
        hex(&keys),
        "8258200a0a0a0a0a0a0a0a0a0a0a0a0a0a0a0a0a0a0a0a0a0a0a0a0a0a0a0a0a0a0a0a58200b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b",
        "grant key list"
    );
    assert_eq!(decode_keys(&keys).unwrap(), vec![[0x0a; 32], [0x0b; 32]]);
}
