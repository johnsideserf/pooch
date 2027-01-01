//! Causal graphs over entry IDs (protocol-outline §5.3).
//!
//! "A happened before B" means A is reachable from B through `parents`.
//! Otherwise two distinct entries are concurrent. Nodes are added once their
//! parents are present, so insertion order is always a topological order.
//!
//! - [`LogGraph`] is for logs that can get long: channels, threads and the
//!   key log. What it keeps grows with the number of entries and what they
//!   cite, whatever anybody writes.
//! - [`CausalGraph`] is for the membership log, where the rules ask about
//!   everything before an entry all the time. It keeps that for each, in
//!   pieces that they share (the `past` module). That grows with the entries,
//!   also with many lines side by side; only entries tied together at random
//!   on purpose still take room that grows with their square (25 MB for
//!   20,000).
//!
//! Node indices are local to one graph and depend on the order entries
//! arrived in. **Nothing that decides an outcome may depend on an index**:
//! callers break ties by entry ID (or, for display only, by `ts`). The
//! indices only make set operations cheap.

use std::cmp::Reverse;
use std::collections::{BTreeSet, BinaryHeap, HashMap, HashSet};
use std::ops::Deref;

use crate::EntryId;

mod list;
mod past;
mod told;

pub use list::NodeList;
use past::Pasts;
pub use past::{Nodes, Past};
use told::Told;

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

    /// The first number from `from` on that is not in the set.
    fn first_missing(&self, from: usize) -> usize {
        let word = |w: usize| self.words.get(w).copied().unwrap_or(0);
        let mut at = from / 64;
        let mut free = !word(at) & (u64::MAX << (from % 64));
        while free == 0 {
            at += 1;
            free = !word(at);
        }
        at * 64 + free.trailing_zeros() as usize
    }

    /// Adds every number below `end`.
    fn insert_below(&mut self, end: usize) {
        if self.words.len() < end.div_ceil(64) {
            self.words.resize(end.div_ceil(64), 0);
        }
        self.words[..end / 64].fill(u64::MAX);
        if !end.is_multiple_of(64) {
            self.words[end / 64] |= (1 << (end % 64)) - 1;
        }
    }

    /// Members in ascending index order.
    pub fn iter(&self) -> impl Iterator<Item = usize> + '_ {
        self.words.iter().enumerate().flat_map(|(wi, &w)| {
            std::iter::successors(Some(w), |w| Some(w & w.wrapping_sub(1)))
                .take_while(|w| *w != 0)
                .map(move |w| wi * 64 + w.trailing_zeros() as usize)
        })
    }

    /// Takes `i` out.
    pub fn remove(&mut self, i: usize) {
        if let Some(w) = self.words.get_mut(i / 64) {
            *w &= !(1 << (i % 64));
        }
    }

    /// The highest member.
    pub fn last(&self) -> Option<usize> {
        let wi = self.words.iter().rposition(|w| *w != 0)?;
        Some(wi * 64 + self.words[wi].ilog2() as usize)
    }

    /// Leaves only the members that are in `other` too.
    pub fn keep_in(&mut self, other: &BitSet) {
        for (i, w) in self.words.iter_mut().enumerate() {
            *w &= other.word(i);
        }
    }

    /// Takes every member of `other` out.
    pub fn take_out(&mut self, other: &BitSet) {
        for (a, b) in self.words.iter_mut().zip(&other.words) {
            *a &= !b;
        }
    }

    fn word(&self, i: usize) -> u64 {
        self.words.get(i).copied().unwrap_or(0)
    }

    /// Every member is below this.
    fn end(&self) -> usize {
        64 * self.words.len()
    }

    /// True if none of these words has a member.
    fn lacks(&self, start: usize, words: usize) -> bool {
        (start..start + words).all(|i| self.word(i) == 0)
    }

    fn mask_word(&mut self, i: usize, mask: u64) {
        if let Some(w) = self.words.get_mut(i) {
            *w &= mask;
        }
    }

    fn add_word(&mut self, i: usize, bits: u64) {
        if bits != 0 {
            if self.words.len() <= i {
                self.words.resize(i + 1, 0);
            }
            self.words[i] |= bits;
        }
    }

    /// Number of members.
    pub fn len(&self) -> usize {
        self.words.iter().map(|w| w.count_ones() as usize).sum()
    }

    /// The memory it takes.
    pub fn bytes(&self) -> usize {
        8 * self.words.len()
    }

    /// True if empty.
    pub fn is_empty(&self) -> bool {
        self.words.iter().all(|w| *w == 0)
    }
}

