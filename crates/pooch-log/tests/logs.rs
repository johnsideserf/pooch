//! How many logs people may start.

#![allow(clippy::unwrap_used)]

mod common;

use common::*;
use pooch_log::{FEW_ENDS, LogLimits, MOST_ENDS};
use pooch_wire::body::*;
use pooch_wire::{EntryId, IdentityId, SignedEntry};

/// `who` starts threads in `ch` until there is no more room for them.
fn starts(w: &mut World, who: &Person, ch: EntryId, on: EntryId, limits: LogLimits) -> usize {
    let root = w.say(who, ch, "a message", &[], &[on]);
    for n in 0.. {
        let alone = |_: &IdentityId, _: &IdentityId| false;
        let me = who.key.public();
        if !w.store.may_start_a_log(&who.id, &me, limits, alone) {
            return n;
        }
        let title = format!("{n}");
        let open = Body::ThreadOpen(ThreadOpen { root, title });
        let thread = w.post(who, ch, open, &[root], &[on]);
        assert!(w.store.is_unstarted(&thread));
        w.say(who, thread, "a reply", &[], &[on]);
        assert!(!w.store.is_unstarted(&thread));
    }
    unreachable!()
}

/// However many come, each finds something left. Their second devices don't
/// get them more, and neither does a removed one more than once.
#[test]
fn everybody_has_a_share_of_what_is_left() {
    let (mut w, owner, alice, bob, carol, ch) = community();
    let limits = LogLimits {
        used: 170,
        ever: 340,
        ..Default::default()
    };
    let mut all = Vec::new();
    for who in [&alice, &bob, &carol] {
        all.push(starts(&mut w, who, ch, ch, limits));
    }
    assert!(all.is_sorted_by(|a, b| a >= b) && all[0] <= 21, "{all:?}");
    assert!(all[2] >= 13, "{all:?}");
    let phone = alice.device(50);
    let on = w.add_device(&alice, &phone, &[ch]);
    assert_eq!(starts(&mut w, &phone, ch, on, limits), 0);
    let gone = w.remove_device(&alice, &phone, &[on]);
    let old = starts(&mut w, &phone, ch, on, limits);
    assert!((8..=14).contains(&old), "{old}");
    // It is counted by itself: what somebody else does with it isn't hers.
    assert!(
        !w.store
            .may_start_a_log(&alice.id, &alice.key.public(), limits, |_, _| false)
    );
    // A ban makes room for the others, but not without end.
    let me = carol.key.public();
    let may = |w: &World, limits| {
        w.store
            .may_start_a_log(&carol.id, &me, limits, |_, _| false)
    };
    assert!(!may(&w, limits));
    let body = Body::Ban(Ban {
        target: alice.id,
        reason: None,
    });
    w.mem(&owner, body, &[gone]);
    assert!(may(&w, limits));
    assert!(!may(
        &w,
        LogLimits {
            ever: 180,
            ..limits
        }
    ));
}

impl World {
    /// A message by `p` on `parents`, not stored yet.
    fn unsaid(
        &mut self,
        p: &Person,
        log: EntryId,
        parents: &[EntryId],
        on: EntryId,
    ) -> SignedEntry {
        let body = Body::Message(Message {
            text: "hello".into(),
            ..Message::default()
        });
        self.sign(&p.key, p.id, log, &body, parents, &[on], None, None)
    }

    /// `p` writes messages that cite nothing in `log`, as many as are taken,
    /// at most `most`.
    fn ends(
        &mut self,
        p: &Person,
        log: EntryId,
        on: EntryId,
        most: usize,
        limits: LogLimits,
    ) -> usize {
        for n in 0..most {
            let e = self.unsaid(p, log, &[], on);
            if !self.store.may_leave_an_end(&e, limits) {
                return n;
            }
            self.store.insert(e.bytes()).unwrap();
            self.store.check_tally();
        }
        most
    }
}

/// An end counts for whoever wrote it, but for the oldest. What somebody
/// writes on top of everything is never held up, nor is a last word that
/// others write beside later.
#[test]
fn loose_ends_count_for_whoever_leaves_them() {
    let (mut w, _owner, alice, bob, carol, ch) = community();
    let limits = LogLimits::default();
    let word = w.say(&alice, ch, "the last word", &[], &[ch]);
    assert_eq!(w.ends(&bob, ch, ch, 1000, limits), MOST_ENDS);
    // Alice's was there first, so she still has all of hers.
    let other = w.say(&carol, ch, "hi", &[word], &[ch]);
    assert_eq!(w.ends(&alice, ch, ch, 1000, limits), MOST_ENDS);
    // (Now Bob's first is the oldest.) On top of all of them or of one of
    // his own, Bob may write.
    let bobs = |w: &World| {
        let all = w.store.heads(&ch).into_iter();
        let by = |h: &EntryId| w.store.get(h).unwrap().entry().author == bob.id;
        all.filter(by).collect::<Vec<_>>()
    };
    let e = w.unsaid(&bob, ch, &[], ch);
    assert!(
        w.store.may_leave_an_end(&e, limits),
        "one is the oldest now"
    );
    w.store.insert(e.bytes()).unwrap();
    let e = w.unsaid(&bob, ch, &[], ch);
    assert!(!w.store.may_leave_an_end(&e, limits));
    let mine = bobs(&w)[..3].to_vec();
    let e = w.unsaid(&bob, ch, &mine, ch);
    assert!(w.store.may_leave_an_end(&e, limits));
    w.store.insert(e.bytes()).unwrap();
    w.store.check_tally();
    assert!(!w.store.heads(&ch).contains(&mine[0]) && w.store.heads(&ch).contains(&other));
}

/// However many people leave as many ends as they can, the list has an end,
/// and somebody who writes at the same moment as another is never held up.
#[test]
fn many_people_leave_few_loose_ends_together() {
    let (mut w, owner, alice, bob, carol, ch) = community();
    let limits = LogLimits {
        ends: 400,
        ..LogLimits::default()
    };
    w.say(&owner, ch, "first", &[], &[ch]);
    let left = [&alice, &bob, &carol].map(|p| w.ends(p, ch, ch, 1000, limits));
    assert!(left[0] <= FEW_ENDS && left[1] <= FEW_ENDS, "{left:?}");
    let mut on = ch;
    let mut late = Vec::new();
    for n in 0..8 {
        let p = w.identity(60 + n, &[on]);
        on = w.add(&owner, &p, &[p.id]);
        late.push(p);
    }
    for p in &late {
        assert_eq!(w.ends(p, ch, on, 1000, limits), FEW_ENDS);
    }
    assert!(w.store.heads(&ch).len() <= 400 + 11 * FEW_ENDS);
    // A device that was taken away counts by itself, and so do agents.
    let phone = alice.device(50);
    on = w.add_device(&alice, &phone, &[on]);
    assert_eq!(w.ends(&phone, ch, on, 1000, limits), 0);
    on = w.remove_device(&alice, &phone, &[on]);
    assert_eq!(w.ends(&phone, ch, on, 1000, limits), FEW_ENDS);
}
