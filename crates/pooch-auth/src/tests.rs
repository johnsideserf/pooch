//! Unit tests for the resolver, the state fold and content checks.
//!
//! End-to-end adversarial scenarios (through the entry store) live in
//! `pooch-log/tests/adversarial.rs`; these tests exercise the rules directly
//! on a membership log.

use std::collections::HashMap;

use pooch_crypto::{PublicKey, SigningKey};
use pooch_identity::{IdOp, IdReason};
use pooch_wire::body::*;
use pooch_wire::{Entry, EntryId, Hash, IdentityId, Kind, SignedEntry};

use crate::*;

#[expect(clippy::pedantic, reason = "kept as it was")]
mod before;
mod circles;
mod devices;
mod junk;
mod moderation;
mod people;
mod props;
mod quarrels;
mod recovery;
mod same;
mod server_rights;
mod servers;
mod voids;

/// A participant: a device key and the identity it signs for.
pub(crate) struct Who {
    pub key: SigningKey,
    pub id: IdentityId,
}

/// A membership log under construction.
pub(crate) struct Log {
    pub entries: Vec<SignedEntry>,
    pub community: Hash,
    seq: HashMap<PublicKey, u64>,
}

pub(crate) fn key(n: u8) -> SigningKey {
    SigningKey::from_seed([n; 32])
}

/// The key made from the founder's recovery code (spike 17).
pub(crate) const FOUNDER_CODE: u8 = 200;

/// The key made from the recovery code of the person whose first device is
/// `key(seed)`.
pub(crate) fn code_of(seed: u8) -> SigningKey {
    let mut s = [seed; 32];
    s[0] = 0xc0;
    s[1] = 0xde;
    SigningKey::from_seed(s)
}

impl Log {
    /// A community founded by device `key(1)`.
    pub fn new() -> (Log, Who) {
        let k = key(1);
        let g = Entry {
            kind: Kind::COMMUNITY_GENESIS,
            body: Body::CommunityGenesis(CommunityGenesis {
                name: "pack".into(),
                community_kind: CommunityKind::Standard,
                expires_at: None,
                recovery: key(FOUNDER_CODE).public(),
            })
            .encode(),
            ..Entry::default()
        }
        .sign(&k);
        let id = g.id();
        let log = Log {
            entries: vec![g],
            community: id,
            seq: HashMap::new(),
        };
        (log, Who { key: k, id })
    }

    pub fn genesis(&self) -> EntryId {
        self.community
    }

    /// Writes an entry with an explicit timestamp.
    pub fn write_ts(
        &mut self,
        signer: &SigningKey,
        author: IdentityId,
        body: Body,
        parents: &[EntryId],
        ts: u64,
    ) -> EntryId {
        self.write_raw(signer, author, (body.kind(), body.encode()), parents, ts)
    }

    /// The same with any kind and any bytes.
    pub fn write_raw(
        &mut self,
        signer: &SigningKey,
        author: IdentityId,
        (kind, body): (Kind, Vec<u8>),
        parents: &[EntryId],
        ts: u64,
    ) -> EntryId {
        let seq = self.seq.entry(signer.public()).or_insert(0);
        *seq += 1;
        let e = Entry {
            community: self.community,
            log: self.community,
            kind,
            author,
            seq: *seq,
            parents: parents.to_vec(),
            ts,
            body,
            ..Entry::default()
        }
        .sign(signer);
        let id = e.id();
        self.entries.push(e);
        id
    }

    pub fn write(&mut self, who: &Who, body: Body, parents: &[EntryId]) -> EntryId {
        let ts = 1_000 * self.entries.len() as u64;
        self.write_ts(&who.key, who.id, body, parents, ts)
    }

    /// A new identity whose first device is `key(seed)`.
    pub fn identity(&mut self, seed: u8, parents: &[EntryId]) -> Who {
        self.identity_with(seed, None, parents)
    }

    pub fn identity_with(
        &mut self,
        seed: u8,
        agent_of: Option<IdentityId>,
        parents: &[EntryId],
    ) -> Who {
        let k = key(seed);
        let id = self.write_ts(
            &k,
            Hash::ZERO,
            Body::IdentityGenesis(match agent_of {
                Some(of) => IdentityGenesis::Agent { of },
                None => IdentityGenesis::Person {
                    recovery: code_of(seed).public(),
                },
            }),
            parents,
            0,
        );
        Who { key: k, id }
    }