/// Parents that a node referred to but the graph does not have yet.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MissingParents(pub Vec<EntryId>);

/// The causal graph of a log that can get long.
///
/// For each entry it keeps one number, `full`: every node below that is in
/// the entry's past. Honest apps cite all the heads they know, so what an
/// entry misses is what others wrote at the same moment, and nearly every
/// question is answered by that number. For the rest the parents are walked,
/// no further down than the question or `full` needs. That gives the right
/// answer for any log: nothing is assumed about who wrote what, how a device
/// numbers its entries or whether it forks.
///
/// Somebody who never cites the others makes walks through their own entries
/// long. That costs time (a fraction of a millisecond for 100,000 of them),
/// never memory. Many such questions at once go through
/// [`LogGraph::latest`], which answers 64 with one walk.
#[derive(Clone, Debug, Default)]
pub struct LogGraph {
    ids: Vec<EntryId>,
    index: HashMap<EntryId, u32>,
    /// The parents of all nodes, one node after the other.
    parents: Vec<u32>,
    /// Where those of each node end.
    ends: Vec<usize>,
    /// Every node below this one is in the node's past.
    full: Vec<u32>,
    /// Nodes of which `full` may be too low.
    unsure: BitSet,
    /// How many nodes there have to be until adding one may take long again.
    next_long: usize,
    heads: BTreeSet<EntryId>,
    told: Told,
}

/// Steps that finding out a node's `full` may take. Among honest entries it
/// is nearly always a handful. A hundred people who write at once need
/// 10,000, and somebody who means harm can make it millions, for each of
/// their entries and each time that the log is loaded. So a longer search
/// happens only once in as many entries as pay for it with [`FEW`] each;
/// whoever builds on one that was cut short tries again.
const FEW: usize = if cfg!(test) { 6 } else { 300 };
/// The most for one of the longer ones.
const MANY: usize = if cfg!(test) { 40 } else { 1_000_000 };

/// Part of a set of nodes: those from 64 times `base` on.
struct Part {
    base: usize,
    set: BitSet,
}

impl Part {
    fn insert(&mut self, i: usize) {
        if let Some(i) = i.checked_sub(self.base * 64) {
            self.set.insert(i);
        }
    }

    fn contains(&self, i: usize) -> bool {
        i.checked_sub(self.base * 64)
            .is_some_and(|i| self.set.contains(i))
    }

    fn first_missing(&self, from: usize) -> usize {
        self.base * 64 + self.set.first_missing(from - self.base * 64)
    }
}

impl LogGraph {
    /// An empty graph.
    pub fn new() -> LogGraph {
        LogGraph::default()
    }

    /// Adds a node. Every parent must already be present; otherwise the
    /// missing ones are returned (sorted) and nothing changes. Adding a
    /// known ID again returns its index.
    pub fn insert(&mut self, id: EntryId, parents: &[EntryId]) -> Result<usize, MissingParents> {
        if let Some(i) = self.idx(&id) {
            return Ok(i);
        }
        let ps = self.find(parents)?;
        let (full, sure) = self.full_from(&ps);
        if !sure {
            self.unsure.insert(self.len());
        }
        Ok(self.push(id, &ps, full))
    }

    /// The parents by index, each once.
    fn find(&self, parents: &[EntryId]) -> Result<Vec<usize>, MissingParents> {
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
        let mut ps: Vec<usize> = Vec::with_capacity(parents.len());
        for p in parents {
            ps.extend(self.idx(p).filter(|p| !ps.contains(p)));
        }
        Ok(ps)
    }

    fn push(&mut self, id: EntryId, parents: &[usize], full: usize) -> usize {
        let i = self.ids.len();
        for &p in parents {
            self.heads.remove(&self.ids[p]);
        }
        self.full.push(small(full));
        self.parents.extend(parents.iter().map(|&p| small(p)));
        self.ends.push(self.parents.len());
        self.ids.push(id);
        self.index.insert(id, small(i));
        self.heads.insert(id);
        i
    }

