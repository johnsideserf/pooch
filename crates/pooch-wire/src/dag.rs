//! Causal graph over entry IDs (protocol-outline §5.3).
//!
//! "A happened before B" means A is reachable from B through `parents`.
//! Otherwise two distinct entries are concurrent. This module stores that
//! relation for one log: nodes are added once their parents are present, so
//! insertion order is always a topological order, and each node keeps the
//! full set of its strict ancestors as a bitset.
//!
//! Node indices are local to one graph and depend on the order entries
//! arrived in. **Nothing that decides an outcome may depend on an index**:
//! callers break ties by entry ID (or, for display only, by `ts`). The
//! indices only make set operations cheap.
//!
//! Memory is O(n²) bits per log, which is fine for spike-sized logs (a few
//! thousand entries). Checkpoints (§6) bound this later.

use std::cmp::Reverse;
use std::collections::{BinaryHeap, HashMap};

use crate::EntryId;

/// A fixed-universe bitset over node indices.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct BitSet {
    words: Vec<u64>,
}

impl BitSet {
    /// Adds `i`.
    pub fn insert(&mut self, i: usize) {
        let w = i / 64;
        if self.words.len() <= w {
            self.words.resize(w + 1, 0);
        }
        self.words[w] |= 1 << (i % 64);
    }

    /// True if `i` is in the set.
    pub fn contains(&self, i: usize) -> bool {
        self.words
            .get(i / 64)
            .is_some_and(|w| w & (1 << (i % 64)) != 0)
    }

    /// Adds every member of `other`.
    pub fn union_with(&mut self, other: &BitSet) {
        if self.words.len() < other.words.len() {
            self.words.resize(other.words.len(), 0);
        }
        for (a, b) in self.words.iter_mut().zip(&other.words) {
            *a |= b;
        }
    }

    /// True if every member of `self` is in `other`.
    pub fn is_subset(&self, other: &BitSet) -> bool {
        self.words.iter().enumerate().all(|(i, w)| {
            let o = other.words.get(i).copied().unwrap_or(0);
            w & !o == 0
        })
    }

    /// Members in ascending index order.
    pub fn iter(&self) -> impl Iterator<Item = usize> + '_ {
        self.words.iter().enumerate().flat_map(|(wi, &w)| {
            (0..64)
                .filter(move |b| w & (1 << b) != 0)
                .map(move |b| wi * 64 + b)
        })
    }

    /// Number of members.
    pub fn len(&self) -> usize {
        self.words.iter().map(|w| w.count_ones() as usize).sum()
    }

    /// True if empty.
    pub fn is_empty(&self) -> bool {
        self.words.iter().all(|w| *w == 0)
    }
}

/// Parents that a node referred to but the graph does not have yet.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MissingParents(pub Vec<EntryId>);

/// The causal graph of one log.
#[derive(Clone, Debug, Default)]
pub struct CausalGraph {
    ids: Vec<EntryId>,
    index: HashMap<EntryId, usize>,
    parents: Vec<Vec<usize>>,
    children: Vec<Vec<usize>>,
    ancestors: Vec<BitSet>,
}

impl CausalGraph {
    /// An empty graph.
    pub fn new() -> CausalGraph {
        CausalGraph::default()
    }

    /// Adds a node. Every parent must already be present; otherwise the
    /// missing ones are returned (sorted) and nothing changes. Adding a
    /// known ID again returns its index.
    pub fn insert(&mut self, id: EntryId, parents: &[EntryId]) -> Result<usize, MissingParents> {
        if let Some(&i) = self.index.get(&id) {
            return Ok(i);
        }
        let mut missing: Vec<EntryId> = parents
            .iter()
            .filter(|p| !self.index.contains_key(p))
            .copied()
            .collect();
        if !missing.is_empty() {
            missing.sort();
            missing.dedup();
            return Err(MissingParents(missing));
        }
        let i = self.ids.len();
        let mut anc = BitSet::default();
        let mut ps = Vec::with_capacity(parents.len());
        for p in parents {
            let pi = self.index[p];
            if !ps.contains(&pi) {
                ps.push(pi);
                anc.insert(pi);
                anc.union_with(&self.ancestors[pi]);
                self.children[pi].push(i);
            }
        }
        self.ids.push(id);
        self.index.insert(id, i);
        self.parents.push(ps);
        self.children.push(Vec::new());
        self.ancestors.push(anc);
        Ok(i)
    }

