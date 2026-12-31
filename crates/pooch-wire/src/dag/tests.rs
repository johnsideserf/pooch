use super::told::Kept;
use super::*;
use pooch_crypto::Hash;
use proptest::prelude::*;
use std::sync::LazyLock;

/// How it was before there was a [`LogGraph`]: every node with the set of
/// all before it, and answers that need nothing else. Slow, large and plain.
#[derive(Default)]
struct Plain {
    ids: Vec<EntryId>,
    parents: Vec<Vec<usize>>,
    children: Vec<Vec<usize>>,
    ancestors: Vec<BitSet>,
}

impl Plain {
    fn insert(&mut self, id: EntryId, parents: &[usize]) {
        let i = self.ids.len();
        let mut anc = BitSet::default();
        let mut ps = Vec::new();
        for &p in parents {
            if !ps.contains(&p) {
                ps.push(p);
                anc.insert(p);
                anc.union_with(&self.ancestors[p]);
                self.children[p].push(i);
            }
        }
        self.ids.push(id);
        self.parents.push(ps);
        self.children.push(Vec::new());
        self.ancestors.push(anc);
    }

    fn before(&self, a: usize, b: usize) -> bool {
        self.ancestors[b].contains(a)
    }

    fn closure(&self, frontier: &[usize]) -> BitSet {
        let mut set = BitSet::default();
        for &f in frontier {
            set.insert(f);
            set.union_with(&self.ancestors[f]);
        }
        set
    }

    fn latest(&self, nodes: &[usize]) -> Vec<usize> {
        let mut out = nodes.to_vec();
        out.retain(|&n| !nodes.iter().any(|&o| self.before(n, o)));
        out
    }

    fn heads(&self) -> Vec<EntryId> {
        let ends = (0..self.ids.len()).filter(|&i| self.children[i].is_empty());
        let mut h: Vec<EntryId> = ends.map(|i| self.ids[i]).collect();
        h.sort();
        h
    }

    fn topo_order_by<K: Ord>(&self, key: impl Fn(usize) -> K) -> Vec<usize> {
        let mut waiting: Vec<usize> = self.parents.iter().map(Vec::len).collect();
        let mut out = Vec::new();
        while out.len() < self.ids.len() {
            let ready = (0..self.ids.len()).filter(|&i| waiting[i] == 0);
            let next = ready.min_by_key(|&i| (key(i), i)).unwrap();
            waiting[next] = usize::MAX;
            self.children[next].iter().for_each(|&c| waiting[c] -= 1);
            out.push(next);
        }
        out
    }
}

/// What the author of an entry cites.
#[derive(Clone, Debug)]
enum Cites {
    /// All heads, as an honest app that is up to date does.
    Heads,
    /// All heads but what came in last: written at the same moment.
    Behind(usize),
    /// Only what this device wrote last. Two entries of one device that
    /// both build on an older one of it are a fork, whatever `seq` says.
    Own,
    /// Something older that this device wrote.
    Fork(prop::sample::Index),
    /// Anything, also entries that are in each other's past.
    Any(Vec<prop::sample::Index>),
    /// Nothing: another beginning, as anybody can sign one.
    Nothing,
}

fn cites() -> impl Strategy<Value = Cites> {
    prop_oneof![
        6 => Just(Cites::Heads),
        4 => (1..12usize).prop_map(Cites::Behind),
        6 => Just(Cites::Own),
        2 => any::<prop::sample::Index>().prop_map(Cites::Fork),
        3 => proptest::collection::vec(any::<prop::sample::Index>(), 1..5).prop_map(Cites::Any),
        1 => Just(Cites::Nothing),
    ]
}

/// A history: who wrote each entry, and what it cites.
fn history() -> impl Strategy<Value = Vec<(usize, Cites)>> {
    // Sometimes one kind of behaviour for long stretches, so that lines get
    // longer than a word of a set.
    let mixed = (0..5usize, cites());
    let run = (0..5usize, cites(), 1..90usize).prop_map(|(who, c, n)| vec![(who, c); n]);
    proptest::collection::vec(
        prop_oneof![
            3 => proptest::collection::vec(mixed, 1..40),
            1 => run,
        ],
        1..8,
    )
    .prop_map(|parts| parts.concat())
}