    /// A node such that a new one with these parents has all below it in
    /// its past, and whether it is the first that isn't. If that takes too
    /// long to find out, it may be one before that: every answer stays
    /// right, some take longer.
    fn full_from(&mut self, parents: &[usize]) -> (usize, bool) {
        let full = parents.iter().map(|&p| self.full(p)).max().unwrap_or(0);
        // Is that one known after all, by itself or through a parent that
        // lacks something earlier, or of which it isn't sure?
        let known = |&p: &usize| {
            p == full || (p > full && (self.full(p) < full || self.unsure.contains(p)))
        };
        if !parents.iter().any(known) {
            return (full, true);
        }
        if parents == [full] {
            return (full + 1, true);
        }
        let (mut past, mut left) = self.walk(parents, full, FEW);
        if left.is_none() && self.len() >= self.next_long {
            (past, left) = self.walk(parents, full, MANY);
            self.next_long = self.len() + (MANY - left.unwrap_or(0)) / FEW;
        }
        parents.iter().for_each(|&p| past.insert(p));
        (past.first_missing(full), left.is_some())
    }

    /// Everything before one of `nodes`, without those `nodes` that aren't
    /// before another. What is below `from` may be left out.
    fn past_of(&self, nodes: &[usize], from: usize) -> Part {
        self.walk(nodes, from, usize::MAX).0
    }

    /// [`LogGraph::past_of`] in at most so many steps, and how many were
    /// left. `None`: there were too few, and some may be missing.
    fn walk(&self, nodes: &[usize], from: usize, mut steps: usize) -> (Part, Option<usize>) {
        let mut past = Part {
            base: from / 64,
            set: BitSet::default(),
        };
        // All below `full` is in the past. The walk needn't go there.
        let mut full = 0;
        let mut visit = |n: usize, past: &mut Part, steps: &mut usize| {
            let parents = self.parents_of(n);
            *steps = steps.checked_sub(1 + parents.len())?;
            full = full.max(self.full(n));
            for &p in parents {
                if p as usize >= full.max(from) {
                    past.insert(p as usize);
                }
            }
            Some(full)
        };
        // (The highest first, so that the set grows only once.)
        let mut nodes = nodes.to_vec();
        nodes.sort_unstable_by(|a, b| b.cmp(a));
        let mut known = Some(0);
        for n in nodes {
            known = known.and_then(|_| visit(n, &mut past, &mut steps));
        }
        // From the top down: whatever is before a node is below it.
        let mut w = past.set.words.len();
        while let Some(full) = known
            && w > (full.max(from) / 64).saturating_sub(past.base)
        {
            w -= 1;
            let mut below = u64::MAX;
            while known.is_some() && past.set.words[w] & below != 0 {
                let bit = (past.set.words[w] & below).ilog2();
                below = (1 << bit) - 1;
                let n = (past.base + w) * 64 + bit as usize;
                known = visit(n, &mut past, &mut steps);
            }
            match steps.checked_sub(1) {
                Some(left) => steps = left,
                None => known = None,
            }
        }
        let below = known.unwrap_or(0).saturating_sub(past.base * 64);
        past.set.insert_below(below);
        (past, known.map(|_| steps))
    }

    fn full(&self, i: usize) -> usize {
        self.full[i] as usize
    }

    fn parents_of(&self, i: usize) -> &[u32] {
        let start = i.checked_sub(1).map_or(0, |before| self.ends[before]);
        &self.parents[start..self.ends[i]]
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
        self.index.get(id).map(|&i| i as usize)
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
    pub fn parents(&self, i: usize) -> impl Iterator<Item = usize> + '_ {
        self.parents_of(i).iter().map(|&p| p as usize)
    }

    /// True if `a` happened before `b` (strictly).
    pub fn before(&self, a: usize, b: usize) -> bool {
        self.before_any(a, &[b])
    }

    /// True if `a` happened before one of `nodes`.
    pub fn before_any(&self, a: usize, nodes: &[usize]) -> bool {
        nodes.iter().any(|&n| a < self.full(n)) || {
            let later: Vec<usize> = nodes.iter().copied().filter(|&n| n > a).collect();
            !later.is_empty() && self.past_of(&later, a).contains(a)
        }
    }