    pub fn add(&mut self, by: &Who, who: &Who, parents: &[EntryId]) -> EntryId {
        self.write(by, Body::MemberAdd(MemberAdd { identity: who.id }), parents)
    }

    pub fn role(&mut self, by: &Who, who: &Who, role: Role, parents: &[EntryId]) -> EntryId {
        self.write(
            by,
            Body::RoleSet(RoleSet {
                target: who.id,
                role,
            }),
            parents,
        )
    }

    pub fn ban(&mut self, by: &Who, who: &Who, parents: &[EntryId]) -> EntryId {
        self.write(
            by,
            Body::Ban(Ban {
                target: who.id,
                reason: None,
            }),
            parents,
        )
    }

    pub fn unban(&mut self, by: &Who, who: &Who, parents: &[EntryId]) -> EntryId {
        self.write(by, Body::Unban(Unban { target: who.id }), parents)
    }

    pub fn remove(&mut self, by: &Who, who: &Who, parents: &[EntryId]) -> EntryId {
        self.write(
            by,
            Body::MemberRemove(MemberRemove { target: who.id }),
            parents,
        )
    }

    pub fn channel(&mut self, by: &Who, name: &str, parents: &[EntryId]) -> EntryId {
        self.write(
            by,
            Body::ChannelCreate(ChannelCreate {
                name: name.into(),
                topic: String::new(),
            }),
            parents,
        )
    }

    pub fn rename(
        &mut self,
        by: &Who,
        channel: EntryId,
        name: &str,
        parents: &[EntryId],
    ) -> EntryId {
        self.write(
            by,
            Body::ChannelSet(ChannelSet {
                channel,
                name: Some(name.into()),
                topic: None,
            }),
            parents,
        )
    }

    pub fn view(&self) -> MembershipView {
        MembershipView::build(self.entries.clone()).expect("view builds")
    }
}

/// Owner plus two admins (alice, bob) and a member (carol), all set up in a
/// straight line. Returns the log, the people, and the head after setup.
pub(crate) fn community() -> (Log, Who, Who, Who, Who, EntryId) {
    let (mut log, owner) = Log::new();
    let g = log.genesis();
    let alice = log.identity(10, &[g]);
    let bob = log.identity(20, &[alice.id]);
    let carol = log.identity(30, &[bob.id]);
    let a1 = log.add(&owner, &alice, &[carol.id]);
    let a2 = log.add(&owner, &bob, &[a1]);
    let a3 = log.add(&owner, &carol, &[a2]);
    let r1 = log.role(&owner, &alice, Role::Admin, &[a3]);
    let r2 = log.role(&owner, &bob, Role::Admin, &[r1]);
    (log, owner, alice, bob, carol, r2)
}

fn invalid(v: Option<Verdict>) -> Reason {
    match v {
        Some(Verdict::Invalid(r)) => r,
        other => panic!("expected invalid, got {other:?}"),
    }
}

#[test]
fn owner_exists_from_genesis() {
    let (log, owner) = Log::new();
    let view = log.view();
    assert_eq!(view.owner(), owner.id);
    assert_eq!(view.state().role(&owner.id), Some(Role::Owner));
    assert_eq!(view.verdict(&log.genesis()), Some(Verdict::Valid));
}

#[test]
fn setup_gives_expected_roles() {
    let (log, owner, alice, bob, carol, head) = community();
    let st = log.view().state_at(&[head]);
    assert_eq!(st.role(&owner.id), Some(Role::Owner));
    assert_eq!(st.role(&alice.id), Some(Role::Admin));
    assert_eq!(st.role(&bob.id), Some(Role::Admin));
    assert_eq!(st.role(&carol.id), Some(Role::Member));
}

#[test]
fn member_cannot_add_members() {
    let (mut log, _owner, _alice, _bob, carol, head) = community();
    let dave = log.identity(40, &[head]);
    let e = log.add(&carol, &dave, &[dave.id]);
    assert_eq!(invalid(log.view().verdict(&e)), Reason::InsufficientRank);
}

