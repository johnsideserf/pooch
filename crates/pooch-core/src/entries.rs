//! Making signed entries: founding a community, membership and content
//! entries, with `seq` handled as durable device state.
//!
//! `seq` is per device, per community, across every log (pooch-log's
//! equivocation rule). [`next_seq`] takes the larger of what the profile
//! remembers and what the store shows, so a device never reuses one even
//! if one of the two is behind.

use pooch_crypto::{PublicKey, SigningKey};
use pooch_log::CommunityStore;
use pooch_wire::body::{
    Body, ChannelCreate, CommunityGenesis, CommunityKind, IdentityGenesis, MemberAdd, ProfileSet,
    ServerList,
};
use pooch_wire::{CommunityId, Entry, EntryId, Hash, IdentityId, Kind, LogId, SignedEntry};

/// Milliseconds since the Unix epoch.
pub fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
        .unwrap_or(0)
}

/// Seconds since the Unix epoch.
pub fn now_secs() -> u64 {
    now_ms() / 1000
}

/// The next `seq` to sign with.
pub fn next_seq(store: &CommunityStore, device: &PublicKey, remembered: u64) -> u64 {
    remembered.max(store.max_seq(device) + 1)
}

/// A membership entry on top of the store's membership heads.
pub fn membership_entry(
    store: &CommunityStore,
    key: &SigningKey,
    author: IdentityId,
    seq: u64,
    body: &Body,
    ts: u64,
) -> SignedEntry {
    let c = store.community();
    entry_on(store.heads(&c), c, key, author, seq, body, ts)
}

pub(crate) fn entry_on(
    parents: Vec<EntryId>,
    c: CommunityId,
    key: &SigningKey,
    author: IdentityId,
    seq: u64,
    body: &Body,
    ts: u64,
) -> SignedEntry {
    Entry {
        community: c,
        log: c,
        kind: body.kind(),
        author,
        seq,
        parents,
        ts,
        body: body.encode(),
        ..Entry::default()
    }
    .sign(key)
}

/// An entry that changes nothing and ties `parents` together, so that the
/// next one can cite this one instead of all of them: `author`'s name and
/// avatar once more. It also cites something on which it counts: `parents`
/// may all be from before `author` was there, and nobody has to take an
/// entry that never counted.
pub(crate) fn tie_entry(
    store: &CommunityStore,
    key: &SigningKey,
    author: IdentityId,
    seq: u64,
    mut parents: Vec<EntryId>,
    ts: u64,
) -> SignedEntry {
    parents.extend(store.membership().stands_on(&author, &key.public()));
    parents.sort_unstable();
    parents.dedup();
    let is = store.membership().state().profiles.get(&author).cloned();
    let body = Body::ProfileSet(ProfileSet {
        name: is.as_ref().map_or(String::new(), |p| p.name.clone()),
        avatar: is.and_then(|p| p.avatar),
    });
    entry_on(parents, store.community(), key, author, seq, &body, ts)
}

/// A content entry in `log`, citing current membership heads.
pub fn content_entry(
    store: &CommunityStore,
    key: &SigningKey,
    author: IdentityId,
    seq: u64,
    log: LogId,
    body: &Body,
    ts: u64,
) -> SignedEntry {
    let c = store.community();
    Entry {
        community: c,
        log,
        kind: body.kind(),
        author,
        seq,
        parents: store.heads(&log),
        auth_heads: store.heads(&c),
        ts,
        body: body.encode(),
        ..Entry::default()
    }
    .sign(key)
}

/// A new identity's first entry. Its ID is the identity ID.
pub fn identity_genesis(
    key: &SigningKey,
    community: CommunityId,
    heads: &[EntryId],
    whose: IdentityGenesis,
    ts: u64,
) -> SignedEntry {
    let mut parents = heads.to_vec();
    parents.sort();
    parents.dedup();
    Entry {
        community,
        log: community,
        kind: Kind::IDENTITY_GENESIS,
        author: Hash::ZERO,
        seq: 1,
        parents,
        ts,
        body: Body::IdentityGenesis(whose).encode(),
        ..Entry::default()
    }
    .sign(key)
}

/// What founding a community produced.
#[derive(Debug)]
pub struct Founded {
    /// Every entry, in order (genesis first).
    pub entries: Vec<SignedEntry>,
    /// The community ID (= the owner's identity).
    pub community: CommunityId,
    /// The server's identity.
    pub server_identity: IdentityId,
    /// The `#general` channel.
    pub general: LogId,
    /// The owner device's next `seq`.
    pub owner_next_seq: u64,
    /// The server device's next `seq`.
    pub server_next_seq: u64,
}