fn id(n: usize) -> Hash {
    pooch_crypto::hash_blake3(&n.to_le_bytes())
}

/// So little room for kept answers that the logs of the test below take it
/// from each other.
static TIGHT: LazyLock<Kept> = LazyLock::new(|| Kept::new(2000));

fn play(history: &[(usize, Cites)]) -> (LogGraph, Plain) {
    let (mut new, mut old) = (LogGraph::new(), Plain::default());
    new.told = Told::new(&TIGHT);
    let mut wrote: Vec<Vec<usize>> = vec![Vec::new(); 5];
    for (i, (who, cites)) in history.iter().enumerate() {
        let heads_at = |n: usize| -> Vec<usize> {
            let cited = |h: &usize| old.children[*h].iter().any(|c| *c < n);
            (0..n).filter(|h| !cited(h)).collect()
        };
        let own = &wrote[*who];
        let parents = match cites {
            Cites::Heads => heads_at(i),
            Cites::Behind(n) => heads_at(i.saturating_sub(*n)),
            Cites::Own => own.last().copied().into_iter().collect(),
            Cites::Fork(at) if !own.is_empty() => vec![own[at.index(own.len())]],
            Cites::Any(at) if i > 0 => at.iter().map(|a| a.index(i)).collect(),
            _ => Vec::new(),
        };
        let ids: Vec<Hash> = parents.iter().map(|p| id(*p)).collect();
        assert_eq!(new.insert(id(i), &ids), Ok(i));
        old.insert(id(i), &parents);
        wrote[*who].push(i);
    }
    (new, old)
}

proptest! {
    #![proptest_config(ProptestConfig {
        failure_persistence: None,
        ..ProptestConfig::default()
    })]

    /// The same answers as before to every question there is, whatever the
    /// authors did: written at once, never cited the others, forked their
    /// own line, cited old entries again.
    #[test]
    fn a_log_graph_answers_as_the_sets_did(
        history in history(),
        groups in proptest::collection::vec(
            proptest::collection::vec(any::<prop::sample::Index>(), 0..6), 0..150),
    ) {
        let (new, old) = play(&history);
        let n = history.len();
        for b in 0..n {
            for a in 0..n {
                prop_assert_eq!(new.before(a, b), old.before(a, b), "{} before {}", a, b);
            }
            // (Never too high, and right unless it says that it may not be.)
            let first = (0..n).find(|&a| !old.before(a, b)).unwrap();
            prop_assert!(new.full(b) <= first, "full of {}", b);
            prop_assert!(new.full(b) == first || new.unsure.contains(b), "full of {}", b);
            prop_assert_eq!(new.parents(b).collect::<Vec<_>>(), old.parents[b].clone());
        }
        prop_assert_eq!(new.heads(), old.heads());
        prop_assert_eq!(new.canonical_order(), old.topo_order_by(|i| old.ids[i]));

        let at = |g: &Vec<prop::sample::Index>| g.iter().map(|i| i.index(n)).collect();
        let groups: Vec<Vec<usize>> = groups.iter().map(at).collect();
        let want: Vec<_> = groups.iter().map(|g| old.latest(g)).collect();
        prop_assert_eq!(new.latest(groups.clone()), want.clone());
        let half = groups.len() / 2;
        prop_assert_eq!(new.clone().latest(groups[half..].to_vec()), want[half..].to_vec());
        prop_assert_eq!(new.latest(groups.clone()), want.clone(), "asked again");
        prop_assert_eq!(new.latest(groups.clone()), want, "and again");
        prop_assert!(TIGHT.bytes() <= 2000);
        for g in &groups {
            prop_assert_eq!(new.closure(g), old.closure(g));
            prop_assert_eq!(new.are_apart(g), old.latest(g).len() == g.len());
            for a in 0..n {
                let any = g.iter().any(|&b| old.before(a, b));
                prop_assert_eq!(new.before_any(a, g), any, "{} before one of {:?}", a, g);
            }
        }
        let pairs = groups.iter().filter_map(|g| Some((*g.first()?, *g.get(1)?)));
        let pairs: Vec<_> = pairs.collect();
        let mut want: HashSet<_> = pairs.iter().copied().collect();
        want.retain(|&(a, b)| old.before(a, b));
        prop_assert_eq!(new.in_order(&pairs), want);
    }
}

