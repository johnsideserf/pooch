//! Group identifiers and leaf credentials.
//!
//! **Groups** (protocol-outline §7.1): one MLS group **per channel**, open
//! or restricted, and one per DM. (Decided 21 Dec 2026. The first
//! cut of spike 4 shared one group among all open channels, so an agent
//! scoped to some open channels could only be left out of all of them;
//! with a group per channel such an agent is a leaf exactly where its
//! scope reaches. Always per channel, rather than switching when the
//! first narrow agent arrives, so there is no switch-over every member
//! would have to agree on, and an open channel that becomes restricted
//! keeps its group and just loses leaves.) A group's MLS group ID is a
//! fixed derivation, so every member names the same group without an
//! entry creating it:
//!
//! ```text
//! group_id = derive_key("pooch group id v1", community ‖ tag ‖ id)
//!   tag 0: (reserved; the first cut's shared open group)
//!   tag 1: channel          id = the channel's log ID
//!   tag 2: DM               id = the dm_open entry ID
//! ```
//!
//! The 32 bytes double as the [`GroupRef`] in key-log entries.
//!
//! **Credentials.** A leaf's MLS credential is a basic credential whose
//! identity is `["pooch leaf v1", community, identity]` (canonical CBOR),
//! and whose signature key is the **device key** from the identity chain.
//! A member checks both against the membership log before accepting a
//! leaf: the identity must be allowed in the group, and the key must be a
//! valid device of that identity. A leaf can't claim another device,
//! because the leaf node (and every Commit the leaf sends) is signed with
//! the device key itself.

use pooch_auth::{CommunityState, Readers};
use pooch_crypto::derive_key;
use pooch_log::CommunityStore;
use pooch_wire::body::GroupRef;
use pooch_wire::codec::{Dec, Enc, decode_canonical};
use pooch_wire::{ChannelId, CommunityId, Hash, IdentityId, LogId};

/// Which of a community's groups.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum GroupKind {
    /// A channel, open or restricted.
    Channel(ChannelId),
    /// A DM or group DM.
    Dm(ChannelId),
}

impl GroupKind {
    /// The group's ID in `community`.
    pub fn group_ref(&self, community: &CommunityId) -> GroupRef {
        let (tag, id) = match self {
            GroupKind::Channel(c) => (1u8, *c),
            GroupKind::Dm(d) => (2, *d),
        };
        let mut m = Vec::with_capacity(65);
        m.extend_from_slice(&community.0);
        m.push(tag);
        m.extend_from_slice(&id.0);
        Hash(derive_key("pooch group id v1", &m))
    }
}

/// The group a content log is encrypted for, under `state`: its channel's
/// group (a thread uses its channel's). `None` if the log is not a known
/// channel, thread or DM.
pub fn group_of(store: &CommunityStore, state: &CommunityState, log: &LogId) -> Option<GroupKind> {
    let channel = store.channel_of(log)?;
    Some(match state.readers(&channel)? {
        Readers::Open | Readers::Restricted(_) => GroupKind::Channel(channel),
        Readers::Dm(_) => GroupKind::Dm(channel),
    })
}

const CREDENTIAL_CONTEXT: &str = "pooch leaf v1";

/// The credential identity bytes for `identity` in `community`.
pub fn credential_identity(community: &CommunityId, identity: &IdentityId) -> Vec<u8> {
    let mut e = Enc::new();
    e.array(3)
        .str(CREDENTIAL_CONTEXT)
        .hash(community)
        .hash(identity);
    e.into_bytes()
}

/// Parses credential identity bytes; `None` unless canonical and labelled.
pub fn parse_credential(bytes: &[u8]) -> Option<(CommunityId, IdentityId)> {
    decode_canonical(
        bytes,
        |d: &mut Dec<'_>| {
            d.array_of(3)?;
            if d.str()? != CREDENTIAL_CONTEXT {
                return Err(pooch_wire::WireError::Shape("not a pooch leaf".into()));
            }
            Ok((d.hash()?, d.hash()?))
        },
        |(c, i)| credential_identity(c, i),
    )
    .ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn group_refs_differ_by_kind_and_id() {
        let c = Hash([1; 32]);
        let refs = [
            GroupKind::Channel(Hash([2; 32])).group_ref(&c),
            GroupKind::Channel(Hash([3; 32])).group_ref(&c),
            GroupKind::Dm(Hash([2; 32])).group_ref(&c),
            GroupKind::Channel(Hash([2; 32])).group_ref(&Hash([9; 32])),
        ];
        for (i, a) in refs.iter().enumerate() {
            for b in &refs[i + 1..] {
                assert_ne!(a, b);
            }
        }
    }

    #[test]
    fn credentials_round_trip_and_are_strict() {
        let c = Hash([1; 32]);
        let id = Hash([2; 32]);
        let bytes = credential_identity(&c, &id);
        assert_eq!(parse_credential(&bytes), Some((c, id)));
        assert_eq!(parse_credential(&bytes[..bytes.len() - 1]), None);
        let mut e = Enc::new();
        e.array(3).str("other").hash(&c).hash(&id);
        assert_eq!(parse_credential(&e.into_bytes()), None);
    }
}