#[test]
fn rank_rules_for_role_set() {
    let (mut log, _owner, alice, _bob, carol, head) = community();
    let to_owner = log.role(&alice, &carol, Role::Owner, &[head]);
    let on_owner = log.write(
        &alice,
        Body::RoleSet(RoleSet {
            target: log.community,
            role: Role::Member,
        }),
        &[head],
    );
    let by_member = log.role(&carol, &alice, Role::Member, &[head]);
    let view = log.view();
    assert_eq!(invalid(view.verdict(&to_owner)), Reason::CannotGrantOwner);
    assert_eq!(invalid(view.verdict(&on_owner)), Reason::OwnerImmune);
    assert_eq!(invalid(view.verdict(&by_member)), Reason::InsufficientRank);
}

#[test]
fn owner_cannot_be_banned() {
    let (mut log, owner, alice, _bob, _carol, head) = community();
    let e = log.ban(&alice, &owner, &[head]);
    assert_eq!(invalid(log.view().verdict(&e)), Reason::OwnerImmune);
}

#[test]
fn banned_member_cannot_act_and_unban_allows_re_add() {
    let (mut log, owner, alice, _bob, carol, head) = community();
    let b = log.ban(&alice, &carol, &[head]);
    let dave = log.identity(40, &[b]);
    let late = log.add(&carol, &dave, &[dave.id]);
    let u = log.unban(&owner, &carol, &[late]);
    let back = log.add(&owner, &carol, &[u]);
    let view = log.view();
    assert_eq!(view.verdict(&b), Some(Verdict::Valid));
    assert_eq!(invalid(view.verdict(&late)), Reason::AuthorNotMember);
    assert!(view.state_at(&[b]).is_banned(&carol.id));
    assert!(!view.state_at(&[u]).is_member(&carol.id));
    assert!(!view.state_at(&[u]).is_banned(&carol.id));
    assert_eq!(view.state_at(&[back]).role(&carol.id), Some(Role::Member));
}

#[test]
fn strong_removal_invalidates_concurrent_authority() {
    // Owner demotes alice; alice, not having seen it, bans carol.
    let (mut log, owner, alice, _bob, carol, head) = community();
    let demote = log.role(&owner, &alice, Role::Member, &[head]);
    let ban = log.ban(&alice, &carol, &[head]);
    let view = log.view();
    assert_eq!(view.verdict(&demote), Some(Verdict::Valid));
    assert_eq!(
        invalid(view.verdict(&ban)),
        Reason::ConcurrentRemoval(demote)
    );
    assert!(view.state().is_member(&carol.id));
}

#[test]
fn backdated_with_forged_timestamp_is_still_invalid() {
    let (mut log, owner, alice, _bob, carol, head) = community();
    let demote = log.role(&owner, &alice, Role::Member, &[head]);
    // A forged ts of 1 ms after the epoch: "older" than everything.
    let ban = log.write_ts(
        &alice.key,
        alice.id,
        Body::Ban(Ban {
            target: carol.id,
            reason: None,
        }),
        &[head],
        1,
    );
    let view = log.view();
    assert_eq!(
        invalid(view.verdict(&ban)),
        Reason::ConcurrentRemoval(demote)
    );
}

#[test]
fn action_seen_by_remover_stays_valid() {
    // Alice bans carol, then the owner demotes alice having seen the ban:
    // the ban happened before, so it stands.
    let (mut log, owner, alice, _bob, carol, head) = community();
    let ban = log.ban(&alice, &carol, &[head]);
    let demote = log.role(&owner, &alice, Role::Member, &[ban]);
    let view = log.view();
    assert_eq!(view.verdict(&ban), Some(Verdict::Valid));
    assert_eq!(view.verdict(&demote), Some(Verdict::Valid));
    assert!(view.state().is_banned(&carol.id));
}

#[test]
fn removed_admin_acting_after_removal_lacks_rank() {
    let (mut log, owner, alice, _bob, carol, head) = community();
    let demote = log.role(&owner, &alice, Role::Member, &[head]);
    let ban = log.ban(&alice, &carol, &[demote]);
    assert_eq!(invalid(log.view().verdict(&ban)), Reason::InsufficientRank);
}

