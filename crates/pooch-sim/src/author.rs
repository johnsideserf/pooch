//! Signing entries as a member's device.
//!
//! An [`Author`] is one device of one identity: a signing key, the
//! identity ID and the device's `seq` counter. The counter belongs with the
//! key (it is "durable device state"), so a node that crashes and loses
//! its entry store keeps counting from where it was and never equivocates
//! by accident.

use pooch_crypto::{PublicKey, SigningKey, hash_blake3};
use pooch_log::CommunityStore;
use pooch_wire::body::{Body, CommunityGenesis, CommunityKind, IdentityGenesis, Message};
use pooch_wire::{CommunityId, Entry, EntryId, Hash, IdentityId, LogId, SignedEntry};

/// The recovery key of everybody in a simulation: nobody uses a code there.
const NOBODYS_CODE: PublicKey = PublicKey([0; 32]);

/// A deterministic key from a label (simulation only).
pub fn key_from(label: &str) -> SigningKey {
    SigningKey::from_seed(hash_blake3(label.as_bytes()).0)
}

/// One device of one identity.
#[derive(Debug)]
pub struct Author {
    key: SigningKey,
    identity: IdentityId,
    next_seq: u64,
}

impl Author {
    /// Founds a community: returns the founder (the owner) and the
    /// community genesis entry.
    pub fn found(key: SigningKey, name: &str, ts: u64) -> (Author, SignedEntry) {
        let g = Entry {
            kind: pooch_wire::Kind::COMMUNITY_GENESIS,
            ts,
            body: Body::CommunityGenesis(CommunityGenesis {
                name: name.into(),
                community_kind: CommunityKind::Standard,
                expires_at: None,
                recovery: NOBODYS_CODE,
            })
            .encode(),
            ..Entry::default()
        }
        .sign(&key);
        let author = Author {
            key,
            identity: g.id(),
            next_seq: 1,
        };
        (author, g)
    }

    /// Creates a new identity in `community`: returns its first device and
    /// its `identity_genesis` entry, citing `parents` (membership heads).
    pub fn new_identity(
        key: SigningKey,
        community: CommunityId,
        parents: &[EntryId],
        agent_of: Option<IdentityId>,
        ts: u64,
    ) -> (Author, SignedEntry) {
        let e = Entry {
            community,
            log: community,
            kind: pooch_wire::Kind::IDENTITY_GENESIS,
            author: Hash::ZERO,
            seq: 1,
            parents: parents.to_vec(),
            ts,
            body: Body::IdentityGenesis(match agent_of {
                Some(of) => IdentityGenesis::Agent { of },
                None => IdentityGenesis::Person {
                    recovery: NOBODYS_CODE,
                },
            })
            .encode(),
            ..Entry::default()
        }
        .sign(&key);
        let author = Author {
            key,
            identity: e.id(),
            next_seq: 2,
        };
        (author, e)
    }

    /// Another device of an existing identity (its first entry is the
    /// `device_add` an earlier device signs).
    pub fn new_device(key: SigningKey, identity: IdentityId) -> Author {
        Author {
            key,
            identity,
            next_seq: 1,
        }
    }

    /// The identity ID.
    pub fn id(&self) -> IdentityId {
        self.identity
    }

    /// A key-log entry (spike 4) on top of `store`'s heads.
    pub fn key_entry(&mut self, store: &CommunityStore, body: &Body, ts: u64) -> SignedEntry {
        let seq = self.next_seq;
        self.next_seq += 1;
        pooch_group::key_entry(store, &self.key, self.identity, seq, body, ts)
    }

    /// A sealed content entry (spike 4), or why it can't be sealed yet.
    /// `seq` is only used up on success.
    pub fn sealed(
        &mut self,
        engine: &pooch_group::Engine,
        store: &CommunityStore,
        log: LogId,
        body: &Body,
        ts: u64,
    ) -> Result<SignedEntry, pooch_group::Blocked> {
        let e = engine.seal_entry(
            store,
            &self.key,
            self.identity,
            self.next_seq,
            log,
            body,
            ts,
        )?;
        self.next_seq += 1;
        Ok(e)
    }

    /// A re-post (spike 4) sealed on the current branch, or why not yet.
    pub fn reposted(
        &mut self,
        engine: &pooch_group::Engine,
        store: &CommunityStore,
        r: &pooch_group::Repost,
        ts: u64,
    ) -> Result<SignedEntry, pooch_group::Blocked> {
        let e = engine.seal_repost(store, &self.key, self.next_seq, r, ts)?;
        self.next_seq += 1;
        Ok(e)
    }

    /// The device key.
    pub fn key(&self) -> &SigningKey {
        &self.key
    }

    /// The `seq` the next entry will use.
    pub fn next_seq(&self) -> u64 {
        self.next_seq
    }

    /// Signs an entry with the next `seq`.
    #[allow(clippy::too_many_arguments)]
    pub fn sign(
        &mut self,
        community: CommunityId,
        log: LogId,
        body: &Body,
        parents: &[EntryId],
        auth_heads: &[EntryId],
        ts: u64,
    ) -> SignedEntry {
        let seq = self.next_seq;
        self.next_seq += 1;
        self.sign_with_seq(seq, community, log, body, parents, auth_heads, ts)
    }

    /// Signs an entry with a chosen `seq`, without touching the counter
    /// (to equivocate on purpose).
    #[allow(clippy::too_many_arguments)]
    pub fn sign_with_seq(
        &self,
        seq: u64,
        community: CommunityId,
        log: LogId,
        body: &Body,
        parents: &[EntryId],
        auth_heads: &[EntryId],
        ts: u64,
    ) -> SignedEntry {
        Entry {
            community,
            log,
            kind: body.kind(),
            author: self.identity,
            seq,
            parents: parents.to_vec(),
            auth_heads: auth_heads.to_vec(),
            ts,
            body: body.encode(),
            ..Entry::default()
        }
        .sign(&self.key)
    }

    /// A membership entry on top of `store`'s membership heads.
    pub fn membership(&mut self, store: &CommunityStore, body: &Body, ts: u64) -> SignedEntry {
        let c = store.community();
        let parents = store.heads(&c);
        self.sign(c, c, body, &parents, &[], ts)
    }

    /// A content entry in `log` on top of `store`'s heads of that log,
    /// citing the current membership heads.
    pub fn content(
        &mut self,
        store: &CommunityStore,
        log: LogId,
        body: &Body,
        ts: u64,
    ) -> SignedEntry {
        let c = store.community();
        let parents = store.heads(&log);
        let auth = store.heads(&c);
        self.sign(c, log, body, &parents, &auth, ts)
    }

    /// A text message in `log`.
    pub fn say(&mut self, store: &CommunityStore, log: LogId, text: &str, ts: u64) -> SignedEntry {
        let body = Body::Message(Message {
            text: text.into(),
            ..Message::default()
        });
        self.content(store, log, &body, ts)
    }
}