    /// Number of nodes.
    pub fn len(&self) -> usize {
        self.ids.len()
    }

    /// True if there are no nodes.
    pub fn is_empty(&self) -> bool {
        self.ids.is_empty()
    }

    /// Index of an entry, if present.
    pub fn idx(&self, id: &EntryId) -> Option<usize> {
        self.index.get(id).copied()
    }

    /// Entry ID of a node.
    pub fn id(&self, i: usize) -> EntryId {
        self.ids[i]
    }

    /// True if the entry is in the graph.
    pub fn contains(&self, id: &EntryId) -> bool {
        self.index.contains_key(id)
    }

    /// Direct parents of a node.
    pub fn parents(&self, i: usize) -> &[usize] {
        &self.parents[i]
    }

    /// Strict ancestors of a node (its causal past).
    pub fn past(&self, i: usize) -> &BitSet {
        &self.ancestors[i]
    }

    /// True if `a` happened before `b` (strictly).
    pub fn before(&self, a: usize, b: usize) -> bool {
        self.ancestors[b].contains(a)
    }

    /// True if `a` and `b` are distinct and neither happened before the
    /// other.
    pub fn concurrent(&self, a: usize, b: usize) -> bool {
        a != b && !self.before(a, b) && !self.before(b, a)
    }

    /// A frontier's closure: the frontier nodes plus all their ancestors.
    /// A long list of nodes that are each other's ancestors costs no more
    /// than the last of them.
    pub fn closure(&self, frontier: &[usize]) -> BitSet {
        let mut set = BitSet::default();
        // Ancestors have lower indices.
        let mut last_first = frontier.to_vec();
        last_first.sort_unstable_by(|a, b| b.cmp(a));
        for f in last_first {
            if !set.contains(f) {
                set.insert(f);
                set.union_with(&self.ancestors[f]);
            }
        }
        set
    }

    /// Whether none of `nodes` is an ancestor of another one, as is so of
    /// the heads of any log at any time.
    pub fn are_apart(&self, nodes: &[usize]) -> bool {
        let mut below = BitSet::default();
        let mut last_first = nodes.to_vec();
        last_first.sort_unstable_by(|a, b| b.cmp(a));
        last_first.into_iter().all(|n| {
            let apart = !below.contains(n);
            below.union_with(&self.ancestors[n]);
            apart
        })
    }

    /// Closure of a frontier given as entry IDs. Unknown IDs are ignored;
    /// callers check presence first.
    pub fn closure_of_ids(&self, frontier: &[EntryId]) -> BitSet {
        let idx: Vec<usize> = frontier.iter().filter_map(|id| self.idx(id)).collect();
        self.closure(&idx)
    }

    /// Nodes with no children, sorted by entry ID.
    pub fn heads(&self) -> Vec<EntryId> {
        let mut h: Vec<EntryId> = (0..self.len())
            .filter(|&i| self.children[i].is_empty())
            .map(|i| self.ids[i])
            .collect();
        h.sort();
        h
    }

    /// A deterministic topological order: among the nodes whose parents are
    /// all placed, the one with the smallest `key` goes next. With a key
    /// that ends in the entry ID, the result depends only on the graph, not
    /// on insertion order.
    pub fn topo_order_by<K: Ord>(&self, key: impl Fn(usize) -> K) -> Vec<usize> {
        let n = self.len();
        let mut waiting: Vec<usize> = self.parents.iter().map(Vec::len).collect();
        let mut ready: BinaryHeap<Reverse<(K, usize)>> = BinaryHeap::new();
        for (i, &w) in waiting.iter().enumerate() {
            if w == 0 {
                ready.push(Reverse((key(i), i)));
            }
        }
        let mut out = Vec::with_capacity(n);
        while let Some(Reverse((_, i))) = ready.pop() {
            out.push(i);
            for &c in &self.children[i] {
                waiting[c] -= 1;
                if waiting[c] == 0 {
                    ready.push(Reverse((key(c), c)));
                }
            }
        }
        out
    }

    /// Topological order with ties broken by entry ID only.
    pub fn canonical_order(&self) -> Vec<usize> {
        self.topo_order_by(|i| self.ids[i])
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pooch_crypto::Hash;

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
}