#[test]
fn mutual_ban_at_equal_rank_is_contested_and_pending() {
    let (mut log, owner, alice, bob, carol, head) = community();
    let ab = log.ban(&alice, &bob, &[head]);
    let ba = log.ban(&bob, &alice, &[head]);
    // Alice also bans carol concurrently with bob's ban of her.
    let ac = log.ban(&alice, &carol, &[head]);
    let view = log.view();
    assert_eq!(view.verdict(&ab), Some(Verdict::Contested));
    assert_eq!(view.verdict(&ba), Some(Verdict::Contested));
    assert_eq!(invalid(view.verdict(&ac)), Reason::ConcurrentRemoval(ba));
    let st = view.state();
    // Both lose admin, neither is banned, carol is untouched.
    assert_eq!(st.role(&alice.id), Some(Role::Member));
    assert_eq!(st.role(&bob.id), Some(Role::Member));
    assert!(st.is_member(&carol.id));
    let pending: Vec<_> = st.pending.iter().map(|p| (p.by, p.target)).collect();
    assert_eq!(pending.len(), 2);
    assert!(pending.contains(&(alice.id, bob.id)));
    assert!(pending.contains(&(bob.id, alice.id)));
    assert_eq!(st.role(&owner.id), Some(Role::Owner));
}

#[test]
fn owner_resolves_pending_bans() {
    let (mut log, owner, alice, bob, _carol, head) = community();
    let ab = log.ban(&alice, &bob, &[head]);
    let ba = log.ban(&bob, &alice, &[head]);
    // Owner upholds alice's ban of bob and dismisses bob's ban of alice,
    // then restores alice as admin.
    let uphold = log.ban(&owner, &bob, &[ab, ba]);
    let dismiss = log.unban(&owner, &alice, &[uphold]);
    let restore = log.role(&owner, &alice, Role::Admin, &[dismiss]);
    let view = log.view();
    for e in [uphold, dismiss, restore] {
        assert_eq!(view.verdict(&e), Some(Verdict::Valid), "{e:?}");
    }
    let st = view.state();
    assert!(st.is_banned(&bob.id));
    assert_eq!(st.role(&alice.id), Some(Role::Admin));
    assert!(st.pending.is_empty());
    // Mid-way, after the uphold only alice's case is still pending.
    let mid = view.state_at(&[uphold]);
    assert_eq!(mid.pending.len(), 1);
    assert_eq!(mid.pending[0].target, alice.id);
}

#[test]
fn only_owner_may_touch_a_pending_target() {
    let (mut log, owner, alice, bob, carol, head) = community();
    let ab = log.ban(&alice, &bob, &[head]);
    let ba = log.ban(&bob, &alice, &[head]);
    // A third admin, dave, tries to resolve it himself.
    let dave = log.identity(40, &[ab, ba]);
    let d1 = log.add(&owner, &dave, &[dave.id]);
    let d2 = log.role(&owner, &dave, Role::Admin, &[d1]);
    let meddle = log.ban(&dave, &bob, &[d2]);
    let fine = log.ban(&dave, &carol, &[d2]);
    let view = log.view();
    assert_eq!(invalid(view.verdict(&meddle)), Reason::PendingOwnerReview);
    assert_eq!(view.verdict(&fine), Some(Verdict::Valid));
}

#[test]
fn higher_rank_beats_concurrent_lower_rank() {
    // Owner promotes carol to mod while alice (admin) concurrently bans her.
    let (mut log, owner, alice, _bob, carol, head) = community();
    let promote = log.role(&owner, &carol, Role::Mod, &[head]);
    let ban = log.ban(&alice, &carol, &[head]);
    let view = log.view();
    assert_eq!(view.verdict(&promote), Some(Verdict::Valid));
    assert_eq!(invalid(view.verdict(&ban)), Reason::Outranked(promote));
    assert_eq!(view.state().role(&carol.id), Some(Role::Mod));
}

