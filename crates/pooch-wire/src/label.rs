//! A deterministic labelling engine for "strong removal" rules.
//!
//! It was built in spike 1 for two conflict resolvers. One still uses it:
//!
//! - **permission conflicts** (`pooch-auth`, §5.4): an authority action by X
//!   that is concurrent with X's removal is invalid, a higher rank beats a
//!   concurrent lower rank, and equal-rank mutual removals both stand as
//!   demotions.
//!
//! The other, device removal (`pooch-identity`, §4.1), has a simpler rule
//! since spike 15 that can't form circles, and shares only [`Label`].
//!
//! This module expresses the rules as an *attack graph* over the entries of one
//! causal graph and labels every relevant entry `In`, `Contested` or
//! `Out(reason)`. A [`LabelPolicy`] supplies the rules:
//!
//! 1. [`LabelPolicy::check`] — checks that only look at the causal past
//!    (signer valid, author has the role, ...). It runs once every relevant
//!    entry in the past is labelled, and returns the entry's "facts" (rank,
//!    target, effect) or a reason to reject it.
//! 2. [`LabelPolicy::candidates`] — the concurrent entries that *might*
//!    attack this one (found from bodies alone, before any facts exist).
//! 3. [`LabelPolicy::attacks`] — given both sides' facts, whether the
//!    attacker really attacks; and [`LabelPolicy::might_attack`], the same
//!    question before the attacker's facts are known.
//!
//! ## The algorithm
//!
//! Repeat until every relevant entry is labelled:
//!
//! - **Propagate.** An entry whose past is labelled gets its facts (or is
//!   `Out` if `check` fails). It is `Out` as soon as one effective (`In` or
//!   `Contested`) candidate attacks it, and `In` once no candidate can
//!   attack it any more (every candidate is `Out`, or its facts show it
//!   does not attack).
//! - **Break cycles.** If nothing moves, every unlabelled entry is waiting
//!   on another unlabelled entry, so the "waits on" graph has cycles. Take
//!   its *bottom* strongly connected components (those that wait on nothing
//!   outside themselves), all at once:
//!   - if every member already has facts, every edge inside is a real
//!     attack between removals of equal rank: a **mutual removal**. All
//!     members become `Contested` (the policy decides what that means:
//!     revoke both devices, demote both admins, hold bans for the owner);
//!   - otherwise the cycle runs through an entry whose validity depends on
//!     the cycle itself. There is no fair answer, so only its most junior
//!     members ([`LabelPolicy::seniority`]) can lose. The first of these
//!     that applies is labelled, and the rest is looked at again:
//!     1. what waits for an attack by a higher rank is `Out` with
//!        [`LabelPolicy::cycle_reason`];
//!     2. going by who puts whom out ([`LabelPolicy::people`]), from the
//!        top: what the people who are put out signed is `Out`. Of two who
//!        put each other out both are on top, and what they do to each other
//!        stays. What is left then is usually an ordinary mutual removal;
//!     3. those whose facts aren't known are `Out`;
//!     4. all of them are `Out`.
//!
//! ## Why this converges
//!
//! A label is a pure function of the labels and facts it depends on, labels
//! never change once set, and cycle breaking treats whole components at
//! once. So the result depends only on the set of entries, never on the
//! order they arrived in or on node indices. The property tests in
//! `pooch-auth` and `pooch-log` check this with random permutations.

use std::collections::{BTreeMap, BTreeSet};

use crate::IdentityId;
use crate::dag::CausalGraph;

/// The outcome for one entry.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Label<R> {
    /// Valid.
    In,
    /// Part of a mutual-removal cycle: stands, with policy-defined effect.
    Contested,
    /// Invalid, with the reason.
    Out(R),
}

impl<R> Label<R> {
    /// `In` or `Contested`: the entry takes effect.
    pub fn is_effective(&self) -> bool {
        matches!(self, Label::In | Label::Contested)
    }
}

/// Rules for one resolver. See the module docs.
pub trait LabelPolicy {
    /// What `check` learns about an entry (rank, target, effect, ...).
    type Facts;
    /// Why an entry was rejected.
    type Reason: Clone;

    /// Whether the engine should label this node at all. Irrelevant nodes
    /// (e.g. non-identity entries for the identity resolver) are skipped.
    fn relevant(&self, node: usize) -> bool;

