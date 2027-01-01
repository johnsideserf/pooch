//! From who attacks whom to a verdict for each entry: a deterministic
//! labelling engine for "strong removal" rules.
//!
//! The rules ([`crate::resolver`]) are an *attack graph* over the entries.
//! The engine labels every entry `In`, `Contested` or `Out(reason)`:
//!
//! 1. [`Resolution::check`] looks only at the causal past (signer valid,
//!    author has the role, ...). It runs once every entry in the past that
//!    it can depend on is labelled, and returns the entry's facts (rank,
//!    target, effect) or a reason to reject it.
//! 2. [`Resolution::attacker`] finds a concurrent entry that attacks this
//!    one, or could, as far as its own facts aren't known.
//!
//! ## The algorithm
//!
//! What is void from the start (it wasn't signed by a device of its author,
//! or the owner declared it void) is `Out` before anything else, and plays
//! no part in what follows. Until every other entry is labelled:
//!
//! - **Propagate.** An entry whose past is labelled gets its facts (or is
//!   `Out` if `check` fails). It is `Out` as soon as one effective (`In` or
//!   `Contested`) entry attacks it, and `In` once none can attack it any
//!   more. If neither is known yet, it waits for one of those that stand in
//!   the way, and is looked at again when something is known of that one.
//! - **Break cycles.** If nothing moves, every unlabelled entry is waiting
//!   on another unlabelled entry, so the "waits on" graph has cycles. Take
//!   a *bottom* strongly connected component (one that waits on nothing
//!   outside itself):
//!   - what is void however the cycle comes out is `Out`
//!     ([`Resolution::void_either_way`]), and the rest is looked at again;
//!   - if every member already has facts, every edge inside is a real
//!     attack between removals of equal rank: a **mutual removal**. All
//!     members become `Contested` (they stay in force as demotions; bans
//!     are held for the owner);
//!   - otherwise the cycle runs through an entry whose validity depends on
//!     the cycle itself. There is no fair answer, so only its most junior
//!     members ([`Resolution::seniority`]) can lose. The first of these
//!     that applies is labelled, and the rest is looked at again:
//!     1. what waits for an attack by a higher rank is `Out` with
//!        [`Reason::AuthorityCycle`];
//!     2. going by who puts whom out ([`Resolution::people`]), from the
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
//! once. Two bottom components wait on nothing in each other, so it doesn't
//! matter which one is looked at first. So the result depends only on the
//! set of entries, never on the order they arrived in or on node indices.
//! The property tests in `pooch-auth` and `pooch-log` check this with random
//! permutations.
//!
//! ## What it costs
//!
//! Two people can ban each other thousands of times, and then everything
//! waits for everything. So the edges are never written down: the engine
//! only asks if an entry waits on *one* of a set. And after a cycle is
//! broken, the search for the next goes on from where it was.

use std::collections::{BTreeMap, HashMap, VecDeque};

use pooch_wire::IdentityId;
use pooch_wire::dag::BitSet;
use pooch_wire::label::Label;

use crate::resolver::{Input, Resolution, Sorted};
use crate::rules::Reason;
use crate::state::Kept;

/// Labels `new`, entries in index order that have no label yet. All others
/// that need one must have it, and none of those may be attacked by a new
/// one.
pub(crate) fn run(input: &Input<'_>, res: &mut Resolution, new: &[usize]) {
    // What is void from the start says so at once, and nobody waits for it:
    // others are judged as if it had never been written. (If it were labelled
    // in its turn, it could still tie others into a knot.)
    let mut open = Vec::with_capacity(new.len());
    for &e in new {
        match res.conflicts.void_from_the_start(e) {
            Some(why) => res.labels[e] = Some(Label::Out(why.clone())),
            None => open.push(e),
        }
    }
    let new = open;
    let mut run = Run {
        input,
        res,
        open: new.iter().copied().collect(),
        low: 0,
        kept: Kept::default(),
        watched: HashMap::new(),
        moved: Vec::new(),
    };
    // Visiting parents first makes most entries settle at once; the result
    // does not depend on it.
    run.propagate(new.iter().copied().collect());
    if !run.open.is_empty() {
        run.break_cycles();
    }
    // During propagation an entry is knocked out by the first effective
    // attacker found, which depends on the order; the label does not, but
    // the reason would. So it names the one with the lowest entry ID.
    let mut sorted = Sorted::default();
    for &e in &new {
        if let (Some(Label::Out(_)), Some(fe)) = (&res.labels[e], &res.facts[e])
            && let Some(reason) = res.first_attacker(input, e, fe, &mut sorted)
        {
            res.labels[e] = Some(Label::Out(reason));
        }
    }
}