#[test]
fn owner_decision_beats_admins_mutual_ban() {
    // Alice and bob ban each other, but the owner concurrently demotes
    // alice. The owner's demotion knocks out alice's ban (strong removal by
    // a higher rank), and it also outranks bob's ban of alice (both write
    // alice's register, and the owner chose "demote", not "ban"). So: no
    // mutual removal, nothing pending, alice is a plain member, bob keeps
    // admin.
    let (mut log, owner, alice, bob, _carol, head) = community();
    let ab = log.ban(&alice, &bob, &[head]);
    let ba = log.ban(&bob, &alice, &[head]);
    let demote = log.role(&owner, &alice, Role::Member, &[head]);
    let view = log.view();
    assert_eq!(
        invalid(view.verdict(&ab)),
        Reason::ConcurrentRemoval(demote)
    );
    assert_eq!(invalid(view.verdict(&ba)), Reason::Outranked(demote));
    let st = view.state();
    assert_eq!(st.role(&alice.id), Some(Role::Member));
    assert_eq!(st.role(&bob.id), Some(Role::Admin));
    assert!(st.pending.is_empty());
}

#[test]
fn owner_ban_during_mutual_ban_settles_it() {
    // Same, but the owner bans bob concurrently: bob's ban of alice dies by
    // strong removal, alice's ban of bob agrees with the owner (same value,
    // no conflict) and stands.
    let (mut log, owner, alice, bob, _carol, head) = community();
    let ab = log.ban(&alice, &bob, &[head]);
    let ba = log.ban(&bob, &alice, &[head]);
    let ob = log.ban(&owner, &bob, &[head]);
    let view = log.view();
    assert_eq!(view.verdict(&ob), Some(Verdict::Valid));
    assert_eq!(view.verdict(&ab), Some(Verdict::Valid));
    // Both effective bans of bob attack it; the reason names the one with
    // the lower entry ID, so it does not depend on evaluation order.
    assert_eq!(
        invalid(view.verdict(&ba)),
        Reason::ConcurrentRemoval(ob.min(ab))
    );
    let st = view.state();
    assert!(st.is_banned(&bob.id));
    assert_eq!(st.role(&alice.id), Some(Role::Admin));
    assert!(st.pending.is_empty());
}

#[test]
fn equal_rank_concurrent_writes_pick_most_restrictive() {
    let (mut log, _owner, alice, bob, carol, head) = community();
    let promote = log.role(&alice, &carol, Role::Mod, &[head]);
    let ban = log.ban(&bob, &carol, &[head]);
    let view = log.view();
    assert_eq!(view.verdict(&promote), Some(Verdict::Valid));
    assert_eq!(view.verdict(&ban), Some(Verdict::Valid));
    assert!(view.state().is_banned(&carol.id));
}

#[test]
fn removal_chain_at_equal_rank() {
    // Alice bans bob; bob concurrently demotes dave (a mod). Bob's action
    // is void, alice's stands.
    let (mut log, owner, alice, bob, _carol, head) = community();
    let dave = log.identity(40, &[head]);
    let d1 = log.add(&owner, &dave, &[dave.id]);
    let d2 = log.role(&owner, &dave, Role::Mod, &[d1]);
    let ab = log.ban(&alice, &bob, &[d2]);
    let bd = log.role(&bob, &dave, Role::Member, &[d2]);
    let view = log.view();
    assert_eq!(view.verdict(&ab), Some(Verdict::Valid));
    assert_eq!(invalid(view.verdict(&bd)), Reason::ConcurrentRemoval(ab));
    assert_eq!(view.state().role(&dave.id), Some(Role::Mod));
}

#[test]
fn transitive_invalidation() {
    // Alice promotes dave to admin concurrently with her own demotion. The
    // promotion is void, so dave's later ban (which relied on it) is too.
    let (mut log, owner, alice, _bob, carol, head) = community();
    let dave = log.identity(40, &[head]);
    let d1 = log.add(&owner, &dave, &[dave.id]);
    let demote = log.role(&owner, &alice, Role::Member, &[d1]);
    let promote = log.role(&alice, &dave, Role::Admin, &[d1]);
    let dave_ban = log.ban(&dave, &carol, &[promote]);
    let view = log.view();
    assert_eq!(
        invalid(view.verdict(&promote)),
        Reason::ConcurrentRemoval(demote)
    );
    assert_eq!(invalid(view.verdict(&dave_ban)), Reason::InsufficientRank);
    assert!(view.state().is_member(&carol.id));
}