    /// Whether what [`LabelPolicy::check`] says about `node` can depend on
    /// the label of `earlier`, an entry in its past. Saying no
    /// when it can't keeps entries from waiting for nothing: somebody who is
    /// being removed could otherwise tie the removal into a cycle with any
    /// two entries of their own. Must be a pure function of the two.
    fn depends(&self, _node: usize, _earlier: usize) -> bool {
        true
    }

    /// Past-only checks. Called once every relevant node in the node's
    /// causal past that it [depends](LabelPolicy::depends) on is labelled.
    fn check(
        &self,
        node: usize,
        state: &Labelling<Self::Facts, Self::Reason>,
    ) -> Result<Self::Facts, Self::Reason>;

    /// Relevant nodes concurrent with `node` that might attack it.
    fn candidates(&self, node: usize) -> Vec<usize>;

    /// Whether `attacker` attacks `target`, and with what reason.
    fn attacks(
        &self,
        attacker: usize,
        attacker_facts: &Self::Facts,
        target: usize,
        target_facts: &Self::Facts,
    ) -> Option<Self::Reason>;

    /// Whether `attacker`, whose facts aren't known yet, could still turn
    /// out to attack `target`. Saying no when the rules exclude it keeps
    /// entries from waiting on each other for nothing, which would look
    /// like a cycle (spike 10). It must be a pure function of the set of
    /// entries, and never say no when [`LabelPolicy::attacks`] could later
    /// say yes.
    fn might_attack(&self, _attacker: usize, _target: usize, _target_facts: &Self::Facts) -> bool {
        true
    }

    /// How senior a node is, when a cycle that isn't a plain mutual removal
    /// has to be broken: the most junior nodes in it lose, and the others
    /// are looked at again (spike 10). It must be a pure function of the
    /// set of entries. By default all are equal, and all of them lose.
    fn seniority(&self, _node: usize, _facts: Option<&Self::Facts>) -> u8 {
        0
    }

    /// Who signed `node`, and whom it puts out, if it does that.
    /// Read from the facts once they are known, and from the body alone
    /// before. In a cycle that isn't a plain mutual removal, entries of
    /// people who put each other out are the last to lose.
    fn people(
        &self,
        _node: usize,
        _facts: Option<&Self::Facts>,
    ) -> Option<(IdentityId, Option<IdentityId>)> {
        None
    }

    /// The reason given to entries in an unresolvable (non-mutual) cycle.
    fn cycle_reason(&self) -> Self::Reason;
}

/// Labels and facts for every node (irrelevant nodes stay `None`).
#[derive(Clone, Debug)]
pub struct Labelling<F, R> {
    labels: Vec<Option<Label<R>>>,
    facts: Vec<Option<F>>,
}

impl<F, R> Labelling<F, R> {
    /// The label of a node, if decided.
    pub fn label(&self, node: usize) -> Option<&Label<R>> {
        self.labels.get(node).and_then(Option::as_ref)
    }

    /// The facts of a node, if its past checks passed.
    pub fn facts(&self, node: usize) -> Option<&F> {
        self.facts.get(node).and_then(Option::as_ref)
    }

    /// True if the node is labelled `In` or `Contested`.
    pub fn is_effective(&self, node: usize) -> bool {
        self.label(node).is_some_and(Label::is_effective)
    }

    /// Number of nodes covered.
    pub fn len(&self) -> usize {
        self.labels.len()
    }

    /// True if no nodes are covered.
    pub fn is_empty(&self) -> bool {
        self.labels.is_empty()
    }
}

/// Runs the engine over every node of `graph`.
pub fn run<P: LabelPolicy>(graph: &CausalGraph, policy: &P) -> Labelling<P::Facts, P::Reason> {
    let n = graph.len();
    let mut st = Labelling {
        labels: (0..n).map(|_| None).collect(),
        facts: (0..n).map(|_| None).collect(),
    };
    // Visiting in topological order makes most entries settle in one pass;
    // the result does not depend on it.
    let order: Vec<usize> = graph
        .canonical_order()
        .into_iter()
        .filter(|&i| policy.relevant(i))
        .collect();

    loop {
        let mut progress = false;
        for &e in &order {
            if st.labels[e].is_none() && step(graph, policy, &mut st, e) {
                progress = true;
            }
        }
        let open: Vec<usize> = order
            .iter()
            .copied()
            .filter(|&e| st.labels[e].is_none())
            .collect();
        if open.is_empty() {
            canonical_reasons(graph, policy, &mut st, &order);
            return st;
        }
        if !progress {
            break_cycles(graph, policy, &mut st, &open);
        }
    }
}