    /// Which of these pairs are in order: the first before the second.
    pub fn in_order(&self, pairs: &[(usize, usize)]) -> HashSet<(usize, usize)> {
        let groups: Vec<Vec<usize>> = pairs.iter().map(|&(a, b)| vec![a, b]).collect();
        let with_latest = pairs.iter().zip(self.latest(groups));
        with_latest
            .filter(|(p, latest)| !latest.contains(&p.0))
            .map(|(p, _)| *p)
            .collect()
    }

    /// Of each group, the nodes that didn't happen before another one of
    /// the group.
    pub fn latest(&self, mut groups: Vec<Vec<usize>>) -> Vec<Vec<usize>> {
        for g in &mut groups {
            let full = g.iter().map(|&n| self.full(n)).max().unwrap_or(0);
            g.retain(|&n| n >= full);
        }
        // Those that only a walk can tell, 64 at a time. Somebody can bring
        // it to thousands of walks, so then on several threads, and once:
        // the answers never change.
        let mut open: Vec<&mut Vec<usize>> = groups.iter_mut().filter(|g| g.len() > 1).collect();
        if open.is_empty() {
            return groups;
        }
        self.told.answer(&mut open);
        open.sort_unstable_by_key(|g| g.iter().min().copied());
        let asked: Vec<Vec<usize>> = open.iter().map(|g| g.to_vec()).collect();
        let cores = std::thread::available_parallelism().map_or(1, usize::from);
        let threads = cores.min(8).min(open.len() / 512).max(1);
        let part = open.len().div_ceil(threads).next_multiple_of(64).max(64);
        std::thread::scope(|s| {
            let mut parts = open.chunks_mut(part);
            let first = parts.next();
            for p in parts {
                s.spawn(|| p.chunks_mut(64).for_each(|some| self.settle(some)));
            }
            first
                .into_iter()
                .flat_map(|p| p.chunks_mut(64))
                .for_each(|some| self.settle(some));
        });
        let latest = open.iter().map(|g| g.as_slice());
        self.told.keep(asked.into_iter().zip(latest));
        groups
    }

    /// [`LogGraph::latest`] for at most 64 groups.
    fn settle(&self, some: &mut [&mut Vec<usize>]) {
        let all = || some.iter().flat_map(|g| g.iter().copied());
        let (Some(first), Some(last)) = (all().min(), all().max()) else {
            return;
        };
        // Each group has one bit: whether a node is in it, or before one
        // that is.
        let mut of = vec![0u64; last + 1 - first];
        let mut before = of.clone();
        for (bit, g) in some.iter().enumerate() {
            g.iter().for_each(|&n| of[n - first] |= 1 << bit);
        }
        for n in (first..=last).rev() {
            let known = of[n - first] | before[n - first];
            if known != 0 {
                for &p in self.parents_of(n) {
                    if let Some(p) = (p as usize).checked_sub(first) {
                        before[p] |= known;
                    }
                }
            }
        }
        for (bit, g) in some.iter_mut().enumerate() {
            g.retain(|&n| before[n - first] & (1 << bit) == 0);
        }
    }

    /// How many bytes the answers take that are kept for this log.
    pub fn kept_bytes(&self) -> usize {
        self.told.bytes()
    }

    /// Whether none of `nodes` is an ancestor of another one, as is so of
    /// the heads of any log at any time.
    pub fn are_apart(&self, nodes: &[usize]) -> bool {
        self.latest(vec![nodes.to_vec()])[0].len() == nodes.len()
    }

    /// A frontier's closure: the frontier nodes plus all their ancestors.
    pub fn closure(&self, frontier: &[usize]) -> BitSet {
        let mut set = self.past_of(frontier, 0).set;
        frontier.iter().for_each(|&f| set.insert(f));
        set
    }

    /// Closure of a frontier given as entry IDs. Unknown IDs are ignored;
    /// callers check presence first.
    pub fn closure_of_ids(&self, frontier: &[EntryId]) -> BitSet {
        let idx: Vec<usize> = frontier.iter().filter_map(|id| self.idx(id)).collect();
        self.closure(&idx)
    }