#[test]
fn late_owner_action_revives_knocked_out_entries() {
    // Validity is not monotone: alice demotes bob, knocking out bob's
    // concurrent ban of carol. Then the owner's demotion of alice, made
    // concurrently with alice's action, arrives: alice's demotion of bob
    // dies, and bob's ban comes back.
    let (mut log, owner, alice, bob, carol, head) = community();
    let alice_demotes_bob = log.role(&alice, &bob, Role::Member, &[head]);
    let bob_bans_carol = log.ban(&bob, &carol, &[head]);
    let before = log.view();
    assert_eq!(
        invalid(before.verdict(&bob_bans_carol)),
        Reason::ConcurrentRemoval(alice_demotes_bob)
    );
    let owner_demotes_alice = log.role(&owner, &alice, Role::Member, &[head]);
    let after = log.view();
    assert_eq!(
        invalid(after.verdict(&alice_demotes_bob)),
        Reason::ConcurrentRemoval(owner_demotes_alice)
    );
    assert_eq!(after.verdict(&bob_bans_carol), Some(Verdict::Valid));
    assert!(after.state().is_banned(&carol.id));
}

#[test]
fn channel_rename_converges_lww() {
    let (mut log, _owner, alice, bob, _carol, head) = community();
    let ch = log.channel(&alice, "general", &[head]);
    let r1 = log.rename(&alice, ch, "lobby", &[ch]);
    let r2 = log.rename(&bob, ch, "hall", &[ch]);
    let view = log.view();
    let winner = if r1 > r2 { "lobby" } else { "hall" };
    assert_eq!(view.state().channels[&ch].name, winner);
    // A causally later rename wins whatever its ID.
    let r3 = log.rename(&bob, ch, "den", &[r1, r2]);
    assert_eq!(log.view().state_at(&[r3]).channels[&ch].name, "den");
    // Topic is a separate register, untouched by renames.
    assert_eq!(log.view().state().channels[&ch].topic, "");
}

#[test]
fn removed_admins_rename_is_void() {
    let (mut log, owner, alice, _bob, _carol, head) = community();
    let ch = log.channel(&owner, "general", &[head]);
    let demote = log.role(&owner, &alice, Role::Member, &[ch]);
    let rename = log.rename(&alice, ch, "mine", &[ch]);
    let view = log.view();
    assert_eq!(
        invalid(view.verdict(&rename)),
        Reason::ConcurrentRemoval(demote)
    );
    assert_eq!(view.state().channels[&ch].name, "general");
}

#[test]
fn revoked_device_cannot_sign_authority() {
    let (mut log, _owner, alice, _bob, carol, head) = community();
    let laptop = key(11);
    let add = log.write(
        &alice,
        Body::DeviceAdd(DeviceChange {
            device: laptop.public(),
        }),
        &[head],
    );
    let revoke = log.write_ts(
        &laptop,
        alice.id,
        Body::DeviceRemove(DeviceChange {
            device: alice.key.public(),
        }),
        &[add],
        5,
    );
    // The revoked phone signs a ban after the revocation...
    let after = log.ban(&alice, &carol, &[revoke]);
    // ...and another one backdated to before it.
    let backdated = log.ban(&alice, &carol, &[add]);
    let view = log.view();
    assert_eq!(view.verdict(&revoke), Some(Verdict::Valid));
    assert_eq!(invalid(view.verdict(&after)), Reason::DeviceNotValid);
    assert_eq!(
        invalid(view.verdict(&backdated)),
        Reason::DeviceRevokedConcurrently
    );
}

