//! Property tests: the resolver's verdicts and the resulting state do not
//! depend on the order the entries are fed in, for random concurrent
//! histories of authority actions.

use proptest::prelude::*;

use super::servers::listing;
use super::*;

/// One random step of a history.
#[derive(Clone, Debug)]
pub(crate) enum Op {
    /// Replica `r` has actor `a` write an action against target `t`.
    Act {
        r: usize,
        a: usize,
        t: usize,
        action: u8,
    },
    /// Replica `r` learns everything replica `s` has.
    Merge { r: usize, s: usize },
}

pub(crate) fn op() -> impl Strategy<Value = Op> {
    prop_oneof![
        4 => (0..3usize, 0..5usize, 0..5usize, 0..9u8)
            .prop_map(|(r, a, t, action)| Op::Act { r, a, t, action }),
        1 => (0..3usize, 0..3usize).prop_map(|(r, s)| Op::Merge { r, s }),
    ]
}

/// Plays a history: setup (owner, two admins, a mod, a member, a channel),
/// then three replicas acting and merging concurrently.
pub(crate) fn play(ops: &[Op]) -> Log {
    let (mut log, owner, alice, bob, carol, head) = community();
    let dave = log.identity(40, &[head]);
    let d1 = log.add(&owner, &dave, &[dave.id]);
    let c1 = log.role(&owner, &carol, Role::Mod, &[d1]);
    let ch = log.channel(&owner, "general", &[c1]);
    let people = [owner, alice, bob, carol, dave];
    let mut heads: Vec<Vec<EntryId>> = vec![vec![ch]; 3];

    for (i, op) in ops.iter().enumerate() {
        match *op {
            Op::Merge { r, s } => {
                let mut merged = heads[r].clone();
                merged.extend(heads[s].iter().copied());
                merged.sort();
                merged.dedup();
                heads[r] = merged;
            }
            Op::Act { r, a, t, action } => {
                let (actor, target) = (&people[a], &people[t]);
                let parents = heads[r].clone();
                let e = match action {
                    0 => log.ban(actor, target, &parents),
                    1 => log.unban(actor, target, &parents),
                    2 => log.role(actor, target, Role::Admin, &parents),
                    3 => log.role(actor, target, Role::Mod, &parents),
                    4 => log.role(actor, target, Role::Member, &parents),
                    5 => log.add(actor, target, &parents),
                    6 => log.remove(actor, target, &parents),
                    7 => log.write(actor, listing(&[target]), &parents),
                    _ => log.rename(actor, ch, &format!("name-{i}"), &parents),
                };
                heads[r] = vec![e];
            }
        }
    }
    log
}

/// A random topological order of `entries` (parents first), steered by
/// `prio`: among the ready entries the one with the highest priority goes
/// next.
pub(crate) fn shuffled(entries: &[SignedEntry], prio: &[u32]) -> Vec<SignedEntry> {
    let mut placed: Vec<EntryId> = Vec::new();
    let mut left: Vec<(usize, &SignedEntry)> = entries.iter().enumerate().collect();
    let mut out = Vec::with_capacity(entries.len());
    while !left.is_empty() {
        let pick = left
            .iter()
            .enumerate()
            .filter(|(_, (_, e))| e.entry().parents.iter().all(|p| placed.contains(p)))
            .max_by_key(|(_, (i, _))| prio[*i % prio.len()])
            .map(|(pos, _)| pos)
            .expect("a DAG always has a ready entry");
        let (_, e) = left.remove(pick);
        placed.push(e.id());
        out.push(e.clone());
    }
    out
}

fn verdicts(view: &MembershipView) -> Vec<(EntryId, Verdict)> {
    let mut v: Vec<(EntryId, Verdict)> = view
        .entries()
        .iter()
        .map(|e| (e.id(), view.verdict(&e.id()).expect("present")))
        .collect();
    v.sort_by_key(|(id, _)| *id);
    v
}