fn h(n: u8) -> Hash {
    Hash([n; 32])
}

/// a → b, a → c, (b, c) → d
fn diamond() -> CausalGraph {
    let mut g = CausalGraph::new();
    g.insert(h(1), &[]).unwrap();
    g.insert(h(2), &[h(1)]).unwrap();
    g.insert(h(3), &[h(1)]).unwrap();
    g.insert(h(4), &[h(2), h(3)]).unwrap();
    g
}

#[test]
fn reachability_and_concurrency() {
    let g = diamond();
    let [a, b, c, d] = [0, 1, 2, 3];
    assert!(g.before(a, d));
    assert!(g.before(b, d));
    assert!(!g.before(d, a));
    assert!(g.concurrent(b, c));
    assert!(!g.concurrent(a, b));
    assert!(!g.concurrent(b, b));
    assert_eq!(g.heads(), vec![h(4)]);
}

#[test]
fn missing_parents_are_reported() {
    let mut g = CausalGraph::new();
    assert_eq!(
        g.insert(h(5), &[h(9), h(7)]),
        Err(MissingParents(vec![h(7), h(9)]))
    );
    assert!(g.is_empty());
}

/// An entry that can't be added yet changes nothing: what it cites and is
/// here stays a head.
#[test]
fn a_missing_parent_leaves_the_heads_alone() {
    let mut g = diamond();
    assert!(g.insert(h(5), &[h(4), h(9)]).is_err());
    assert_eq!((g.heads(), g.len()), (vec![h(4)], 4));
}

/// A channel is worked out again each time that it is shown, but not what
/// was before what: somebody can make that take long.
#[test]
fn a_question_that_needs_a_walk_is_worked_out_once() {
    let mut g = LogGraph::new();
    g.insert(h(1), &[]).unwrap();
    g.insert(h(2), &[]).unwrap();
    g.insert(h(3), &[h(2)]).unwrap();
    g.insert(h(4), &[h(3)]).unwrap();
    assert_eq!(g.latest(vec![vec![1, 2], vec![1, 3, 2]]), [[2], [3]]);
    // (Wrong answers, to see that those are the ones kept.)
    let wrong: [(_, &[usize]); 2] = [(vec![1, 2], &[1]), (vec![1, 3, 2], &[1, 2])];
    g.told.keep(wrong.into_iter());
    let again = g.latest(vec![vec![1, 2], vec![1, 3, 2]]);
    assert_eq!(again, [vec![1], vec![1, 2]]);
    // They aren't taken for another question, nor by a copy.
    assert_eq!(g.clone().latest(vec![vec![1, 2]]), [[2]]);
    assert_eq!(g.latest(vec![vec![2, 1], vec![1, 2, 3]]), [[2], [3]]);
}

/// A line that never cites the very first entry, and entries that each cite
/// a place of it, so that every question about those takes a walk. With what
/// to ask about.
fn awkward(kept: &'static Kept, n: usize) -> (LogGraph, Vec<Vec<usize>>) {
    let mut g = LogGraph {
        told: Told::new(kept),
        ..LogGraph::default()
    };
    g.insert(id(0), &[]).unwrap();
    g.insert(id(1), &[]).unwrap();
    for i in 2..n {
        g.insert(id(i), &[id(i - 1)]).unwrap();
    }
    for i in n..2 * n - 1 {
        g.insert(id(i), &[id(i + 1 - n)]).unwrap();
    }
    (g, (n..2 * n - 1).map(|i| vec![i + 1 - n, i]).collect())
}

fn room(bytes: usize) -> &'static Kept {
    Box::leak(Box::new(Kept::new(bytes)))
}