struct Run<'a, 'b> {
    input: &'a Input<'b>,
    res: &'a mut Resolution,
    /// What has no label yet.
    open: BitSet,
    /// Nothing below this is open.
    low: usize,
    /// What was read for one entry and helps with the next. A label never
    /// changes during a run, and [`Resolution::waits_for_past`] sees to it
    /// that whatever is read has one.
    kept: Kept,
    /// Who waits for an entry.
    watched: HashMap<usize, Vec<usize>>,
    /// Those of which something new is known since somebody asked.
    moved: Vec<usize>,
}

impl Run<'_, '_> {
    /// Moves every entry forward that can be, starting with these.
    fn propagate(&mut self, mut queue: VecDeque<usize>) {
        while let Some(e) = queue.pop_front() {
            if self.open.contains(e) && self.step(e) {
                queue.extend(self.watched.remove(&e).into_iter().flatten());
                self.moved.push(e);
            }
        }
    }

    /// Tries to move an entry forward. Returns true if there is news about
    /// it.
    fn step(&mut self, e: usize) -> bool {
        let mut news = false;
        if self.res.facts[e].is_none() {
            // (`open` only ever gets smaller.)
            while self.low < e && !self.open.contains(self.low) {
                self.low += 1;
            }
            let ready = self.low >= e;
            if !ready && let Some(p) = self.res.waits_for_past(self.input, e, &self.open) {
                self.watched.entry(p).or_default().push(e);
                return false;
            }
            match self.res.check(self.input, e, &self.kept) {
                Ok(facts) => self.res.learn(e, facts),
                Err(reason) => {
                    self.label(e, Label::Out(reason));
                    return true;
                }
            }
            news = true;
        }
        let Some(fe) = &self.res.facts[e] else {
            return news;
        };
        let by = |among| self.res.attacker(self.input, e, fe, among);
        if by(&self.res.counts).is_some() {
            // (The reason is set in the end.)
            self.label(e, Label::Out(Reason::AuthorityCycle));
            return true;
        }
        if let Some(a) = by(&self.open) {
            self.watched.entry(a).or_default().push(e);
            return news;
        }
        self.label(e, Label::In);
        true
    }

    fn label(&mut self, e: usize, label: Label<Reason>) {
        self.open.remove(e);
        if label.is_effective() {
            self.res.counts.insert(e);
            if let Some(facts) = &self.res.facts[e] {
                let contested = label == Label::Contested;
                self.res.written.push(e, facts, contested);
            }
        }
        self.res.labels[e] = Some(label);
    }

    /// One of `among`, which are all open, that `e` waits on. Everything
    /// that can move has.
    fn waits_on(&self, e: usize, among: &BitSet) -> Option<usize> {
        match &self.res.facts[e] {
            None => self.res.waits_for_past(self.input, e, among),
            Some(fe) => self.res.attacker(self.input, e, fe, among),
        }
    }

    /// Labels one bottom component after the other, until all is done.
    fn break_cycles(&mut self) {
        let mut path = Path::new(&self.open, self.input.graph.len());
        while let Some(circle) = self.next_circle(&mut path) {
            self.moved.clear();
            let mut queue = VecDeque::new();
            let circle = self.settle_hit(circle);
            for (e, label) in circle {
                self.label(e, label);
                queue.extend(self.watched.remove(&e).into_iter().flatten());
                self.moved.push(e);
            }
            self.propagate(queue);
            path.leave(&self.moved, &self.open);
        }
    }

    /// What to label now of what [`Run::next_circle`] found.
    ///
    /// An entry that waits is only looked at again when there is news of the
    /// one it waits for. So by now something else may have put it out, and
    /// then this is no cycle.
    fn settle_hit(&self, circle: Vec<usize>) -> Vec<(usize, Label<Reason>)> {
        let hit = |e: &usize| {
            let fe = self.res.facts[*e].as_ref();
            fe.is_some_and(|fe| {
                let by = self.res.attacker(self.input, *e, fe, &self.res.counts);
                by.is_some()
            })
        };
        let hit: Vec<usize> = circle.iter().copied().filter(hit).collect();
        if hit.is_empty() {
            return self.loosen(&circle);
        }
        // (The reason is set in the end.)
        let out = |e| (e, Label::Out(Reason::AuthorityCycle));
        hit.into_iter().map(out).collect()
    }

