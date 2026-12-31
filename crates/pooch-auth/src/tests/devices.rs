//! Spike 15: removing a device, next to roles and bans. Alice is an admin
//! with a laptop, a phone and a tablet. The laws are checked on random
//! histories in which any of her devices may lie about what it had seen.

use pooch_wire::dag::BitSet;
use pooch_wire::label::Label;
use proptest::prelude::*;

use super::props::shuffled;
use super::*;

/// Alice's devices are `key(10)`, then `key(100)` and up.
const FIRST: [u8; 3] = [10, 100, 101];
const DEVICES: u8 = 6;

fn device(id: IdentityId, n: u8) -> Who {
    let seed = if n == 0 { 10 } else { 99 + n };
    Who { key: key(seed), id }
}

fn change(who: &Who) -> DeviceChange {
    DeviceChange {
        device: who.key.public(),
    }
}

/// [`community`], with a phone and a tablet for alice.
fn three_devices() -> (Log, Vec<Who>, [Who; 3], EntryId) {
    let (mut log, owner, alice, bob, carol, mut head) = community();
    for n in 1..FIRST.len() as u8 {
        let new = Body::DeviceAdd(change(&device(alice.id, n)));
        head = log.write(&alice, new, &[head]);
    }
    let mine = [0, 1, 2].map(|n| device(alice.id, n));
    (log, vec![owner, bob, carol], mine, head)
}

fn everything(view: &MembershipView) -> BitSet {
    view.graph().closure_of_ids(&view.heads())
}

fn is_device(view: &MembershipView, who: &Who, set: &BitSet) -> bool {
    view.identities()
        .device_valid_in(view.graph(), &who.id, &who.key.public(), set)
}

/// What a device that ends up out had done: what the remover had seen
/// stays, the rest is void, roles and bans included.
#[test]
fn what_a_removed_device_did_counts_only_if_the_remover_had_seen_it() {
    let (mut log, people, [laptop, phone, _], start) = three_devices();
    let (owner, bob, carol) = (&people[0], &people[1], &people[2]);
    let seen = log.channel(&phone, "seen", &[start]);
    let helper = device(phone.id, 5);
    let added = log.write(&phone, Body::DeviceAdd(change(&helper)), &[seen]);
    let gone = log.write(&laptop, Body::DeviceRemove(change(&phone)), &[added]);
    // As if it hadn't heard.
    let ban = log.ban(&phone, carol, &[added]);
    let role = log.role(&phone, carol, Role::Admin, &[added]);
    // The device it had added before is still one, and may act.
    let by_helper = log.channel(&helper, "helper", &[gone]);
    let view = log.view();
    for id in [seen, added, gone, by_helper] {
        assert_eq!(view.verdict(&id), Some(Verdict::Valid));
    }
    for id in [ban, role] {
        assert_eq!(
            invalid(view.verdict(&id)),
            Reason::DeviceRevokedConcurrently
        );
    }
    let state = view.state();
    assert_eq!(state.role(&carol.id), Some(Role::Member));
    // Alice herself is as before.
    assert_eq!(state.role(&laptop.id), Some(Role::Admin));
    assert!(state.is_member(&bob.id) && state.is_member(&owner.id));
}

/// Removing each other costs both devices what they did meanwhile.
#[test]
fn after_a_mutual_removal_neither_devices_later_admin_actions_count() {
    let (mut log, people, [laptop, phone, tablet], start) = three_devices();
    let carol = &people[2];
    let gone = log.write(&laptop, Body::DeviceRemove(change(&phone)), &[start]);
    let ban = log.ban(&laptop, carol, &[gone]);
    assert!(log.view().state().is_banned(&carol.id));
    log.write(&phone, Body::DeviceRemove(change(&laptop)), &[start]);
    let view = log.view();
    assert_eq!(
        invalid(view.verdict(&ban)),
        Reason::DeviceRevokedConcurrently
    );
    assert!(view.state().is_member(&carol.id));
    assert!(is_device(&view, &tablet, &everything(&view)));
}

/// A circle that runs through roles and bans as well: device entries never
/// wait for those, so there is none.
#[test]
fn bans_and_roles_cant_be_tied_into_a_device_removal() {
    let (mut log, people, [laptop, phone, _], start) = three_devices();
    let (owner, bob) = (&people[0], &people[1]);
    let gone = log.write(&laptop, Body::DeviceRemove(change(&phone)), &[start]);
    // Bob bans alice while her phone bans him, and all of it is tied to a
    // device the phone adds and has remove the laptop.
    let helper = device(phone.id, 5);
    let q = log.write(&phone, Body::DeviceAdd(change(&helper)), &[start]);
    let by_phone = log.ban(&helper, bob, &[q]);
    let by_bob = log.ban(bob, &laptop, &[by_phone, gone]);
    let back = log.write(&helper, Body::DeviceRemove(change(&laptop)), &[by_phone]);
    let owners = log.ban(owner, &laptop, &[start]);
    let view = log.view();
    let set = everything(&view);
    for d in [&laptop, &phone, &helper] {
        assert!(!is_device(&view, d, &set));
    }
    assert_eq!(view.verdict(&gone), Some(Verdict::Contested));
    assert_eq!(view.verdict(&back), Some(Verdict::Valid));
    assert_eq!(invalid(view.verdict(&by_phone)), Reason::DeviceNotValid);
    assert!(view.is_effective(&by_bob) && view.is_effective(&owners));
    assert!(view.state().is_banned(&laptop.id));
}