/// One limit for the answers about all logs, not one for each. As many are
/// kept as fit, and the log that has by far the most makes room for others.
#[test]
fn all_logs_share_the_room_for_answers() {
    let kept = room(100_000);
    let (flood, asked) = awkward(kept, 5000);
    let want: Vec<Vec<usize>> = asked.iter().map(|p| vec![p[1]]).collect();
    assert_eq!(flood.latest(asked.clone()), want);
    assert!(
        (90_000..=100_000).contains(&kept.bytes()),
        "{}",
        kept.bytes()
    );

    // An ordinary one gets its place all the same, and keeps it however
    // often others are looked at.
    let (small, few) = awkward(kept, 50);
    small.latest(few);
    let its = small.kept_bytes();
    assert!(its > 0);
    let (another, _) = awkward(kept, 5000);
    for _ in 0..5 {
        for f in [&flood, &another] {
            assert_eq!(f.latest(asked.clone()), want);
            assert!(kept.bytes() <= 100_000, "{} bytes", kept.bytes());
            assert_eq!(small.kept_bytes(), its);
        }
    }
    // What is gone takes nothing.
    drop((flood, another));
    assert_eq!(kept.bytes(), its);
}

/// Two that flood a channel each don't take the room from each other in
/// turn: then neither would have anything of it.
#[test]
fn two_large_logs_dont_push_each_other_out() {
    let kept = room(100_000);
    let (a, asked) = awkward(kept, 2500);
    let (b, _) = awkward(kept, 2500);
    a.latest(asked.clone());
    b.latest(asked.clone());
    let had = (a.kept_bytes(), b.kept_bytes());
    assert!(had.0 > 0 && had.1 > 0, "{had:?}");
    a.latest(asked.clone());
    b.latest(asked);
    assert_eq!((a.kept_bytes(), b.kept_bytes()), had);
}

/// Somebody edits one message without end and never cites the others. With
/// each edit everybody's app looks at all of them again.
#[test]
fn kept_answers_stay_small() {
    let mut g = LogGraph::new();
    g.insert(id(0), &[]).unwrap();
    g.insert(id(1), &[]).unwrap();
    for n in 2..3000 {
        g.insert(id(n), &[id(n - 1)]).unwrap();
        assert_eq!(g.latest(vec![(1..=n).collect()]), [[n]]);
    }
    // (And no less than it is: four bytes for each edit.)
    let kept = g.kept_bytes();
    let right = 4 * g.len()..100_000;
    assert!(
        right.contains(&kept),
        "{kept} bytes for {} entries",
        g.len()
    );
}