fn past_ready<P: LabelPolicy>(
    graph: &CausalGraph,
    policy: &P,
    st: &Labelling<P::Facts, P::Reason>,
    e: usize,
) -> bool {
    graph
        .past(e)
        .iter()
        .all(|p| st.labels[p].is_some() || !policy.relevant(p) || !policy.depends(e, p))
}

/// Tries to move entry `e` forward. Returns true if anything changed.
fn step<P: LabelPolicy>(
    graph: &CausalGraph,
    policy: &P,
    st: &mut Labelling<P::Facts, P::Reason>,
    e: usize,
) -> bool {
    if !past_ready(graph, policy, st, e) {
        return false;
    }
    let mut changed = false;
    if st.facts[e].is_none() {
        match policy.check(e, st) {
            Ok(f) => {
                st.facts[e] = Some(f);
                changed = true;
            }
            Err(r) => {
                st.labels[e] = Some(Label::Out(r));
                return true;
            }
        }
    }
    let Some(fe) = st.facts[e].as_ref() else {
        return changed;
    };

    let mut waiting = false;
    for a in policy.candidates(e) {
        match (&st.labels[a], &st.facts[a]) {
            (Some(l), Some(fa)) if l.is_effective() => {
                if let Some(r) = policy.attacks(a, fa, e, fe) {
                    st.labels[e] = Some(Label::Out(r));
                    return true;
                }
            }
            (Some(_), _) => {} // Out (or effective without facts, impossible)
            (None, Some(fa)) => {
                if policy.attacks(a, fa, e, fe).is_some() {
                    waiting = true;
                }
            }
            (None, None) => {
                if policy.might_attack(a, e, fe) {
                    waiting = true;
                }
            }
        }
    }
    if !waiting {
        st.labels[e] = Some(Label::In);
        changed = true;
    }
    changed
}

/// Who `e` is waiting on, among the open (unlabelled) entries.
fn waits_on<P: LabelPolicy>(
    graph: &CausalGraph,
    policy: &P,
    st: &Labelling<P::Facts, P::Reason>,
    e: usize,
) -> Vec<usize> {
    if !past_ready(graph, policy, st, e) {
        return graph
            .past(e)
            .iter()
            .filter(|&p| st.labels[p].is_none() && policy.relevant(p) && policy.depends(e, p))
            .collect();
    }
    let Some(fe) = st.facts[e].as_ref() else {
        return Vec::new();
    };
    policy
        .candidates(e)
        .into_iter()
        .filter(|&a| {
            st.labels[a].is_none()
                && match &st.facts[a] {
                    Some(fa) => policy.attacks(a, fa, e, fe).is_some(),
                    None => policy.might_attack(a, e, fe),
                }
        })
        .collect()
}

/// Rewrites the reason of every entry knocked out by an attack so that it
/// names the effective attacker with the lowest entry ID. During
/// propagation an entry is knocked out by the first effective attacker
/// found, which depends on visiting order; the label does not, but the
/// reason would.
fn canonical_reasons<P: LabelPolicy>(
    graph: &CausalGraph,
    policy: &P,
    st: &mut Labelling<P::Facts, P::Reason>,
    order: &[usize],
) {
    for &e in order {
        if !matches!(st.labels[e], Some(Label::Out(_))) {
            continue;
        }
        let Some(fe) = st.facts[e].as_ref() else {
            continue; // knocked out by `check` or a cycle: already canonical
        };
        let best = policy
            .candidates(e)
            .into_iter()
            .filter_map(|a| {
                let fa = st.facts[a].as_ref()?;
                if !st.labels[a].as_ref().is_some_and(Label::is_effective) {
                    return None;
                }
                policy.attacks(a, fa, e, fe).map(|r| (graph.id(a), r))
            })
            .min_by(|x, y| x.0.cmp(&y.0));
        if let Some((_, reason)) = best {
            st.labels[e] = Some(Label::Out(reason));
        }
    }
}