#[test]
fn agent_cert_needs_agent_of_link() {
    let (mut log, owner, alice, _bob, carol, head) = community();
    let bot = log.identity_with(50, Some(carol.id), &[head]);
    let human = log.identity(60, &[bot.id]);
    let cert = |agent: IdentityId| {
        Body::AgentCert(AgentCert {
            agent,
            provider: "local".into(),
            memory: false,
            requested: AgentCaps::all(),
            ask: Scope::default(),
            command: Scope::default(),
            expires_at: None,
        })
    };
    let good = log.write(&carol, cert(bot.id), &[human.id]);
    let not_owner = log.write(&alice, cert(bot.id), &[human.id]);
    let not_agent = log.write(&carol, cert(human.id), &[human.id]);
    let added = log.add(&owner, &bot, &[good]);
    let promote = log.role(&owner, &bot, Role::Mod, &[added]);
    let view = log.view();
    assert_eq!(view.verdict(&good), Some(Verdict::Valid));
    assert_eq!(invalid(view.verdict(&not_owner)), Reason::NotAgentOwner);
    assert_eq!(invalid(view.verdict(&not_agent)), Reason::NotAgentOwner);
    assert_eq!(invalid(view.verdict(&promote)), Reason::AgentRole);
    assert_eq!(view.state().agents[&bot.id].owner, carol.id);
}

#[test]
fn concurrent_agent_caps_intersect() {
    let (mut log, _owner, alice, bob, carol, head) = community();
    let bot = log.identity_with(50, Some(carol.id), &[head]);
    let cap = |can_dm, rate| {
        Body::AgentCap(AgentCap {
            agent: bot.id,
            caps: AgentCaps {
                can_dm,
                rate_limit_per_min: rate,
                ..AgentCaps::all()
            },
        })
    };
    log.write(&alice, cap(true, 5), &[bot.id]);
    log.write(&bob, cap(false, 50), &[bot.id]);
    let caps = log.view().state().agent_caps[&bot.id].clone();
    assert!(!caps.can_dm);
    assert_eq!(caps.rate_limit_per_min, 5);
}

#[test]
fn a_forged_entry_ties_nobody_into_a_cycle() {
    // Alice and Bob each write something. Carol wants both void. She can't
    // attack either, but each of her two demotions is concurrent with one
    // and builds on the other, so that everybody would wait for everybody.
    for forged_role in [false, true] {
        let (mut log, owner, alice, bob, carol, head) = community();
        let a = log.channel(&alice, "a", &[head]);
        let b = log.channel(&bob, "b", &[head]);
        // Signed with Carol's key in the owner's name.
        let as_owner = Who {
            key: key(30),
            id: owner.id,
        };
        let (by, at) = if forged_role {
            let f = log.role(&as_owner, &carol, Role::Admin, &[head]);
            (&carol, vec![f])
        } else {
            (&as_owner, vec![])
        };
        let x = log.role(by, &alice, Role::Member, &[&at[..], &[b]].concat());
        let y = log.role(by, &bob, Role::Member, &[&at[..], &[a]].concat());
        let view = log.view();
        for e in [a, b] {
            assert_eq!(view.verdict(&e), Some(Verdict::Valid), "{forged_role}");
        }
        for e in [x, y] {
            assert_ne!(invalid(view.verdict(&e)), Reason::AuthorityCycle);
        }
    }
}

#[test]
fn authority_cycle_rejects_everyone_in_it() {
    // Two admins each promote a helper, and each helper (relying on the
    // promotion) demotes the *other* admin, all concurrently. Each
    // promotion is knocked out by a demotion that depends on the other
    // promotion: a cycle that is not a plain mutual removal.
    let (mut log, owner, alice, bob, _carol, head) = community();
    let x = log.identity(40, &[head]);
    let y = log.identity(41, &[x.id]);
    let ax = log.add(&owner, &x, &[y.id]);
    let ay = log.add(&owner, &y, &[ax]);
    let px = log.role(&alice, &x, Role::Admin, &[ay]);
    let py = log.role(&bob, &y, Role::Admin, &[ay]);
    let x_demotes_bob = log.role(&x, &bob, Role::Member, &[px]);
    let y_demotes_alice = log.role(&y, &alice, Role::Member, &[py]);
    // Nobody put the helpers out, so the promotions fall, and with them what
    // rests on them.
    let view = log.view();
    for e in [px, py] {
        assert_eq!(invalid(view.verdict(&e)), Reason::AuthorityCycle, "{e:?}");
    }
    for e in [x_demotes_bob, y_demotes_alice] {
        assert_eq!(invalid(view.verdict(&e)), Reason::InsufficientRank, "{e:?}");
    }
    let st = view.state();
    assert_eq!(st.role(&alice.id), Some(Role::Admin));
    assert_eq!(st.role(&bob.id), Some(Role::Admin));
}