    /// The next bottom strongly connected component: a depth-first search
    /// that keeps what it knows to be in one component together (the
    /// path-based algorithm, after Gabow). The first component that it
    /// finishes leads nowhere else. Without recursion, because a line of
    /// entries can be long.
    fn next_circle(&self, path: &mut Path) -> Option<Vec<usize>> {
        loop {
            let Some(&e) = path.calls.last() else {
                let start = path.fresh.iter().next()?;
                path.enter(start);
                continue;
            };
            if let Some(next) = self.waits_on(e, &path.fresh) {
                path.enter(next);
                continue;
            }
            path.look_below();
            while let Some(back) = self.waits_on(e, &path.below) {
                path.join(back);
                path.look_below();
            }
            let at = path.place[e];
            if path.starts.last() == Some(&at) {
                return Some(path.nodes[at..].to_vec());
            }
            path.calls.pop();
        }
    }

    /// What to label now of a bottom component, always at least one. The
    /// rest is looked at again (see the module docs).
    fn loosen(&self, circle: &[usize]) -> Vec<(usize, Label<Reason>)> {
        let fall = |who: Vec<usize>| -> Vec<(usize, Label<Reason>)> {
            let out = |e| (e, Label::Out(Reason::AuthorityCycle));
            who.into_iter().map(out).collect()
        };
        let sure = self.res.void_either_way(self.input, circle);
        if !sure.is_empty() {
            return fall(sure);
        }
        let is_known = |y: &usize| self.res.facts[*y].is_some();
        if circle.len() > 1 && circle.iter().all(is_known) {
            return circle.iter().map(|&e| (e, Label::Contested)).collect();
        }
        let lowest = circle.iter().map(|&y| self.res.seniority(y)).min();
        let is_low = |y: &usize| Some(self.res.seniority(*y)) == lowest;
        let (low, higher): (Vec<usize>, Vec<usize>) = circle.iter().partition(|y| is_low(y));

        // 1. Rank decides here too. (Whoever's facts aren't known waits for
        // what came before, which says nothing about them.)
        let higher: BitSet = higher.into_iter().collect();
        let overruled = |y: &usize| is_known(y) && self.waits_on(*y, &higher).is_some();
        let outranked: Vec<usize> = low.iter().copied().filter(overruled).collect();
        if !outranked.is_empty() {
            return fall(outranked);
        }

        // 2. Who puts whom out, from the top: those whom nobody puts out, or
        // only somebody whom they put out as well.
        let people = |y: usize| self.res.people(self.input, y);
        let mut puts_out: BTreeMap<IdentityId, Vec<IdentityId>> = BTreeMap::new();
        for (who, whom) in low.iter().map(|&y| people(y)) {
            puts_out.entry(who).or_default().extend(whom);
        }
        for whom in puts_out.values_mut() {
            whom.sort_unstable();
            whom.dedup();
        }
        let group = groups(&puts_out);
        let mut on_top: HashMap<usize, bool> = HashMap::new();
        for (who, whom) in &puts_out {
            for w in whom {
                // Whoever puts somebody out is on top, unless one of another
                // group does it to them.
                on_top.entry(group[who]).or_insert(true);
                if group.get(w) != Some(&group[who])
                    && let Some(g) = group.get(w)
                {
                    on_top.insert(*g, false);
                }
            }
        }
        let is_top =
            |who: &IdentityId| group.get(who).is_some_and(|g| on_top.get(g) == Some(&true));
        let put_out_by_top: std::collections::BTreeSet<IdentityId> = puts_out
            .iter()
            .filter(|(who, _)| is_top(who))
            .flat_map(|(_, whom)| whom.iter().copied())
            .collect();
        let loses = |y: &usize| {
            let (who, whom) = people(*y);
            // Not what one of them does to another one: that is the quarrel.
            let quarrel = is_top(&who) && whom.is_some_and(|w| group.get(&w) == group.get(&who));
            put_out_by_top.contains(&who) && !quarrel
        };
        let losing: Vec<usize> = low.iter().copied().filter(loses).collect();
        if !losing.is_empty() {
            return fall(losing);
        }

        // 3. Those that nobody can judge yet, 4. or everything.
        let (known, unknown): (Vec<usize>, Vec<usize>) = low.iter().partition(|y| is_known(y));
        fall(if unknown.is_empty() { known } else { unknown })
    }
}