/// Labels every bottom strongly connected component of the waits-on graph.
fn break_cycles<P: LabelPolicy>(
    graph: &CausalGraph,
    policy: &P,
    st: &mut Labelling<P::Facts, P::Reason>,
    open: &[usize],
) {
    let edges = open.iter().map(|&e| (e, waits_on(graph, policy, st, e)));
    let edges: BTreeMap<usize, Vec<usize>> = edges.collect();
    let mut decided: Vec<(usize, Label<P::Reason>)> = Vec::new();
    for circle in bottoms(&edges) {
        if circle.iter().all(|&y| st.facts[y].is_some()) {
            decided.extend(circle.into_iter().map(|e| (e, Label::Contested)));
        } else {
            decided.extend(untie(policy, st, &edges, &circle));
        }
    }
    // Every stuck node waits on another, so at least one bottom component
    // exists; guard anyway so a policy bug cannot loop forever.
    if decided.is_empty() {
        for &e in open {
            decided.push((e, Label::Out(policy.cycle_reason())));
        }
    }
    for (e, label) in decided {
        st.labels[e] = Some(label);
    }
}

/// Everything that `from` leads to by one or more edges.
fn reach<K: Ord + Copy>(edges: &BTreeMap<K, Vec<K>>, from: K) -> BTreeSet<K> {
    let mut seen = BTreeSet::new();
    let mut stack = vec![from];
    while let Some(x) = stack.pop() {
        for &y in edges.get(&x).into_iter().flatten() {
            if seen.insert(y) {
                stack.push(y);
            }
        }
    }
    seen
}

/// The bottom strongly connected components that have a cycle, by their
/// lowest member. Tarjan's algorithm: each edge is looked at once. (Two
/// people can ban each other hundreds of times.) Without recursion, because
/// a line of entries can be long. And simpler than usual: components that
/// lead to others may come out too large here, since they are dropped.
fn bottoms(edges: &BTreeMap<usize, Vec<usize>>) -> Vec<BTreeSet<usize>> {
    let next = |e: usize| edges.get(&e).map_or(&[][..], Vec::as_slice);
    // When each was first seen, and the earliest one that it is known to
    // lead to.
    let mut seen: BTreeMap<usize, usize> = BTreeMap::new();
    let mut low: BTreeMap<usize, usize> = BTreeMap::new();
    // Seen, and not known to be in a finished component.
    let mut open: Vec<usize> = Vec::new();
    let mut out: Vec<BTreeSet<usize>> = Vec::new();
    for &start in edges.keys() {
        if seen.contains_key(&start) {
            continue;
        }
        // Whom it is at, and which of their edges comes next.
        let mut path = vec![(start, 0)];
        while let Some((e, at)) = path.pop() {
            if at == 0 {
                let n = seen.len();
                seen.insert(e, n);
                low.insert(e, n);
                open.push(e);
            }
            if let Some(&y) = next(e).get(at) {
                path.push((e, at + 1));
                if !seen.contains_key(&y) {
                    path.push((y, 0));
                } else {
                    let least = low[&e].min(seen[&y]);
                    low.insert(e, least);
                }
                continue;
            }
            if let Some(&(before, _)) = path.last() {
                let least = low[&before].min(low[&e]);
                low.insert(before, least);
            }
            if low[&e] != seen[&e] {
                continue;
            }
            let from = open.iter().rposition(|x| *x == e).unwrap_or(0);
            let circle: BTreeSet<usize> = open.drain(from..).collect();
            let mut ways = circle.iter().flat_map(|x| next(*x)).peekable();
            if ways.peek().is_some() && ways.all(|y| circle.contains(y)) {
                out.push(circle);
            }
        }
    }
    out.sort();
    out
}

