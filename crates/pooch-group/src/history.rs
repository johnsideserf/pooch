//! History grants (protocol-outline §8): period keys for a new leaf.
//!
//! When a leaf joins a group, the server (default mode) sends it the
//! period keys of existing entries it may read, as a `history_grant`
//! entry in the key log right after the Commit that added it. The keys
//! are HPKE-sealed (the group's ciphersuite: X-Wing, HKDF-SHA256,
//! AES-128-GCM) to the init key of the device's published key package,
//! with
//!
//! ```text
//! info = ["pooch history grant v1", community, group, device]   (CBOR)
//! aad  = key_package entry ID
//! plaintext = [period_key, ...]                                  (CBOR)
//! ```
//!
//! The KeyPackage init key is also what the MLS Welcome is sealed to; the
//! distinct `info` keeps the two uses apart. Only period keys are ever
//! sent, never epoch secrets.
//!
//! Which keys, by [`HistoryPolicy`] (the host's history setting, DD §8):
//!
//! - `Everything`: every period key of entries in the group's channels;
//! - `FromJoin`: none for a new member; for a new device of an existing
//!   member, the keys of entries sent after that member joined (their own
//!   history, not more). Never, not even the current period, a key to
//!   entries sent while the channel was restricted without them (spike 7:
//!   someone re-added when a channel is opened again gets nothing from
//!   the restricted time);
//! - `LastDays(n)`: the keys of weeks that overlap the last `n` days.
//!   Keys are per week, so this rounds out to whole weeks.
//!
//! Agents get grants only if their caps and owner allow history reads
//! (§8, DD §10); DMs get none (their members hold the keys already, and
//! the server is not in DMs).

use pooch_wire::WireError;
use pooch_wire::codec::{Dec, Enc, decode_canonical};
use pooch_wire::{CommunityId, EntryId, Hash};

use pooch_crypto::PublicKey;

/// How much history a joiner gets.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HistoryPolicy {
    /// All history.
    Everything,
    /// Nothing from before the join.
    FromJoin,
    /// The last `n` days, rounded out to whole weeks.
    LastDays(u32),
}

impl HistoryPolicy {
    /// From the host's `history` setting: `everything`, `from_join`, or
    /// `last_days:N`.
    pub fn parse(s: &str) -> Option<HistoryPolicy> {
        match s {
            "everything" => Some(HistoryPolicy::Everything),
            "from_join" => Some(HistoryPolicy::FromJoin),
            _ => s
                .strip_prefix("last_days:")
                .and_then(|n| n.parse().ok())
                .map(HistoryPolicy::LastDays),
        }
    }
}

/// The HPKE `info` for a grant.
pub fn grant_info(community: &CommunityId, group: &Hash, device: &PublicKey) -> Vec<u8> {
    let mut e = Enc::new();
    e.array(4)
        .str("pooch history grant v1")
        .hash(community)
        .hash(group)
        .key(device);
    e.into_bytes()
}

/// The HPKE `aad` for a grant.
pub fn grant_aad(key_package: &EntryId) -> Vec<u8> {
    key_package.0.to_vec()
}

/// Encodes a grant's keys.
pub fn encode_keys(keys: &[[u8; 32]]) -> Vec<u8> {
    let mut e = Enc::new();
    e.array(keys.len() as u64);
    for k in keys {
        e.bytes(k);
    }
    e.into_bytes()
}

/// Decodes a grant's keys.
pub fn decode_keys(bytes: &[u8]) -> Result<Vec<[u8; 32]>, WireError> {
    decode_canonical(
        bytes,
        |d: &mut Dec<'_>| {
            d.list(|d| {
                <[u8; 32]>::try_from(d.bytes()?)
                    .map_err(|_| WireError::Shape("period key must be 32 bytes".into()))
            })
        },
        |k| encode_keys(k),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn policy_parses_the_setting() {
        assert_eq!(
            HistoryPolicy::parse("everything"),
            Some(HistoryPolicy::Everything)
        );
        assert_eq!(
            HistoryPolicy::parse("from_join"),
            Some(HistoryPolicy::FromJoin)
        );
        assert_eq!(
            HistoryPolicy::parse("last_days:30"),
            Some(HistoryPolicy::LastDays(30))
        );
        assert_eq!(HistoryPolicy::parse("never"), None);
    }

    #[test]
    fn keys_round_trip() {
        let keys = vec![[1; 32], [2; 32]];
        assert_eq!(decode_keys(&encode_keys(&keys)).unwrap(), keys);
        assert!(decode_keys(&[0x81, 0x41, 0x00]).is_err());
    }
}
