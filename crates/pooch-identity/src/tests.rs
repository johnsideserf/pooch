//! Unit tests for identity chains. The attacks on a removal are in
//! `removals`.

use super::*;
use pooch_crypto::SigningKey;
use pooch_wire::body::{CommunityGenesis, CommunityKind, DeviceChange, IdentityGenesis};
use pooch_wire::{Entry, Hash};

mod recovery;
mod removals;
mod speed;

fn key(n: u8) -> SigningKey {
    SigningKey::from_seed([n; 32])
}

/// A membership log under construction.
#[derive(Default)]
struct Log {
    graph: CausalGraph,
    entries: Vec<SignedEntry>,
    community: Hash,
    seq: u64,
}

impl Log {
    /// Starts a log with a community genesis signed by `founder`.
    fn new(founder: &SigningKey) -> (Log, IdentityId) {
        let body = Body::CommunityGenesis(CommunityGenesis {
            name: "test".into(),
            community_kind: CommunityKind::Standard,
            expires_at: None,
            // Nobody has the code.
            recovery: key(255).public(),
        });
        let g = Entry {
            kind: Kind::COMMUNITY_GENESIS,
            body: body.encode(),
            ..Entry::default()
        }
        .sign(founder);
        let mut log = Log {
            community: g.id(),
            ..Log::default()
        };
        let id = log.push(g);
        (log, id)
    }

    fn push(&mut self, e: SignedEntry) -> EntryId {
        self.graph
            .insert(e.id(), &e.entry().parents)
            .expect("parents present");
        self.entries.push(e.clone());
        e.id()
    }

    fn write(
        &mut self,
        signer: &SigningKey,
        author: IdentityId,
        body: Body,
        parents: &[EntryId],
    ) -> EntryId {
        self.seq += 1;
        let e = Entry {
            community: self.community,
            log: self.community,
            kind: body.kind(),
            author,
            seq: self.seq,
            parents: parents.to_vec(),
            body: body.encode(),
            ..Entry::default()
        }
        .sign(signer);
        self.push(e)
    }

    fn new_identity(&mut self, first: &SigningKey, parents: &[EntryId]) -> IdentityId {
        self.write(
            first,
            Hash::ZERO,
            Body::IdentityGenesis(IdentityGenesis::Server),
            parents,
        )
    }

    fn add(
        &mut self,
        signer: &SigningKey,
        id: IdentityId,
        new: &SigningKey,
        parents: &[EntryId],
    ) -> EntryId {
        self.write(
            signer,
            id,
            Body::DeviceAdd(DeviceChange {
                device: new.public(),
            }),
            parents,
        )
    }

    fn remove(
        &mut self,
        signer: &SigningKey,
        id: IdentityId,
        gone: &SigningKey,
        parents: &[EntryId],
    ) -> EntryId {
        self.write(
            signer,
            id,
            Body::DeviceRemove(DeviceChange {
                device: gone.public(),
            }),
            parents,
        )
    }

    fn resolve(&self) -> Identities {
        Identities::resolve(&self.graph, &self.entries)
    }

    fn label(&self, ids: &Identities, e: EntryId) -> Option<Label<IdReason>> {
        ids.label(self.graph.idx(&e).expect("known")).cloned()
    }

    fn valid(&self, ids: &Identities, id: IdentityId, k: &SigningKey, heads: &[EntryId]) -> bool {
        ids.device_valid_at(&self.graph, &id, &k.public(), heads)
    }
}

#[test]
fn founder_identity_is_the_community_genesis() {
    let (log, founder) = Log::new(&key(1));
    let ids = log.resolve();
    assert_eq!(founder, log.community);
    assert!(log.valid(&ids, founder, &key(1), &[founder]));
    assert!(!log.valid(&ids, founder, &key(2), &[founder]));
    assert_eq!(ids.identities(), vec![founder]);
}

#[test]
fn identity_id_is_hash_of_genesis() {
    let (mut log, g) = Log::new(&key(1));
    let alice = log.new_identity(&key(10), &[g]);
    let ids = log.resolve();
    let genesis = &log.entries[1];
    assert_eq!(alice, genesis.id());
    assert_eq!(genesis.author_identity(), alice);
    assert!(log.valid(&ids, alice, &key(10), &[alice]));
}

#[test]
fn added_device_is_valid_only_after_the_add() {
    let (mut log, g) = Log::new(&key(1));
    let alice = log.new_identity(&key(10), &[g]);
    let add = log.add(&key(10), alice, &key(11), &[alice]);
    let ids = log.resolve();
    assert_eq!(log.label(&ids, add), Some(Label::In));
    assert!(!log.valid(&ids, alice, &key(11), &[alice]));
    assert!(log.valid(&ids, alice, &key(11), &[add]));
    assert_eq!(
        ids.devices_in(&log.graph, &alice, &log.graph.closure_of_ids(&[add]))
            .len(),
        2
    );
}