/// 48 cases unless `PROPTEST_CASES` says otherwise. Failures are saved by
/// proptest's default rule, in `crates/pooch-auth/proptest-regressions/`.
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

    #[test]
    fn resolution_is_independent_of_delivery_order(
        ops in proptest::collection::vec(op(), 1..24),
        prio_a in proptest::collection::vec(any::<u32>(), 1..64),
        prio_b in proptest::collection::vec(any::<u32>(), 1..64),
    ) {
        let log = play(&ops);
        let base = log.view();
        let a = MembershipView::build(shuffled(&log.entries, &prio_a)).expect("builds");
        let b = MembershipView::build(shuffled(&log.entries, &prio_b)).expect("builds");
        let vb = verdicts(&base);
        prop_assert_eq!(&vb, &verdicts(&a));
        prop_assert_eq!(&vb, &verdicts(&b));
        prop_assert_eq!(base.state(), a.state());
        prop_assert_eq!(base.state(), b.state());
        // States at every frontier agree too, not just the final one.
        for e in &log.entries {
            prop_assert_eq!(base.state_at(&[e.id()]), a.state_at(&[e.id()]));
        }
    }

    /// Spike 10: whoever is a member was let in by something that nobody
    /// undid. If the causally latest writes about someone include a ban or
    /// a removal that counts, and no higher rank overruled it (then it
    /// would not count), they are out, unless it waits for the owner.
    #[test]
    fn nobody_put_out_is_a_member(ops in proptest::collection::vec(op(), 1..24)) {
        let log = play(&ops);
        let view = log.view();
        let st = view.state();
        for e in &log.entries {
            let target = match Body::decode(e.entry().kind, &e.entry().body) {
                Ok(Body::Ban(b)) => b.target,
                Ok(Body::MemberRemove(b)) => b.target,
                _ => continue,
            };
            let id = e.id();
            if view.verdict(&id) != Some(Verdict::Valid) {
                continue;
            }
            let n = view.graph().idx(&id).expect("in the graph");
            // Undone only by a later write that counts.
            let undone = log.entries.iter().any(|o| {
                let about = match Body::decode(o.entry().kind, &o.entry().body) {
                    Ok(Body::MemberAdd(b)) => b.identity,
                    Ok(Body::Unban(b)) => b.target,
                    _ => return false,
                };
                about == target
                    && view.is_effective(&o.id())
                    && view.graph().idx(&o.id()).is_some_and(|m| view.graph().before(n, m))
            });
            prop_assert!(undone || !st.is_member(&target), "{:?} is still in", target);
        }
    }

    /// Spike 10: nobody can overrule the owner, whatever they write and
    /// when: what the owner did stands if it was allowed where it was
    /// written.
    #[test]
    fn nothing_undoes_what_the_owner_did(ops in proptest::collection::vec(op(), 1..24)) {
        let log = play(&ops);
        let view = log.view();
        for e in log.entries.iter().filter(|e| e.author_identity() == view.owner()) {
            if let Some(Verdict::Invalid(r)) = view.verdict(&e.id()) {
                let lost = matches!(
                    r,
                    Reason::AuthorityCycle | Reason::Outranked(_) | Reason::ConcurrentRemoval(_)
                );
                prop_assert!(!lost, "the owner's {:?} lost: {r:?}", e.entry().kind);
            }
        }
    }

    /// The server list is what the owner said, whatever admins write.
    #[test]
    fn the_server_list_is_the_owners(ops in proptest::collection::vec(op(), 1..24)) {
        let log = play(&ops);
        let view = log.view();
        for e in log.entries.iter().filter(|e| e.entry().kind == Kind::SERVER_LIST) {
            let by_owner = e.author_identity() == view.owner();
            prop_assert!(by_owner || !view.is_effective(&e.id()));
        }
    }

    #[test]
    fn the_owner_role_always_exists(ops in proptest::collection::vec(op(), 1..24)) {
        let log = play(&ops);
        let view = log.view();
        prop_assert_eq!(view.state().role(&view.owner()), Some(Role::Owner));
        for e in &log.entries {
            prop_assert_eq!(view.state_at(&[e.id()]).role(&view.owner()), Some(Role::Owner));
        }
    }
}