/// Loosens a circle that isn't a plain mutual removal: what to label now,
/// always at least one. The rest is looked at again (see the module docs).
fn untie<P: LabelPolicy>(
    policy: &P,
    st: &Labelling<P::Facts, P::Reason>,
    edges: &BTreeMap<usize, Vec<usize>>,
    circle: &BTreeSet<usize>,
) -> Vec<(usize, Label<P::Reason>)> {
    let fall = |who: Vec<usize>| -> Vec<(usize, Label<P::Reason>)> {
        let out = |e| (e, Label::Out(policy.cycle_reason()));
        who.into_iter().map(out).collect()
    };
    let lowest = circle.iter().map(|&y| seniority(policy, st, y)).min();
    let is_low = |y: &usize| Some(seniority(policy, st, *y)) == lowest;
    let low: Vec<usize> = circle.iter().copied().filter(is_low).collect();
    let is_known = |y: &usize| st.facts[*y].is_some();

    // 1. Rank decides here too. (Whoever's facts aren't known waits for what
    // came before, which says nothing about them.)
    let overruled = |y: &usize| {
        let mut by = edges.get(y).into_iter().flatten();
        is_known(y) && by.any(|a| !is_low(a))
    };
    let outranked: Vec<usize> = low.iter().copied().filter(overruled).collect();
    if !outranked.is_empty() {
        return fall(outranked);
    }

    // 2. Who puts whom out, from the top.
    let people = |y: usize| policy.people(y, st.facts[y].as_ref());
    let mut puts_out: BTreeMap<IdentityId, Vec<IdentityId>> = BTreeMap::new();
    for (who, whom) in low.iter().filter_map(|&y| people(y)) {
        puts_out.entry(who).or_default().extend(whom);
    }
    let below = |who: &IdentityId| reach(&puts_out, *who);
    // Nobody puts them out, or only somebody whom they put out as well.
    let on_top = |who: &IdentityId| {
        let by = puts_out.keys().filter(|by| below(by).contains(who));
        below(who).iter().next().is_some() && by.into_iter().all(|by| below(who).contains(by))
    };
    let top: BTreeSet<IdentityId> = puts_out.keys().copied().filter(on_top).collect();
    let put_out_by_top = |who: &IdentityId| {
        let by = |t: &IdentityId| puts_out.get(t).is_some_and(|w| w.contains(who));
        top.iter().any(by)
    };
    let loses = |y: &usize| {
        people(*y).is_some_and(|(who, whom)| {
            // Not what one of them does to another one: that is the quarrel.
            let quarrel = top.contains(&who) && whom.is_some_and(|w| below(&w).contains(&who));
            put_out_by_top(&who) && !quarrel
        })
    };
    let losing: Vec<usize> = low.iter().copied().filter(loses).collect();
    if !losing.is_empty() {
        return fall(losing);
    }

    // 3. Those that nobody can judge yet, 4. or everything.
    let (known, unknown): (Vec<usize>, Vec<usize>) = low.iter().partition(|y| is_known(y));
    fall(if unknown.is_empty() { known } else { unknown })
}

/// Counted by the facts once they are known: [`LabelPolicy::seniority`] is
/// only the most that somebody can have been.
fn seniority<P: LabelPolicy>(policy: &P, st: &Labelling<P::Facts, P::Reason>, y: usize) -> u8 {
    policy.seniority(y, st.facts[y].as_ref())
}

#[cfg(test)]
mod tests {
    use super::*;
    use pooch_crypto::Hash;

    /// A toy policy: node `i` "removes" the authors in `removes[i]`; each
    /// node has an author; a removal attacks concurrent nodes by its target.
    struct Toy {
        graph: CausalGraph,
        author: Vec<u8>,
        removes: Vec<Option<u8>>,
        fail: Vec<bool>,
    }

    impl LabelPolicy for Toy {
        type Facts = ();
        type Reason = &'static str;

        fn relevant(&self, _: usize) -> bool {
            true
        }

        fn check(&self, node: usize, st: &Labelling<(), &'static str>) -> Result<(), &'static str> {
            if self.fail[node] {
                return Err("check");
            }
            // An author removed in the past may not act.
            let removed = self
                .graph
                .past(node)
                .iter()
                .any(|p| st.is_effective(p) && self.removes[p] == Some(self.author[node]));
            if removed { Err("removed") } else { Ok(()) }
        }

        fn candidates(&self, node: usize) -> Vec<usize> {
            (0..self.graph.len())
                .filter(|&a| {
                    self.graph.concurrent(a, node) && self.removes[a] == Some(self.author[node])
                })
                .collect()
        }

        fn attacks(&self, _: usize, _: &(), _: usize, _: &()) -> Option<&'static str> {
            Some("concurrent removal")
        }