/// Founds a community: the genesis by the owner's device, `#general`, and
/// the server's identity, which the owner adds and enrols in the
/// `server_list` (protocol-outline §2, §13; spike 4: the list is the
/// sequencer priority). Being on it is what lets the server sign
/// `member_add` for invite joins; it has no rank. There is no welcome
/// message here any more: content is
/// sealed, and there are no keys yet (see `ProfileConfig::pending_welcome`).
pub fn found_community(
    owner: &SigningKey,
    server: &SigningKey,
    name: &str,
    owner_name: Option<&str>,
    recovery: PublicKey,
    ts: u64,
) -> Result<Founded, pooch_log::InsertError> {
    let genesis = Entry {
        kind: Kind::COMMUNITY_GENESIS,
        ts,
        body: Body::CommunityGenesis(CommunityGenesis {
            name: name.into(),
            community_kind: CommunityKind::Standard,
            expires_at: None,
            recovery,
        })
        .encode(),
        ..Entry::default()
    }
    .sign(owner);
    let c = genesis.id();
    let mut store = CommunityStore::new(genesis.bytes())?;
    let mut entries = vec![genesis];
    let mut owner_seq = 1;
    fn push(
        store: &mut CommunityStore,
        entries: &mut Vec<SignedEntry>,
        e: SignedEntry,
    ) -> Result<EntryId, pooch_log::InsertError> {
        store.insert(e.bytes())?;
        let id = e.id();
        entries.push(e);
        Ok(id)
    }
    let e = membership_entry(
        &store,
        owner,
        c,
        owner_seq,
        &Body::ChannelCreate(ChannelCreate {
            name: "general".into(),
            topic: String::new(),
        }),
        ts,
    );
    let general = push(&mut store, &mut entries, e)?;
    owner_seq += 1;
    let e = identity_genesis(server, c, &store.heads(&c), IdentityGenesis::Server, ts);
    let server_identity = push(&mut store, &mut entries, e)?;
    let e = membership_entry(
        &store,
        owner,
        c,
        owner_seq,
        &Body::MemberAdd(MemberAdd {
            identity: server_identity,
        }),
        ts,
    );
    push(&mut store, &mut entries, e)?;
    owner_seq += 1;
    let e = membership_entry(
        &store,
        owner,
        c,
        owner_seq,
        &Body::ServerList(ServerList {
            servers: vec![server_identity],
        }),
        ts,
    );
    push(&mut store, &mut entries, e)?;
    owner_seq += 1;
    // Spike 7: the owner's display name, if given at setup.
    if let Some(n) = owner_name {
        let e = membership_entry(
            &store,
            owner,
            c,
            owner_seq,
            &Body::ProfileSet(ProfileSet {
                name: n.into(),
                avatar: None,
            }),
            ts,
        );
        push(&mut store, &mut entries, e)?;
        owner_seq += 1;
    }
    Ok(Founded {
        entries,
        community: c,
        server_identity,
        general,
        owner_next_seq: owner_seq,
        server_next_seq: 2,
    })
}

#[cfg(test)]
mod tests {
    use pooch_wire::body::Role;

    use super::*;

    #[test]
    fn founding_makes_a_valid_community_with_a_server_without_rank() {
        let owner = SigningKey::from_seed([1; 32]);
        let server = SigningKey::from_seed([2; 32]);
        let code = SigningKey::from_seed([3; 32]).public();
        let f = found_community(&owner, &server, "pack", Some("Ana"), code, 1_000).unwrap();
        let mut store = CommunityStore::new(f.entries[0].bytes()).unwrap();
        for e in &f.entries[1..] {
            store.insert(e.bytes()).unwrap();
        }
        for e in &f.entries {
            assert!(
                store.status(&e.id()).unwrap().is_accepted(),
                "{:?}",
                e.entry().kind
            );
        }
        let state = store.membership().state();
        assert_eq!(state.role(&f.server_identity), Some(Role::Member));
        assert_eq!(f.entries.len(), 6);
        let add = Body::MemberAdd(MemberAdd {
            identity: f.server_identity,
        });
        let kinds = f.entries.iter().map(|e| e.entry().kind);
        assert!(kinds.clone().all(|k| k != Kind::ROLE_SET));
        assert_eq!(kinds.filter(|k| *k == add.kind()).count(), 1);
        assert_eq!(state.channels.len(), 1);
        assert_eq!(store.max_seq(&owner.public()) + 1, f.owner_next_seq);
        assert_eq!(next_seq(&store, &server.public(), 0), f.server_next_seq);
        assert_eq!(state.servers, vec![f.server_identity]);
        assert_eq!(
            state.profiles.get(&f.community).map(|p| p.name.as_str()),
            Some("Ana")
        );
        // No content yet: there are no keys to seal it with.
        assert!(
            store
                .channel_view(&f.general)
                .is_none_or(|v| v.messages.is_empty())
        );
    }
}
