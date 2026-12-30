//! Junk entries: which ones a server can refuse for good, and what a kind
//! does that this build doesn't know.

use proptest::prelude::*;

use super::props::{Op, op, play, shuffled};
use super::*;

const NEW_KIND: Kind = Kind(1000);

impl Log {
    /// An entry of a kind that this build doesn't know.
    fn unknown(&mut self, who: &Who, kind: Kind, parents: &[EntryId]) -> EntryId {
        let e = Entry {
            community: self.community,
            log: self.community,
            kind,
            author: who.id,
            seq: 10_000 + self.entries.len() as u64,
            parents: parents.to_vec(),
            body: vec![0x80],
            ..Entry::default()
        }
        .sign(&who.key);
        let id = e.id();
        self.entries.push(e);
        id
    }

    fn raise(&mut self, who: &Who, level: u32, parents: &[EntryId]) -> EntryId {
        self.write(who, Body::ProtocolLevel(ProtocolLevel { level }), parents)
    }

    fn passes(&self, id: &EntryId) -> bool {
        let e = self.entries.iter().find(|e| e.id() == *id).unwrap();
        self.view().counted_when_signed(e)
    }
}

/// The cases in which an honest entry doesn't count (yet) where it arrives.
#[test]
fn what_was_right_when_it_was_signed_passes() {
    let (mut log, owner, alice, bob, carol, head) = community();
    // Two admins ban each other.
    let one = log.ban(&alice, &bob, &[head]);
    let two = log.ban(&bob, &alice, &[head]);
    // Bob was offline for weeks and did more: void by then, but not junk.
    let later = log.channel(&bob, "later", &[two]);
    let more = log.rename(&bob, later, "renamed", &[later]);
    // The owner bans Carol while she changes something.
    let out = log.ban(&owner, &carol, &[head]);
    let name = log.write(
        &carol,
        Body::ProfileSet(ProfileSet {
            name: "Carol".into(),
            avatar: None,
        }),
        &[head],
    );
    let view = log.view();
    assert!(!view.is_effective(&later) && !view.is_effective(&more));
    for id in [one, two, later, more, out, name] {
        assert!(log.passes(&id), "{id:?}");
    }
}

#[test]
fn what_its_author_knew_to_be_wrong_doesnt_pass() {
    let (mut log, owner, alice, bob, carol, head) = community();
    let by_member = log.channel(&carol, "junk", &[head]);
    let on_top = log.rename(&owner, by_member, "x", &[by_member]);
    let banned = log.ban(&alice, &carol, &[head]);
    let hello = Body::ProfileSet(ProfileSet {
        name: "still here".into(),
        avatar: None,
    });
    let after = log.write(&carol, hello, &[banned]);
    let forged = log.write_ts(
        &key(77),
        bob.id,
        Body::Unban(Unban { target: carol.id }),
        &[banned],
        1,
    );
    let bad = {
        let e = Entry {
            community: log.community,
            log: log.community,
            kind: Kind::PROFILE_SET,
            author: carol.id,
            seq: 900,
            parents: vec![head],
            body: vec![1; 40],
            ..Entry::default()
        }
        .sign(&carol.key);
        log.entries.push(e.clone());
        e.id()
    };
    for id in [by_member, on_top, after, forged, bad] {
        assert!(!log.passes(&id), "{id:?}");
    }
    assert!(log.passes(&banned));
}

/// A kind from a later version: an optional one is somebody's to write if
/// they are in; a critical one can't count below its level.
#[test]
fn unknown_kinds_pass_only_where_they_could_count() {
    let (mut log, owner, _alice, _bob, carol, head) = community();
    let stranger = log.identity(60, &[head]);
    let optional = log.unknown(&carol, Kind(1001), &[head]);
    let by_stranger = log.unknown(&stranger, Kind(1001), &[stranger.id]);
    let by_member = log.unknown(&carol, NEW_KIND, &[head]);
    let by_owner = log.unknown(&owner, NEW_KIND, &[head]);
    assert!(log.passes(&optional));
    for id in [by_stranger, by_member, by_owner] {
        assert!(!log.passes(&id));
    }
    let up = log.raise(&owner, LEVEL_AFTER, &[head]);
    let now = log.unknown(&carol, NEW_KIND, &[up]);
    assert!(log.passes(&up) && log.passes(&now), "not ours to judge");
    let by_carol = log.raise(&carol, 9, &[head]);
    assert!(!log.passes(&by_carol));
}

const LEVEL_AFTER: u32 = pooch_wire::LEVEL + 1;