        fn cycle_reason(&self) -> &'static str {
            "cycle"
        }
    }

    /// How [`bottoms`] used to do it: everything that everybody leads to.
    fn bottoms_by_reach(edges: &BTreeMap<usize, Vec<usize>>) -> Vec<BTreeSet<usize>> {
        let all: BTreeMap<usize, BTreeSet<usize>> =
            edges.keys().map(|&e| (e, reach(edges, e))).collect();
        let mut out: Vec<BTreeSet<usize>> = Vec::new();
        for (e, r) in &all {
            // A node is in one if everything it reaches reaches it back. Its
            // component is then exactly what it reaches.
            let back = |y: &usize| all.get(y).is_some_and(|r| r.contains(e));
            if !r.is_empty() && r.iter().all(back) && !out.contains(r) {
                out.push(r.clone());
            }
        }
        out.sort();
        out
    }

    proptest::proptest! {
        #![proptest_config(proptest::prelude::ProptestConfig::with_cases(2000))]

        /// The quick way finds the same circles as the old one. (Every node
        /// that is waited for is one that waits, as in [`break_cycles`],
        /// and some wait for nothing.)
        #[test]
        fn the_same_circles_as_before(
            n in 1..14usize,
            ways in proptest::collection::vec((0..14usize, 0..14usize), 0..40),
        ) {
            let mut edges: BTreeMap<usize, Vec<usize>> = (0..n).map(|e| (e, Vec::new())).collect();
            for (a, b) in ways {
                edges.entry(a % n).or_default().push(b % n);
            }
            proptest::prop_assert_eq!(bottoms(&edges), bottoms_by_reach(&edges));
        }
    }

    /// No recursion: a line this long would need more stack than there is.
    #[test]
    fn a_long_line_of_waiting_entries_is_fine() {
        let n = 200_000;
        let edges = (0..n).map(|e| (e, vec![if e + 1 == n { e - 1 } else { e + 1 }]));
        assert_eq!(bottoms(&edges.collect()), [BTreeSet::from([n - 2, n - 1])]);
    }

    fn h(n: u8) -> Hash {
        Hash([n; 32])
    }

    /// Root, then each listed node hangs directly off the root.
    fn star(author: Vec<u8>, removes: Vec<Option<u8>>) -> Toy {
        let mut graph = CausalGraph::new();
        graph.insert(h(0), &[]).unwrap();
        for i in 1..author.len() {
            graph.insert(h(i as u8), &[h(0)]).unwrap();
        }
        let fail = vec![false; author.len()];
        Toy {
            graph,
            author,
            removes,
            fail,
        }
    }

    #[test]
    fn unattacked_entries_are_in() {
        let toy = star(vec![0, 1, 2], vec![None, None, None]);
        let l = run(&toy.graph, &toy);
        assert!((0..3).all(|i| l.label(i) == Some(&Label::In)));
    }

    #[test]
    fn concurrent_removal_knocks_out() {
        // Node 1 (author 1) removes author 2; node 2 (author 2) acts
        // concurrently.
        let toy = star(vec![0, 1, 2], vec![None, Some(2), None]);
        let l = run(&toy.graph, &toy);
        assert_eq!(l.label(1), Some(&Label::In));
        assert_eq!(l.label(2), Some(&Label::Out("concurrent removal")));
    }

    #[test]
    fn mutual_removal_is_contested() {
        let toy = star(vec![0, 1, 2], vec![None, Some(2), Some(1)]);
        let l = run(&toy.graph, &toy);
        assert_eq!(l.label(1), Some(&Label::Contested));
        assert_eq!(l.label(2), Some(&Label::Contested));
    }

    #[test]
    fn invalid_remover_does_not_attack() {
        // 1 removes 2 but fails its own check; 2 removes 3; 3 acts.
        let mut toy = star(vec![0, 1, 2, 3], vec![None, Some(2), Some(3), None]);
        toy.fail[1] = true;
        let l = run(&toy.graph, &toy);
        assert_eq!(l.label(1), Some(&Label::Out("check")));
        assert_eq!(l.label(2), Some(&Label::In));
        assert_eq!(l.label(3), Some(&Label::Out("concurrent removal")));
    }

    #[test]
    fn removal_chain_is_grounded() {
        // 1 removes 2, 2 removes 3, 3 acts: 1 stands, so 2 is out, so 3's
        // action stands.
        let toy = star(vec![0, 1, 2, 3], vec![None, Some(2), Some(3), None]);
        let l = run(&toy.graph, &toy);
        assert_eq!(l.label(1), Some(&Label::In));
        assert_eq!(l.label(2), Some(&Label::Out("concurrent removal")));
        assert_eq!(l.label(3), Some(&Label::In));
    }
}