#[derive(Clone, Debug)]
enum Op {
    /// Replica `r`: alice's device `by` adds device `n`.
    Add { r: usize, by: u8, n: u8 },
    /// Replica `r`: alice's device `by` removes device `n`.
    Remove { r: usize, by: u8, n: u8 },
    /// A liar: device `by` adds or removes `n`, claiming to have seen just
    /// what these two earlier entries build on. Replica `r` hears of it.
    Lie {
        r: usize,
        by: u8,
        n: u8,
        add: bool,
        seen: (prop::sample::Index, prop::sample::Index),
    },
    /// Replica `r`: device `by` does an admin's work.
    Admin { r: usize, by: u8, what: u8 },
    /// Replica `r`: somebody else does something about alice.
    Other { r: usize, who: usize, what: u8 },
    /// Replica `r` learns everything replica `s` has.
    Merge { r: usize, s: usize },
}

fn op() -> impl Strategy<Value = Op> {
    let d = || 0..DEVICES;
    let seen = || any::<(prop::sample::Index, prop::sample::Index)>();
    prop_oneof![
        3 => (0..3usize, d(), d()).prop_map(|(r, by, n)| Op::Add { r, by, n }),
        1 => (0..3usize, d(), d()).prop_map(|(r, by, n)| Op::Remove { r, by, n }),
        6 => (0..3usize, d(), d(), any::<bool>(), seen())
            .prop_map(|(r, by, n, add, seen)| Op::Lie { r, by, n, add, seen }),
        1 => (0..3usize, d(), 0..3u8).prop_map(|(r, by, what)| Op::Admin { r, by, what }),
        1 => (0..3usize, 0..3usize, 0..4u8)
            .prop_map(|(r, who, what)| Op::Other { r, who, what }),
        2 => (0..3usize, 0..3usize).prop_map(|(r, s)| Op::Merge { r, s }),
    ]
}

fn ops() -> impl Strategy<Value = Vec<Op>> {
    proptest::collection::vec(op(), 1..28)
}

fn union(a: &[EntryId], b: &[EntryId]) -> Vec<EntryId> {
    let mut v = [a, b].concat();
    v.sort();
    v.dedup();
    v
}

fn play(ops: &[Op]) -> (Log, IdentityId) {
    let (mut log, people, mine, start) = three_devices();
    let alice = mine[0].id;
    let first = log.entries.iter().position(|e| e.id() == start).unwrap();
    let mut heads: Vec<Vec<EntryId>> = vec![vec![start]; 3];
    for op in ops {
        let about = |add: bool, n: u8| {
            let c = change(&device(alice, n));
            if add {
                Body::DeviceAdd(c)
            } else {
                Body::DeviceRemove(c)
            }
        };
        match op {
            Op::Merge { r, s } => heads[*r] = union(&heads[*r], &heads[*s]),
            Op::Add { r, by, n } => {
                let e = log.write(&device(alice, *by), about(true, *n), &heads[*r].clone());
                heads[*r] = vec![e];
            }
            Op::Remove { r, by, n } => {
                let e = log.write(&device(alice, *by), about(false, *n), &heads[*r].clone());
                heads[*r] = vec![e];
            }
            Op::Lie {
                r,
                by,
                n,
                add,
                seen,
            } => {
                let known: Vec<EntryId> = log.entries[first..].iter().map(|e| e.id()).collect();
                let claims = union(&[*seen.0.get(&known)], &[*seen.1.get(&known)]);
                let e = log.write(&device(alice, *by), about(*add, *n), &claims);
                heads[*r] = union(&heads[*r], &[e]);
            }
            Op::Admin { r, by, what } => {
                let (who, seen) = (device(alice, *by), heads[*r].clone());
                let e = match what {
                    0 => log.ban(&who, &people[1], &seen),
                    1 => log.role(&who, &people[2], Role::Mod, &seen),
                    _ => log.channel(&who, "news", &seen),
                };
                heads[*r] = vec![e];
            }
            Op::Other { r, who, what } => {
                let (by, seen) = (&people[*who], heads[*r].clone());
                let e = match what {
                    0 => log.ban(by, &mine[0], &seen),
                    1 => log.unban(by, &mine[0], &seen),
                    2 => log.role(by, &mine[0], Role::Member, &seen),
                    _ => log.add(by, &mine[0], &seen),
                };
                heads[*r] = vec![e];
            }
        }
    }
    (log, alice)
}