#[test]
fn a_server_that_ties_ends_together_finds_something_to_stand_on() {
    let (mut log, _owner, alice, _bob, carol, head) = community();
    let old = log.identity(61, &[log.genesis()]).id;
    let view = log.view();
    let on = view.stands_on(&carol.id, &carol.key.public()).unwrap();
    assert_ne!(on, old, "Carol isn't known there");
    let tie = Body::ProfileSet(ProfileSet {
        name: String::new(),
        avatar: None,
    });
    let without = log.write(&carol, tie.clone(), &[old]);
    let with = log.write(&carol, tie, &[old, on]);
    assert!(!log.passes(&without) && log.passes(&with));
    assert!(view.stands_on(&alice.id, &key(99).public()).is_none());
    let _ = head;
}

fn config() -> ProptestConfig {
    let cases = std::env::var("PROPTEST_CASES")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(48);
    ProptestConfig {
        cases,
        ..ProptestConfig::default()
    }
}

/// A history with kinds that nobody here knows and attempts to raise the
/// level, by anybody, in the middle of everything else.
fn with_unknown(ops: &[Op], extra: &[(usize, usize, bool)]) -> Log {
    let mut log = play(ops);
    let people = [1u8, 10, 20, 30, 40].map(|n| {
        let of = |e: &&SignedEntry| e.entry().device == key(n).public();
        Who {
            key: key(n),
            id: log.entries.iter().find(of).unwrap().author_identity(),
        }
    });
    for &(who, on, level) in extra {
        let parent = log.entries[on % log.entries.len()].id();
        let who = &people[who % people.len()];
        if level {
            log.raise(who, LEVEL_AFTER, &[parent]);
        } else {
            log.unknown(who, NEW_KIND, &[parent]);
        }
    }
    log
}

proptest! {
    #![proptest_config(config())]

    /// The server's answer is the same in whatever order things came in,
    /// and with whatever else it holds. And it is what the app that signed
    /// the entry said itself, so an honest one is never refused.
    #[test]
    fn an_entry_passes_everywhere_or_nowhere(
        ops in proptest::collection::vec(op(), 1..24),
        extra in proptest::collection::vec((0..5usize, any::<usize>(), any::<bool>()), 0..6),
        prio in proptest::collection::vec(any::<u32>(), 1..64),
    ) {
        let log = with_unknown(&ops, &extra);
        let base = log.view();
        let other = MembershipView::build(shuffled(&log.entries, &prio)).expect("builds");
        for e in &log.entries[1..] {
            let f = e.entry();
            let then = base.as_of(&f.parents).expect("all there");
            let passes = base.counted_when_signed(e);
            prop_assert_eq!(passes, other.counted_when_signed(e));
            prop_assert_eq!(passes, then.counted_when_signed(e), "it depends on what came later");
            let checked = f.kind.is_known() && f.kind != Kind::IDENTITY_GENESIS;
            if checked && then.level() <= pooch_wire::LEVEL {
                let body = Body::decode(f.kind, &f.body).expect("well formed");
                let app = then.check_new(&f.author, &f.device, &body).is_ok();
                prop_assert_eq!(passes, app, "{:?}", f.kind);
            }
        }
    }

    /// Old and new apps never disagree in silence. A new kind counts for a
    /// new app where the level had been raised, in the entry's own past
    /// (`pooch_wire::Kind`, rule 2). Whatever part of the history an old app
    /// has: if such an entry is in it, it has stopped. If it hasn't stopped,
    /// there is none.
    #[test]
    fn an_old_app_has_stopped_wherever_a_new_kind_counts(
        ops in proptest::collection::vec(op(), 1..20),
        extra in proptest::collection::vec((0..5usize, any::<usize>(), any::<bool>()), 1..10),
        prio in proptest::collection::vec(any::<u32>(), 1..64),
    ) {
        let log = with_unknown(&ops, &extra);
        let all = shuffled(&log.entries, &prio);
        for n in 1..=all.len() {
            let view = MembershipView::build(all[..n].to_vec()).expect("builds");
            prop_assert_eq!(view.level(), view.state().level);
            let counts = all[..n].iter().any(|e| {
                e.entry().kind == NEW_KIND
                    && view.state_at(&e.entry().parents).level >= LEVEL_AFTER
            });
            prop_assert!(!counts || view.level() > pooch_wire::LEVEL);
            // Only the owner stops anybody.
            let raised = all[..n].iter().any(|e| {
                e.entry().kind == Kind::PROTOCOL_LEVEL && e.author_identity() == view.owner()
            });
            prop_assert!(raised || view.level() == pooch_wire::FIRST_LEVEL);
        }
    }
}