/// Where the search for a component is.
struct Path {
    /// The entries it is at, or came by since without finishing their
    /// component.
    nodes: Vec<usize>,
    /// Where in there each entry is.
    place: Vec<usize>,
    /// Where in there each component starts, as far as is known.
    starts: Vec<usize>,
    /// Those of which not every way was tried.
    calls: Vec<usize>,
    /// Open entries that it hasn't come by.
    fresh: BitSet,
    /// The entries at the first `to` places.
    below: BitSet,
    to: usize,
}

const NOWHERE: usize = usize::MAX;

impl Path {
    fn new(open: &BitSet, len: usize) -> Path {
        Path {
            nodes: Vec::new(),
            place: vec![NOWHERE; len],
            starts: Vec::new(),
            calls: Vec::new(),
            fresh: open.clone(),
            below: BitSet::default(),
            to: 0,
        }
    }

    fn enter(&mut self, e: usize) {
        self.fresh.remove(e);
        self.place[e] = self.nodes.len();
        self.starts.push(self.nodes.len());
        self.nodes.push(e);
        self.calls.push(e);
    }

    /// The last component leads back to `e`: they are one.
    fn join(&mut self, e: usize) {
        while self.starts.last().is_some_and(|s| *s > self.place[e]) {
            self.starts.pop();
        }
    }

    /// Makes `below` what is before the last component.
    fn look_below(&mut self) {
        let to = self.starts.last().copied().unwrap_or(0);
        for &e in self.nodes.get(self.to..to).into_iter().flatten() {
            self.below.insert(e);
        }
        for &e in self.nodes.get(to..self.to).into_iter().flatten() {
            self.below.remove(e);
        }
        self.to = to;
    }

    /// Goes back to before the first component in which something moved:
    /// what was known of the ways from there on may not be so any more.
    fn leave(&mut self, moved: &[usize], open: &BitSet) {
        for &e in moved.iter().filter(|e| !open.contains(**e)) {
            self.fresh.remove(e);
        }
        let first = moved.iter().map(|&e| self.place[e]).min();
        let Some(first) = first.filter(|p| *p != NOWHERE) else {
            return;
        };
        while self.starts.last().is_some_and(|s| *s > first) {
            self.starts.pop();
        }
        let from = self.starts.pop().unwrap_or(0);
        while self.calls.last().is_some_and(|c| self.place[*c] >= from) {
            self.calls.pop();
        }
        if self.to > from {
            for &e in &self.nodes[from..self.to] {
                self.below.remove(e);
            }
            self.to = from;
        }
        for e in self.nodes.drain(from..) {
            self.place[e] = NOWHERE;
            if open.contains(e) {
                self.fresh.insert(e);
            }
        }
    }
}

/// Numbers the strongly connected components of who puts whom out. Only
/// those who sign something are in one. Tarjan's algorithm, without
/// recursion.
fn groups(edges: &BTreeMap<IdentityId, Vec<IdentityId>>) -> HashMap<IdentityId, usize> {
    let mut group: HashMap<IdentityId, usize> = HashMap::new();
    let mut seen: HashMap<IdentityId, usize> = HashMap::new();
    let mut open: Vec<IdentityId> = Vec::new();
    for start in edges.keys() {
        if seen.contains_key(start) {
            continue;
        }
        // Whom it is at, which of their edges comes next, and the earliest
        // one that they are known to lead to.
        let mut path: Vec<(IdentityId, usize, usize)> = vec![(*start, 0, seen.len())];
        while let Some((who, at, low)) = path.pop() {
            if at == 0 {
                seen.insert(who, seen.len());
                open.push(who);
            }
            let ways = edges.get(&who).map_or(&[][..], Vec::as_slice);
            if let Some(next) = ways.get(at) {
                let known = seen.get(next).copied();
                let low = match known {
                    Some(n) if !group.contains_key(next) => low.min(n),
                    _ => low,
                };
                path.push((who, at + 1, low));
                if known.is_none() && edges.contains_key(next) {
                    path.push((*next, 0, seen.len()));
                }
                continue;
            }
            if let Some(before) = path.last_mut() {
                before.2 = before.2.min(low);
            }
            if low == seen[&who] {
                let number = group.len();
                while let Some(w) = open.pop() {
                    group.insert(w, number);
                    if w == who {
                        break;
                    }
                }
            }
        }
    }
    group
}
