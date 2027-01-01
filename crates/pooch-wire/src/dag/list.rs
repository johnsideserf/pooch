//! Nodes of the membership log that have something in common, such as every
//! entry about one person.
//!
//! Nearly always these are a few, and are looked at one by one. Somebody can
//! make them thousands, and then ask about them thousands of times. So a long
//! list is also kept as a set, and questions about it go through 64 at once.

use std::sync::OnceLock;

use super::past::last_common;
use super::{BitSet, CausalGraph, Nodes};

/// Nodes with something in common, the earliest first.
#[derive(Clone, Debug, Default)]
pub struct NodeList {
    nodes: Vec<usize>,
    /// The same as a set, if they are many.
    bits: Option<BitSet>,
    /// See [`NodeList::apart`]. Of the list as it is.
    seen: OnceLock<BitSet>,
    /// Those that have seen another one of the list. The same.
    builds: OnceLock<BitSet>,
}

impl NodeList {
    /// Adds a node that is higher than all here. With `many` or more it is
    /// a long list.
    pub fn push(&mut self, i: usize, many: usize) {
        self.nodes.push(i);
        self.seen = OnceLock::new();
        self.builds = OnceLock::new();
        if let Some(b) = &mut self.bits {
            b.insert(i);
        } else if self.nodes.len() >= many {
            self.bits = Some(self.nodes.iter().copied().collect());
        }
    }

    /// The nodes, in order.
    pub fn nodes(&self) -> &[usize] {
        &self.nodes
    }

    /// The nodes as a set, if this is a long list.
    pub fn bits(&self) -> Option<&BitSet> {
        self.bits.as_ref()
    }

    /// The highest one that is in `past` and in `among`.
    pub fn last_in(&self, past: &impl Nodes, among: &BitSet) -> Option<usize> {
        if let Some(b) = &self.bits {
            return past.last_with(&[b, among]);
        }
        let mut all = self.nodes.iter().rev().copied();
        all.find(|&i| among.contains(i) && past.has(i))
    }

    /// One that is in `among` and that neither happened before `n` nor
    /// after it: the highest of them.
    pub fn apart(&self, graph: &CausalGraph, n: usize, among: &BitSet) -> Option<usize> {
        let Some(b) = &self.bits else {
            let mut all = self.nodes.iter().rev().copied();
            return all.find(|&i| among.contains(i) && graph.concurrent(i, n));
        };
        self.apart_in(graph, n, &[b, among])
    }

    /// The same for a part of a long list: what all of `sets` have. They
    /// must have nothing that isn't in the list.
    pub fn apart_in(&self, graph: &CausalGraph, n: usize, sets: &[&BitSet]) -> Option<usize> {
        // Those that came in later: `n` isn't in their past. There is no
        // set of what is after a node, so they are asked one by one, unless
        // it is known that every one of the list that came later has seen
        // `n`.
        let mut end = usize::MAX;
        let known = self.seen.get().is_some_and(|all| all.contains(n));
        for asked in 0.. {
            if known {
                break;
            }
            let Some(later) = graph.last_among(sets, end).filter(|&l| l > n) else {
                break;
            };
            if !graph.before(n, later) {
                return Some(later);
            }
            if asked == 8 && self.all_later_saw(graph).contains(n) {
                break;
            }
            end = later;
        }
        graph.past(n).last_of(sets, n, false)
    }

    /// The nodes of the log that every one of the list that came in later
    /// has seen.
    fn all_later_saw(&self, graph: &CausalGraph) -> &BitSet {
        self.seen.get_or_init(|| {
            let mut all: BitSet = (0..graph.len()).collect();
            for &i in &self.nodes {
                graph.past(i).keep_below(&mut all, i);
            }
            all
        })
    }

    /// Those that are in `past` and in `among`, but for the ones that
    /// another one of these builds on. The highest first.
    pub fn latest(&self, graph: &CausalGraph, past: &impl Nodes, among: &BitSet) -> Vec<usize> {
        if self.bits.is_none() {
            let mut out: Vec<usize> = Vec::new();
            for &i in self.nodes.iter().rev() {
                if among.contains(i)
                    && past.has(i)
                    && !out.iter().any(|&later| graph.before(i, later))
                {
                    out.push(i);
                }
            }
            return out;
        }
        // Nearly always the last one has seen all the others.
        match self.last_in(past, among) {
            None => Vec::new(),
            Some(last) if self.saw_all(graph, last, among) => vec![last],
            _ => {
                let all = self.latest_set(graph, past, among, None);
                let mut all: Vec<usize> = all.iter().collect();
                all.reverse();
                all
            }
        }
    }

    /// Whether `last` has seen all of these that are in `among` and lower.
    pub fn saw_all(&self, graph: &CausalGraph, last: usize, among: &BitSet) -> bool {
        let Some(b) = &self.bits else {
            let lower = self.nodes.iter().take_while(|&&i| i < last);
            let mut lower = lower.filter(|i| among.contains(**i));
            return lower.all(|&i| graph.before(i, last));
        };
        let past = graph.past(last);
        past.last_of(&[b, among], last, false).is_none()
    }

    /// The same as [`NodeList::latest`], as a set. `earlier` is what this
    /// gave for the past of a node that is in `past`, with the same `among`
    /// as far as that goes: then only what came since is looked at.
    pub fn latest_set(
        &self,
        graph: &CausalGraph,
        past: &impl Nodes,
        among: &BitSet,
        earlier: Option<(usize, BitSet)>,
    ) -> BitSet {
        let mut new = match &self.bits {
            Some(b) => b.clone(),
            None => self.nodes.iter().copied().collect(),
        };
        new.keep_in(among);
        past.narrow(&mut new);
        let mut out = BitSet::default();
        if let Some((node, then)) = earlier {
            graph.past(node).take_from(&mut new);
            out = then;
        }
        // Whatever one of the new ones builds on isn't among the latest.
        // Most have seen none of the others and needn't be asked.
        let builds = self.builds.get_or_init(|| {
            let any = |i: &usize| {
                let past = graph.past(*i);
                match &self.bits {
                    Some(b) => past.last_with(&[b]).is_some(),
                    None => self.nodes.iter().any(|&a| past.contains(a)),
                }
            };
            self.nodes.iter().copied().filter(any).collect()
        });
        let mut end = usize::MAX;
        while let Some(i) = last_common(&[&new, builds], end) {
            graph.past(i).take_from(&mut new);
            graph.past(i).take_from(&mut out);
            end = i;
        }
        out.union_with(&new);
        out
    }
}

impl CausalGraph {
    /// The highest node below `end` that all of `sets` have.
    fn last_among(&self, sets: &[&BitSet], end: usize) -> Option<usize> {
        last_common(sets, end)
    }
}

impl FromIterator<usize> for BitSet {
    fn from_iter<I: IntoIterator<Item = usize>>(nodes: I) -> BitSet {
        let mut set = BitSet::default();
        nodes.into_iter().for_each(|i| set.insert(i));
        set
    }
}
