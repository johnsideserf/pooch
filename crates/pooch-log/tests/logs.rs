//! How many logs people may start.

#![allow(clippy::unwrap_used)]

mod common;

use common::*;
use pooch_log::LogLimits;
use pooch_wire::body::*;
use pooch_wire::{EntryId, IdentityId};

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