/// The device an entry of alice's names, and whether it adds it.
fn names(e: &SignedEntry) -> Option<(PublicKey, bool)> {
    match Body::decode(e.entry().kind, &e.entry().body) {
        Ok(Body::DeviceAdd(d)) => Some((d.device, true)),
        Ok(Body::DeviceRemove(d)) => Some((d.device, false)),
        _ => None,
    }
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

proptest! {
    #![proptest_config(config())]

    /// Whoever holds the same entries has the same devices, whatever order
    /// they came in, at the end and at every point before.
    #[test]
    fn devices_dont_depend_on_the_order_entries_arrive_in(
        ops in ops(),
        prio in proptest::collection::vec(any::<u32>(), 1..64),
    ) {
        let (log, alice) = play(&ops);
        let a = log.view();
        let b = MembershipView::build(shuffled(&log.entries, &prio)).expect("builds");
        let devices = |v: &MembershipView, heads: &[EntryId]| {
            let set = v.graph().closure_of_ids(heads);
            v.identities().devices_in(v.graph(), &alice, &set)
        };
        prop_assert_eq!(devices(&a, &a.heads()), devices(&b, &b.heads()));
        prop_assert_eq!(a.state(), b.state());
        for e in &log.entries {
            let id = e.id();
            prop_assert_eq!(a.verdict(&id), b.verdict(&id));
            prop_assert_eq!(devices(&a, &[id]), devices(&b, &[id]));
        }
    }

    /// **The promise.** A removal counts exactly if its signer and its
    /// target were devices in the log as the signer saw it. If it counts,
    /// the target is no device for anyone who has it, whatever else anyone
    /// signed.
    #[test]
    fn a_removed_device_never_ends_up_valid(ops in ops()) {
        let (log, alice) = play(&ops);
        let view = log.view();
        let all = everything(&view);
        for e in &log.entries {
            let Some((gone, false)) = names(e) else { continue };
            // Judged by a view that holds nothing but the signer's past.
            let then = view.as_of(&e.entry().parents).expect("builds");
            let had = everything(&then);
            let valid = |v: &MembershipView, d: &PublicKey, set: &BitSet| {
                v.identities().device_valid_in(v.graph(), &alice, d, set)
            };
            let was = |d: &PublicKey| valid(&then, d, &had);
            let allowed = was(&e.entry().device) && was(&gone);
            prop_assert_eq!(view.is_effective(&e.id()), allowed);
            if allowed {
                prop_assert!(!valid(&view, &gone, &all));
                let n = view.graph().idx(&e.id()).expect("in the graph");
                for later in &log.entries {
                    let set = view.closure(&[later.id()]);
                    if set.contains(n) {
                        prop_assert!(!valid(&view, &gone, &set));
                    }
                }
            }
        }
    }

    /// Nothing but a removal counts if the device that signed it was
    /// removed without having seen it.
    #[test]
    fn nothing_a_removed_device_hid_counts(ops in ops()) {
        let (log, alice) = play(&ops);
        let view = log.view();
        let g = view.graph();
        for e in &log.entries {
            if e.entry().author != alice || matches!(names(e), Some((_, false))) {
                continue;
            }
            let n = g.idx(&e.id()).expect("in the graph");
            let hidden = view
                .identities()
                .revocations(g, &alice, &e.entry().device)
                .into_iter()
                .any(|r| g.concurrent(r, n));
            prop_assert!(!(hidden && view.is_effective(&e.id())), "{:?}", e.entry().kind);
        }
    }
}

/// The histories above do get to what they are about.
#[test]
fn random_device_histories_reach_the_hard_cases() {
    use proptest::strategy::ValueTree;
    use proptest::test_runner::TestRunner;

    let mut runner = TestRunner::deterministic();
    let (mut mutual, mut stands, mut void, mut useless) = (0, 0, 0, 0);
    for _ in 0..300 {
        let ops = ops().new_tree(&mut runner).expect("generates").current();
        let (log, _) = play(&ops);
        let view = log.view();
        let ids = view.identities();
        for n in 0..view.graph().len() {
            match (ids.op(n), ids.label(n)) {
                (_, Some(Label::Contested)) => mutual += 1,
                (Some(IdOp::Remove { .. }), Some(Label::In)) => stands += 1,
                (Some(IdOp::Add { .. }), Some(Label::Out(IdReason::ConcurrentRevocation))) => {
                    void += 1;
                }
                (Some(IdOp::Remove { .. }), Some(Label::Out(_))) => useless += 1,
                _ => {}
            }
        }
    }
    let got = [mutual, stands, void, useless];
    assert!(got.iter().all(|n| *n >= 50), "{got:?}");
}