#[test]
fn any_current_device_can_add_and_revoke() {
    let (mut log, g) = Log::new(&key(1));
    let alice = log.new_identity(&key(10), &[g]);
    let a1 = log.add(&key(10), alice, &key(11), &[alice]);
    // The new device adds a third, then revokes the first.
    let a2 = log.add(&key(11), alice, &key(12), &[a1]);
    let r = log.remove(&key(11), alice, &key(10), &[a2]);
    let ids = log.resolve();
    assert!(ids.is_effective(log.graph.idx(&r).unwrap()));
    assert!(!log.valid(&ids, alice, &key(10), &[r]));
    assert!(log.valid(&ids, alice, &key(12), &[r]));
}

#[test]
fn revoked_device_then_signs_is_rejected() {
    let (mut log, g) = Log::new(&key(1));
    let alice = log.new_identity(&key(10), &[g]);
    let a1 = log.add(&key(10), alice, &key(11), &[alice]);
    let r = log.remove(&key(11), alice, &key(10), &[a1]);
    // The revoked device, having seen its revocation, tries to add a key.
    let late = log.add(&key(10), alice, &key(13), &[r]);
    let ids = log.resolve();
    assert_eq!(
        log.label(&ids, late),
        Some(Label::Out(IdReason::SignerNotValid))
    );
    assert!(!log.valid(&ids, alice, &key(13), &[late]));
}

#[test]
fn stolen_device_backdated_add_is_rejected() {
    // Device 11 revokes device 10. Device 10 (stolen), not citing the
    // revocation, enrolls device 13. Strong removal rejects the enrollment.
    let (mut log, g) = Log::new(&key(1));
    let alice = log.new_identity(&key(10), &[g]);
    let a1 = log.add(&key(10), alice, &key(11), &[alice]);
    let r = log.remove(&key(11), alice, &key(10), &[a1]);
    let sneaky = log.add(&key(10), alice, &key(13), &[a1]);
    let ids = log.resolve();
    assert_eq!(log.label(&ids, r), Some(Label::In));
    assert_eq!(
        log.label(&ids, sneaky),
        Some(Label::Out(IdReason::ConcurrentRevocation))
    );
    assert!(!log.valid(&ids, alice, &key(13), &[r, sneaky]));
    assert!(!log.valid(&ids, alice, &key(10), &[r, sneaky]));
    assert!(log.valid(&ids, alice, &key(11), &[r, sneaky]));
}

#[test]
fn concurrent_mutual_revocation_revokes_both() {
    let (mut log, g) = Log::new(&key(1));
    let alice = log.new_identity(&key(10), &[g]);
    let a1 = log.add(&key(10), alice, &key(11), &[alice]);
    let r1 = log.remove(&key(10), alice, &key(11), &[a1]);
    let r2 = log.remove(&key(11), alice, &key(10), &[a1]);
    let ids = log.resolve();
    assert_eq!(log.label(&ids, r1), Some(Label::Contested));
    assert_eq!(log.label(&ids, r2), Some(Label::Contested));
    assert!(!log.valid(&ids, alice, &key(10), &[r1, r2]));
    assert!(!log.valid(&ids, alice, &key(11), &[r1, r2]));
    // Before the merge each side only saw its own revocation.
    assert!(log.valid(&ids, alice, &key(10), &[r1]));
    assert!(!log.valid(&ids, alice, &key(11), &[r1]));
}

#[test]
fn three_way_revocation_cycle_revokes_all() {
    let (mut log, g) = Log::new(&key(1));
    let alice = log.new_identity(&key(10), &[g]);
    let a1 = log.add(&key(10), alice, &key(11), &[alice]);
    let a2 = log.add(&key(10), alice, &key(12), &[a1]);
    let r1 = log.remove(&key(10), alice, &key(11), &[a2]);
    let r2 = log.remove(&key(11), alice, &key(12), &[a2]);
    let r3 = log.remove(&key(12), alice, &key(10), &[a2]);
    let ids = log.resolve();
    for r in [r1, r2, r3] {
        assert_eq!(log.label(&ids, r), Some(Label::Contested));
    }
    for k in [10, 11, 12] {
        assert!(!log.valid(&ids, alice, &key(k), &[r1, r2, r3]));
    }
}