#[test]
fn view_rejects_malformed_logs() {
    assert_eq!(
        MembershipView::build(Vec::new()).err(),
        Some(ViewError::Empty)
    );
    let (mut log, owner) = Log::new();
    let alice = log.identity(10, &[log.genesis()]);
    // Children before parents.
    let mut reversed = log.entries.clone();
    reversed.reverse();
    assert_eq!(
        MembershipView::build(reversed).err(),
        Some(ViewError::NotGenesis)
    );
    // An entry claiming another community.
    let foreign = Entry {
        community: Hash([9; 32]),
        log: Hash([9; 32]),
        kind: Kind::IDENTITY_GENESIS,
        parents: vec![log.genesis()],
        body: Body::IdentityGenesis(IdentityGenesis::Server).encode(),
        ..Entry::default()
    }
    .sign(&key(9));
    let mut mixed = log.entries.clone();
    mixed.push(foreign);
    assert!(matches!(
        MembershipView::build(mixed),
        Err(ViewError::WrongLog(_))
    ));
    // A parent that is not there.
    let orphan = log.add(&owner, &alice, &[Hash([3; 32])]);
    assert_eq!(
        MembershipView::build(log.entries.clone()).err(),
        Some(ViewError::MissingParents(orphan))
    );
}

#[test]
fn content_check_basics() {
    let (mut log, owner, _alice, _bob, carol, head) = community();
    let ch = log.channel(&owner, "general", &[head]);
    let stranger = log.identity(70, &[ch]);
    let view = log.view();
    let ok = view.check_content(&carol.id, &carol.key.public(), &[ch], &ch);
    assert_eq!(ok.verdict, ContentVerdict::Valid);
    assert_eq!(ok.role, Some(Role::Member));
    let before_channel = view.check_content(&carol.id, &carol.key.public(), &[head], &ch);
    assert_eq!(
        before_channel.verdict,
        ContentVerdict::Invalid(ContentReason::UnknownChannel)
    );
    let outsider = view.check_content(&stranger.id, &stranger.key.public(), &[stranger.id], &ch);
    assert_eq!(
        outsider.verdict,
        ContentVerdict::Invalid(ContentReason::NotAMember)
    );
    let wrong_key = view.check_content(&carol.id, &key(99).public(), &[ch], &ch);
    assert_eq!(
        wrong_key.verdict,
        ContentVerdict::Invalid(ContentReason::DeviceNotValid)
    );
    let missing = view.check_content(&carol.id, &carol.key.public(), &[Hash([5; 32])], &ch);
    assert_eq!(
        missing.verdict,
        ContentVerdict::Invalid(ContentReason::MissingAuthHeads)
    );
}

#[test]
fn content_concurrent_with_ban_is_flagged() {
    let (mut log, owner, alice, _bob, carol, head) = community();
    let ch = log.channel(&owner, "general", &[head]);
    // Two branches: alice bans carol; meanwhile carol sees a new channel.
    let ban = log.ban(&alice, &carol, &[ch]);
    let other = log.channel(&owner, "random", &[ch]);
    let view = log.view();
    // Carol's message citing the other branch: concurrent with the ban.
    let concurrent = view.check_content(&carol.id, &carol.key.public(), &[other], &ch);
    assert_eq!(
        concurrent.verdict,
        ContentVerdict::Flagged(ContentFlag::ConcurrentWithRemoval)
    );
    // Citing only what the ban had seen: looks like it came before.
    let earlier = view.check_content(&carol.id, &carol.key.public(), &[ch], &ch);
    assert_eq!(earlier.verdict, ContentVerdict::Valid);
    // Citing the ban: not a member any more.
    let after = view.check_content(&carol.id, &carol.key.public(), &[ban], &ch);
    assert_eq!(
        after.verdict,
        ContentVerdict::Invalid(ContentReason::NotAMember)
    );
}