    /// Nodes that no other cites, sorted by entry ID.
    pub fn heads(&self) -> Vec<EntryId> {
        self.heads.iter().copied().collect()
    }

    /// A deterministic topological order: among the nodes whose parents are
    /// all placed, the one with the smallest `key` goes next. With a key
    /// that ends in the entry ID, the result depends only on the graph, not
    /// on insertion order.
    pub fn topo_order_by<K: Ord>(&self, key: impl Fn(usize) -> K) -> Vec<usize> {
        let n = self.len();
        // Every node's children, one node after the other.
        let mut starts = vec![0; n + 1];
        self.parents
            .iter()
            .for_each(|&p| starts[p as usize + 1] += 1);
        for i in 0..n {
            starts[i + 1] += starts[i];
        }
        let (mut children, mut next) = (vec![0; self.parents.len()], starts.clone());
        for i in 0..n {
            for p in self.parents(i) {
                children[next[p]] = i;
                next[p] += 1;
            }
        }
        let mut waiting: Vec<usize> = (0..n).map(|i| self.parents_of(i).len()).collect();
        let mut ready: BinaryHeap<Reverse<(K, usize)>> = BinaryHeap::new();
        for (i, &w) in waiting.iter().enumerate() {
            if w == 0 {
                ready.push(Reverse((key(i), i)));
            }
        }
        let mut out = Vec::with_capacity(n);
        while let Some(Reverse((_, i))) = ready.pop() {
            out.push(i);
            for &c in &children[starts[i]..starts[i + 1]] {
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

/// Four bytes for a node instead of eight: a log of four billion entries
/// fits into no memory.
fn small(i: usize) -> u32 {
    u32::try_from(i).expect("fewer than four billion entries in a log")
}

/// The causal graph of the membership log: a [`LogGraph`] that also keeps
/// everything before each entry.
#[derive(Clone, Debug, Default)]
pub struct CausalGraph {
    log: LogGraph,
    pasts: Pasts,
}

impl Deref for CausalGraph {
    type Target = LogGraph;

    fn deref(&self) -> &LogGraph {
        &self.log
    }
}

impl CausalGraph {
    /// An empty graph.
    pub fn new() -> CausalGraph {
        CausalGraph::default()
    }

    /// Adds a node, as [`LogGraph::insert`] does.
    pub fn insert(&mut self, id: EntryId, parents: &[EntryId]) -> Result<usize, MissingParents> {
        if let Some(i) = self.log.idx(&id) {
            return Ok(i);
        }
        let parents = self.log.find(parents)?;
        let full = self.pasts.push(&parents);
        Ok(self.log.push(id, &parents, full))
    }

    /// How much memory it takes to keep what was before each entry.
    pub fn bytes(&self) -> usize {
        self.pasts.bytes()
    }

    /// Strict ancestors of a node (its causal past).
    pub fn past(&self, i: usize) -> Past<'_> {
        self.pasts.of(i)
    }

    /// [`LogGraph::closure`], from the sets.
    pub fn closure(&self, frontier: &[usize]) -> BitSet {
        let mut set = BitSet::default();
        // The latest first: what it has seen is there already.
        let mut frontier = frontier.to_vec();
        frontier.sort_unstable_by(|a, b| b.cmp(a));
        for f in frontier {
            if !set.contains(f) {
                set.insert(f);
                self.past(f).add_to(&mut set);
            }
        }
        set
    }

    /// [`LogGraph::closure_of_ids`], from the sets.
    pub fn closure_of_ids(&self, frontier: &[EntryId]) -> BitSet {
        let idx: Vec<usize> = frontier.iter().filter_map(|id| self.idx(id)).collect();
        self.closure(&idx)
    }

    /// True if `a` happened before `b` (strictly).
    pub fn before(&self, a: usize, b: usize) -> bool {
        self.past(b).contains(a)
    }

    /// True if `a` and `b` are distinct and neither happened before the
    /// other.
    pub fn concurrent(&self, a: usize, b: usize) -> bool {
        // (Nothing is before what came in earlier.)
        a != b && !self.before(a.min(b), a.max(b))
    }
}

#[cfg(test)]
mod tests;