/// The graph of the membership log says the same as plain sets, by every way
/// there is of asking.
fn the_same_pasts(history: &[(usize, Cites)], asked: &[prop::sample::Index]) {
    let (_, old) = play(history);
    let mut new = CausalGraph::new();
    for (i, parents) in old.parents.iter().enumerate() {
        let parents: Vec<Hash> = parents.iter().map(|p| id(*p)).collect();
        assert_eq!(new.insert(id(i), &parents), Ok(i));
    }
    let n = history.len();
    let some: BitSet = {
        let mut s = BitSet::default();
        asked.iter().for_each(|a| s.insert(a.index(n)));
        s
    };
    for b in 0..n {
        let (past, want) = (new.past(b), &old.ancestors[b]);
        assert_eq!(
            past.iter().collect::<Vec<_>>(),
            want.iter().collect::<Vec<_>>()
        );
        let first = (0..n).find(|&a| !want.contains(a)).unwrap();
        assert_eq!(past.full(), first);
        for a in 0..n {
            assert_eq!(past.contains(a), want.contains(a), "{a} before {b}");
            assert_eq!(new.before(a, b), want.contains(a));
            let apart = a != b && !old.before(a, b) && !old.before(b, a);
            assert_eq!(new.concurrent(a, b), apart, "{a} and {b}");
        }
        for inside in [true, false] {
            for end in [0, 1, first, b, (first + b) / 2, n, n + 100] {
                let fits = |a: &usize| *a < end && want.contains(*a) == inside;
                let last = some.iter().filter(fits).last();
                assert_eq!(past.last_of(&[&some], end, inside), last);
                let last = last.filter(|_| inside && end > b);
                assert!(last.is_none() || past.last_with(&[&some, &some]) == last);
            }
        }
        // Long and short lists, and what of them is asked about.
        let listed = |a: &usize| !a.is_multiple_of(3);
        let of_both: Vec<usize> = some.iter().filter(listed).collect();
        for many in [0, 5, 1000] {
            let mut list = NodeList::default();
            (0..n).filter(listed).for_each(|a| list.push(a, many));
            let here = |a: &&usize| want.contains(**a);
            let last = of_both.iter().rfind(here).copied();
            assert_eq!(list.last_in(&past, &some), last);
            assert_eq!(list.last_in(want, &some), last);
            let apart = list.apart(&new, b, &some);
            let is_apart = |a: usize| a != b && !old.before(a, b) && !old.before(b, a);
            assert_eq!(apart.is_some(), of_both.iter().any(|a| is_apart(*a)));
            assert!(apart.is_none_or(|a| is_apart(a) && of_both.contains(&a)));
            let seen: Vec<usize> = of_both.iter().filter(here).copied().collect();
            let mut latest = list.latest(&new, &past, &some);
            assert!(latest.is_sorted_by(|a, b| a > b));
            latest.reverse();
            assert_eq!(latest, old.latest(&seen));
            latest = list.latest(&new, want, &some);
            latest.reverse();
            assert_eq!(latest, old.latest(&seen));
            // As a set, and going on from what it was for an earlier node.
            let is: Vec<usize> = list.latest_set(&new, &past, &some, None).iter().collect();
            assert_eq!(is, latest);
            for a in (0..b).filter(|&a| old.before(a, b)) {
                let then = list.latest_set(&new, &new.past(a), &some, None);
                let is = list.latest_set(&new, &past, &some, Some((a, then)));
                assert_eq!(is.iter().collect::<Vec<_>>(), latest, "from {a} to {b}");
            }
        }
        for end in [0, b / 2, b, n] {
            let mut below = some.clone();
            past.keep_below(&mut below, end);
            let stays = |a: &usize| *a >= end || want.contains(*a);
            assert!(below.iter().eq(some.iter().filter(stays)));
        }
        let (mut kept, mut left) = (some.clone(), some.clone());
        past.keep_in(&mut kept);
        past.take_from(&mut left);
        for a in some.iter() {
            assert_eq!(kept.contains(a), want.contains(a));
            assert_eq!(left.contains(a), !want.contains(a));
        }
        assert_eq!(kept.len() + left.len(), some.len());
        let mut all = some.clone();
        past.add_to(&mut all);
        assert!((0..n).all(|a| all.contains(a) == (some.contains(a) || want.contains(a))));
    }
    let frontier: Vec<usize> = some.iter().collect();
    let (got, want) = (new.closure(&frontier), old.closure(&frontier));
    assert_eq!(
        got.iter().collect::<Vec<_>>(),
        want.iter().collect::<Vec<_>>()
    );
}

proptest! {
    #![proptest_config(ProptestConfig {
        failure_persistence: None,
        ..ProptestConfig::default()
    })]

    #[test]
    fn the_membership_graph_answers_as_the_sets_did(
        history in history(),
        asked in proptest::collection::vec(any::<prop::sample::Index>(), 0..40),
    ) {
        the_same_pasts(&history, &asked);
    }
}

#[test]
fn closure_includes_frontier() {
    let g = diamond();
    let c = g.closure(&[1]);
    assert!(c.contains(0) && c.contains(1));
    assert!(!c.contains(2) && !c.contains(3));
    assert_eq!(c.len(), 2);
}

#[test]
fn topo_order_independent_of_insertion_order() {
    let g1 = diamond();
    let mut g2 = CausalGraph::new();
    g2.insert(h(1), &[]).unwrap();
    g2.insert(h(3), &[h(1)]).unwrap();
    g2.insert(h(2), &[h(1)]).unwrap();
    g2.insert(h(4), &[h(3), h(2)]).unwrap();
    let ids = |g: &CausalGraph| -> Vec<Hash> {
        g.canonical_order().into_iter().map(|i| g.id(i)).collect()
    };
    assert_eq!(ids(&g1), ids(&g2));
    assert_eq!(ids(&g1), vec![h(1), h(2), h(3), h(4)]);
}

#[test]
fn bitset_basics() {
    let mut a = BitSet::default();
    a.insert(3);
    a.insert(130);
    let mut b = a.clone();
    b.insert(64);
    assert!(a.is_subset(&b));
    assert!(!b.is_subset(&a));
    assert_eq!(b.iter().collect::<Vec<_>>(), vec![3, 64, 130]);
    assert_eq!(b.len(), 3);
    assert!(BitSet::default().is_empty());
}