/// 10 removes 11 while 11 removes 12. Up to spike 14 the second removal was
/// void and 12 stayed. A thief could keep a removed device that way, so
/// since spike 15 both count.
#[test]
fn a_removal_stands_though_its_signer_was_being_removed() {
    let (mut log, g) = Log::new(&key(1));
    let alice = log.new_identity(&key(10), &[g]);
    let a1 = log.add(&key(10), alice, &key(11), &[alice]);
    let a2 = log.add(&key(10), alice, &key(12), &[a1]);
    let r1 = log.remove(&key(10), alice, &key(11), &[a2]);
    let r2 = log.remove(&key(11), alice, &key(12), &[a2]);
    let ids = log.resolve();
    assert_eq!(log.label(&ids, r1), Some(Label::In));
    assert_eq!(log.label(&ids, r2), Some(Label::Contested));
    assert!(log.valid(&ids, alice, &key(10), &[r1, r2]));
    assert!(!log.valid(&ids, alice, &key(11), &[r1, r2]));
    assert!(!log.valid(&ids, alice, &key(12), &[r1, r2]));
}

#[test]
fn revoked_key_cannot_be_re_added() {
    let (mut log, g) = Log::new(&key(1));
    let alice = log.new_identity(&key(10), &[g]);
    let a1 = log.add(&key(10), alice, &key(11), &[alice]);
    let r = log.remove(&key(10), alice, &key(11), &[a1]);
    let again = log.add(&key(10), alice, &key(11), &[r]);
    let ids = log.resolve();
    assert_eq!(
        log.label(&ids, again),
        Some(Label::Out(IdReason::DeviceAlreadyKnown))
    );
}

#[test]
fn device_key_belongs_to_one_identity() {
    let (mut log, g) = Log::new(&key(1));
    let alice = log.new_identity(&key(10), &[g]);
    let bob = log.new_identity(&key(20), &[alice]);
    let steal = log.add(&key(20), bob, &key(10), &[bob]);
    let dup = log.new_identity(&key(10), &[bob]);
    let ids = log.resolve();
    assert_eq!(
        log.label(&ids, steal),
        Some(Label::Out(IdReason::DeviceKeyInUse))
    );
    assert_eq!(
        log.label(&ids, dup),
        Some(Label::Out(IdReason::DeviceKeyInUse))
    );
}

#[test]
fn foreign_device_cannot_sign_for_identity() {
    let (mut log, g) = Log::new(&key(1));
    let alice = log.new_identity(&key(10), &[g]);
    let bob = log.new_identity(&key(20), &[alice]);
    let forged = log.add(&key(20), alice, &key(21), &[bob]);
    let ids = log.resolve();
    assert_eq!(
        log.label(&ids, forged),
        Some(Label::Out(IdReason::SignerNotValid))
    );
}

#[test]
fn genesis_must_use_zero_author() {
    let (mut log, g) = Log::new(&key(1));
    let bad = log.write(
        &key(10),
        Hash([7; 32]),
        Body::IdentityGenesis(IdentityGenesis::Server),
        &[g],
    );
    let ids = log.resolve();
    assert_eq!(
        log.label(&ids, bad),
        Some(Label::Out(IdReason::BadSentinel))
    );
    assert!(!ids.exists_in(&log.graph, &bad, &log.graph.closure_of_ids(&[bad])));
}

#[test]
fn chain_entry_needs_genesis_in_past() {
    let (mut log, g) = Log::new(&key(1));
    let alice = log.new_identity(&key(10), &[g]);
    // Cites only the community genesis, not alice's genesis.
    let orphan = log.add(&key(10), alice, &key(11), &[g]);
    let ids = log.resolve();
    assert_eq!(
        log.label(&ids, orphan),
        Some(Label::Out(IdReason::MissingGenesis))
    );
}

#[test]
fn agent_of_is_read_from_genesis() {
    let (mut log, g) = Log::new(&key(1));
    let bot = log.write(
        &key(30),
        Hash::ZERO,
        Body::IdentityGenesis(IdentityGenesis::Agent { of: g }),
        &[g],
    );
    let ids = log.resolve();
    assert_eq!(ids.agent_of(&log.graph, &bot), Some(g));
    assert_eq!(ids.agent_of(&log.graph, &g), None);
}

#[test]
fn revocations_lists_effective_ones() {
    let (mut log, g) = Log::new(&key(1));
    let alice = log.new_identity(&key(10), &[g]);
    let a1 = log.add(&key(10), alice, &key(11), &[alice]);
    let r = log.remove(&key(11), alice, &key(10), &[a1]);
    let ids = log.resolve();
    assert_eq!(
        ids.revocations(&log.graph, &alice, &key(10).public()),
        vec![log.graph.idx(&r).unwrap()]
    );
    let none = ids.revocations(&log.graph, &alice, &key(11).public());
    assert!(none.is_empty());
}
