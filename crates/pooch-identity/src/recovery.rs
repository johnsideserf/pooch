//! What a recovery code does to a chain (spike 17).
//!
//! ## The rules
//!
//! An `identity_recover` is signed by a **recovery key**, not by a device.
//! The first one is in the identity's genesis, and each recovery names the
//! next.
//!
//! 1. **A recovery counts if its own past says so,** and nothing else is
//!    asked: the identity's genesis is there, the key is one of the
//!    identity's recovery keys there, and no recovery there used it
//!    already. So whatever any device signed, before or after, can't undo
//!    one, and neither can another recovery.
//! 2. **It starts the devices anew.** After it, the devices are those it
//!    names and those *they* add, less those *they* remove. To
//!    say it in full: with a recovery `r` that no later one replaced, a
//!    device is current if `r` names it, or an addition that builds on `r`
//!    does, and no removal that builds on `r` names it.
//! 3. **Of what was signed before, exactly this stays:** what stood in the
//!    recovery's own past. It can't leave anything out: a recovery decides
//!    whose the devices are, and undoes nothing. And nothing can be added:
//!    that is a fixed set of entries, and whatever turns up later, even
//!    years later, is not in it.
//! 4. **A recovery that has seen another replaces it.** Two that haven't
//!    seen each other both count, and a device is current if either says
//!    so. That is somebody recovering on two computers at once, or two
//!    people with the same code, and the history can't tell which. Letting
//!    one of them win would let whoever makes the second one choose who.
//!    Neither puts out what the other one brought.
//!
//! **What the rules can't tell:** an entry the recovery hides (a modified
//! app cites less than it has seen) looks the same as one that was slipped
//! in later. Rule 3 treats both as slipped in. So whoever was there when the
//! recovery came has to see to it that it hides nothing: the community's
//! server takes only one that leaves out nothing of the person's that
//! counts (`left_out_by` in `pooch-auth`).
//!
//! ## Why there is one answer
//!
//! Rules 1 and 3 look only at a recovery's past, and not at devices, roles
//! or bans. So recoveries are settled first, then removals, then additions,
//! and nothing waits for itself.
//!
//! ## How it is worked out
//!
//! Hardly any identity ever has a recovery, so those without one still go
//! through [`crate::Ops::judge_for`], which is fast for long chains. So
//! does every removal that has no recovery in its past, also in a chain
//! that has one later: whoever stole a device can have made that part long
//! on purpose. [`Anew`] does the rest. For a removal that has seen a
//! recovery it works out just what that one asks about.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::sync::{Arc, OnceLock};

use pooch_crypto::PublicKey;
use pooch_wire::IdentityId;
use pooch_wire::dag::{BitSet, CausalGraph, NodeList, Nodes};

use crate::ops::{Asked, Counts, MANY, Ops, Views, any, put};
use crate::{IdOp, IdReason};

/// A recovery that counts.
#[derive(Clone, Debug)]
pub(crate) struct Rec {
    /// Its entry.
    pub(crate) node: usize,
    /// The key it used up.
    pub(crate) key: PublicKey,
    /// The key it names.
    pub(crate) next: PublicKey,
    /// The devices it names; `None` if it only replaces the code.
    pub(crate) devices: Option<Vec<PublicKey>>,
    /// What had fallen before it, of its own past. Everything else there
    /// stood, and stays. (Mostly nothing, or the same as for the recovery
    /// before.)
    fell: Option<Arc<BitSet>>,
    /// The identity's own chain entries that build on it, once somebody
    /// asks about many of them.
    after: OnceLock<BitSet>,
    /// The recoveries that replaced it first: those that have seen it, and
    /// none that did before them. Whoever holds any later one holds one of
    /// these, so nothing else has to be asked (a chain of thousands would
    /// take minutes otherwise).
    replaced_by: Vec<usize>,
    /// It has seen this many of the identity's first ones, so whoever holds
    /// it needn't ask about those.
    replaces: usize,
}

impl Rec {
    pub(crate) fn names(&self, device: &PublicKey) -> bool {
        self.devices.as_ref().is_some_and(|d| d.contains(device))
    }

    /// Is `device` one of `identity`'s because of this recovery: named by
    /// it, or added since?
    pub(crate) fn brought(
        &self,
        graph: &CausalGraph,
        ops: &Ops,
        (identity, device): (&IdentityId, &PublicKey),
    ) -> bool {
        self.names(device)
            || self
                .since(graph, ops.adds(identity, device))
                .next()
                .is_some()
    }

    /// Those of a list that build on this recovery, the last one first.
    fn since<'a>(
        &self,
        graph: &'a CausalGraph,
        list: Option<&'a NodeList>,
    ) -> impl Iterator<Item = usize> + use<'a> {
        let r = self.node;
        let all = list.map_or(&[][..], NodeList::nodes).iter().rev().copied();
        all.take_while(move |&n| n > r)
            .filter(move |&n| graph.before(r, n))
    }

    /// Is one of `list` that builds on this recovery in `set`, and counts?
    fn any_since(
        &self,
        graph: &CausalGraph,
        ops: &Ops,
        (identity, list): (&IdentityId, Option<&NodeList>),
        set: &impl Nodes,
        counts: &impl Counts,
    ) -> bool {
        if let (Some(all), Some(c)) = (list.and_then(NodeList::bits), counts.all()) {
            let after = self.after.get_or_init(|| {
                let own = ops.by_identity.get(identity).into_iter().flatten().copied();
                own.filter(|&n| graph.before(self.node, n)).collect()
            });
            return set.last_with(&[all, c, after]).is_some();
        }
        let mut since = self.since(graph, list);
        since.any(|n| set.has(n) && counts.one(n))
    }

    /// Does this recovery let the entry at `n` stand?
    fn lets_stand(&self, graph: &CausalGraph, n: usize) -> bool {
        n == self.node
            || graph.before(self.node, n)
            || (graph.before(n, self.node) && !self.fell.as_ref().is_some_and(|f| f.contains(n)))
    }
}

/// The recoveries of one identity that count, parents first.
#[derive(Clone, Debug, Default)]
struct Mine {
    recs: Vec<Rec>,
    /// Where in `recs` the ones are that start the devices anew.
    anew: Vec<usize>,
    /// The entries of those.
    nodes: NodeList,
    /// The entries that used up each key.
    used: HashMap<PublicKey, NodeList>,
}

/// Every recovery that counts, per identity.
#[derive(Clone, Debug, Default)]
pub(crate) struct Recs {
    of: BTreeMap<IdentityId, Mine>,
    /// The entries of all of them.
    all: BitSet,
}

impl Recs {
    /// Judges the recovery at `n` by its own past (rule 1). They must be
    /// added in index order.
    pub(crate) fn add(
        &mut self,
        graph: &CausalGraph,
        ops: &mut Ops,
        identity: IdentityId,
        n: usize,
    ) -> Result<(), IdReason> {
        // What is kept about later entries may lack this one.
        let rec = self.judge(graph, ops, &identity, n)?;
        ops.name_code(identity, rec.next, n);
        self.all.insert(n);
        let mine = self.of.entry(identity).or_default();
        mine.used.entry(rec.key).or_default().push(n, MANY);
        if rec.devices.is_some() {
            // From the last one back. Whatever one of those that `n` has
            // seen had seen itself was replaced by then.
            let (mut at, mut done) = (mine.anew.len(), 0);
            while at > done {
                at -= 1;
                let e = &mut mine.recs[mine.anew[at]];
                if graph.before(e.node, n) {
                    done = done.max(e.replaces);
                    if !e.replaced_by.iter().any(|&l| graph.before(l, n)) {
                        e.replaced_by.push(n);
                    }
                }
            }
            mine.anew.push(mine.recs.len());
            mine.nodes.push(n, MANY);
        }
        mine.recs.push(rec);
        Ok(())
    }

    /// Forgets what was kept about what came after each: there is more.
    pub(crate) fn grew(&mut self) {
        for r in self.of.values_mut().flat_map(|m| &mut m.recs) {
            r.after = OnceLock::new();
        }
    }

    pub(crate) fn of(&self, identity: &IdentityId) -> &[Rec] {
        self.of.get(identity).map_or(&[], |m| m.recs.as_slice())
    }

    /// The entries of every recovery that counts.
    pub(crate) fn nodes(&self) -> &BitSet {
        &self.all
    }

    /// Whether `identity` ever started anew, as `set` has it.
    pub(crate) fn any(&self, identity: &IdentityId, set: &BitSet) -> bool {
        let mine = self.of.get(identity);
        mine.is_some_and(|m| m.nodes.last_in(set, &self.all).is_some())
    }

    /// Whether `key` was used up by a recovery of `identity`.
    pub(crate) fn used(&self, identity: &IdentityId, key: &PublicKey) -> bool {
        let mine = self.of.get(identity);
        mine.is_some_and(|m| m.used.contains_key(key))
    }

    /// Recoveries in `set` made with the same key as another one there,
    /// neither knowing of the other.
    pub(crate) fn twice(&self, graph: &CausalGraph, set: &BitSet) -> Vec<usize> {
        let used = self.of.values().flat_map(|m| m.used.values());
        used.filter(|same| same.nodes().len() > 1)
            .flat_map(|same| {
                let all = same.nodes().iter().copied().filter(|&n| set.contains(n));
                all.filter(|&n| same.apart(graph, n, set).is_some())
            })
            .collect()
    }

    /// Rule 4: the recoveries of `identity` in `set` (a causal closure) that
    /// no other one in it replaced. Those that only replace the code don't
    /// start anything.
    pub(crate) fn last(&self, identity: &IdentityId, set: &impl Nodes) -> Vec<&Rec> {
        let mut out = Vec::new();
        let Some(mine) = self.of.get(identity) else {
            return out;
        };
        let Some(newest) = mine.nodes.last_in(set, &self.all) else {
            return out;
        };
        // From that one on back, as long as nobody there has seen all the
        // rest.
        let mut at = mine.nodes.nodes().partition_point(|&n| n <= newest);
        let mut seen = 0;
        while at > seen {
            at -= 1;
            let r = &mine.recs[mine.anew[at]];
            if set.has(r.node) {
                seen = seen.max(r.replaces);
                if !r.replaced_by.iter().any(|&l| set.has(l)) {
                    out.push(r);
                }
            }
        }
        out.reverse();
        out
    }

    /// Rule 1, for the recovery at `n`, when all of the same identity that
    /// count and come earlier in the log are here.
    fn judge(
        &self,
        graph: &CausalGraph,
        ops: &Ops,
        identity: &IdentityId,
        n: usize,
    ) -> Result<Rec, IdReason> {
        let Some(IdOp::Recover {
            key, next, devices, ..
        }) = ops.get(n)
        else {
            return Err(IdReason::BadBody);
        };
        let past = graph.past(n);
        let genesis = graph.idx(identity).filter(|&g| past.contains(g));
        match genesis.and_then(|g| ops.get(g)) {
            Some(IdOp::Genesis { recovery, .. }) => {
                recovery.ok_or(IdReason::NoRecoveryCode)?;
            }
            _ => return Err(IdReason::MissingGenesis),
        }
        let known = |k: &PublicKey| ops.is_code(identity, k, &past);
        if !known(key) {
            return Err(IdReason::WrongRecoveryKey);
        }
        let mine = self.of.get(identity);
        let used = mine.and_then(|m| m.used.get(key));
        if any(used, &past, &self.all) {
            return Err(IdReason::RecoveryKeyUsed);
        }
        // The next code must be a new one, or there would be none.
        if known(next) {
            return Err(IdReason::BadRecovery);
        }
        // Asked where a key is named, not where it signs: a stolen device could
        // otherwise spoil the code by "adding" its key.
        let is_device = |k: &PublicKey| {
            let mut claims = ops.claims(k);
            claims.any(|(c, who)| who == *identity && (c == n || past.contains(c)))
        };
        if is_device(next) || devices.iter().flatten().any(known) {
            return Err(IdReason::KeyOfBothKinds);
        }
        let last = self.last(identity, &past);
        let mut fell = None;
        if let Some(devices) = devices {
            // A key that somebody else claimed, as far as this entry has
            // seen, can't be named: it keeps an honest app from taking a
            // key that is in use, such as the server's. It is no protection
            // against a dishonest one, which can cite a past without that
            // claim, or make one of its own that pretends to be older (as
            // with `device_add`). Nothing rests on it: whose device a key
            // is, is always asked together with the identity.
            //
            // Somebody who claims the *person's* device mustn't be able to
            // stop them. Their own claim is enough, unless it was made
            // knowing of the other one.
            let taken = |d: &PublicKey| {
                let seen = || ops.claims(d).filter(|(c, _)| past.contains(*c));
                let own: Vec<usize> = seen()
                    .filter(|(_, who)| who == identity)
                    .map(|(c, _)| c)
                    .collect();
                let mut others = seen().filter(|(_, who)| who != identity);
                others.any(|(o, _)| own.iter().all(|&c| graph.before(o, c)))
            };
            if devices
                .iter()
                .any(|d| !ops.only_of(identity, d) && taken(d))
            {
                return Err(IdReason::BadRecovery);
            }
            // What stood there. Without an earlier recovery: all of it.
            fell = fallen(graph, &last, n);
        }
        let anew = mine.map_or(&[][..], |m| m.nodes.nodes());
        // (What one of those had seen, this one has.)
        let from = last.iter().map(|r| r.replaces).max().unwrap_or(0);
        let mut unseen = from..anew.len();
        let first_unseen = unseen.find(|&at| !past.contains(anew[at]));
        Ok(Rec {
            node: n,
            key: *key,
            next: *next,
            devices: devices.clone(),
            fell,
            after: OnceLock::new(),
            replaced_by: Vec::new(),
            replaces: first_unseen.unwrap_or(anew.len()),
        })
    }
}

/// What of the past of `n` doesn't stand for somebody for whom `then` are the
/// recoveries that aren't replaced.
fn fallen(graph: &CausalGraph, then: &[&Rec], n: usize) -> Option<Arc<BitSet>> {
    let past = graph.past(n);
    let mut out: Option<Arc<BitSet>> = None;
    for (i, r) in then.iter().enumerate() {
        // Before `r` it is as `r` has it. Of the rest, what builds on `r`
        // stands.
        let mut rest = BitSet::default();
        past.add_to(&mut rest);
        rest.remove(r.node);
        graph.past(r.node).take_from(&mut rest);
        let new: Vec<usize> = rest.iter().filter(|&x| !graph.before(r.node, x)).collect();
        let here = match (&r.fell, new.is_empty()) {
            (Some(f), true) => f.clone(),
            (f, _) => {
                let mut all = f.as_ref().map_or_else(BitSet::default, |f| (**f).clone());
                new.into_iter().for_each(|x| all.insert(x));
                Arc::new(all)
            }
        };
        out = match out {
            Some(before) if i > 0 => {
                let mut both = (*before).clone();
                both.keep_in(&here);
                Some(Arc::new(both))
            }
            _ => Some(here),
        };
    }
    out.filter(|f| !f.is_empty())
}

/// Rule 3: does the entry at `n` stand for somebody for whom `last` are the
/// recoveries that aren't replaced?
pub(crate) fn stands(graph: &CausalGraph, last: &[&Rec], n: usize) -> bool {
    last.is_empty() || last.iter().any(|r| r.lets_stand(graph, n))
}

/// Whether `device` is a current device of `identity`, for somebody who
/// has seen `seen`: rule 2, or without a recovery the rule it always was.
///
/// `last` are the recoveries there that aren't replaced, and `counts`
/// answers for the additions in `seen` and for all removals. Those in
/// `seen` are taken into account, or with `but_after` every one that doesn't
/// build on that entry.
pub(crate) fn current(
    (graph, ops): (&CausalGraph, &Ops),
    last: &[&Rec],
    (identity, device): (&IdentityId, &PublicKey),
    seen: &impl Nodes,
    counts: &impl Counts,
    but_after: Option<usize>,
) -> bool {
    let adds = ops.adds(identity, device);
    let removes = ops.removes(identity, device);
    let not_after = |n: usize, y: usize| counts.one(y) && !graph.before(n, y);
    if last.is_empty() {
        return any(adds, seen, counts)
            && match but_after {
                None => !any(removes, seen, counts),
                Some(n) => {
                    let mut all = removes.map_or(&[][..], NodeList::nodes).iter();
                    !all.any(|&y| not_after(n, y))
                }
            };
    }
    last.iter().any(|r| {
        (r.names(device) || r.any_since(graph, ops, (identity, adds), seen, counts))
            && match but_after {
                None => !r.any_since(graph, ops, (identity, removes), seen, counts),
                Some(n) => !r.since(graph, removes).any(|y| not_after(n, y)),
            }
    })
}

/// Works out one group of chains (see [`Ops::groups`]) in which somebody
/// recovered.
pub(crate) struct Anew<'a> {
    graph: &'a CausalGraph,
    ops: &'a Ops,
    recs: &'a Recs,
    /// The group's entries, parents first.
    nodes: &'a [usize],
    /// Whose they are.
    people: BTreeSet<IdentityId>,
    /// The group's recovery entries that name devices, whether they count
    /// or not.
    recoveries: NodeList,
    /// Every one of those, to ask the list with.
    all_recoveries: BitSet,
}

/// What its own past says about each removal, once that is known. It never
/// changes, whatever is added to the log.
pub(crate) type Settled = Vec<Option<Result<(), IdReason>>>;

type Verdicts = Vec<(usize, Result<(), IdReason>)>;

impl<'a> Anew<'a> {
    pub(crate) fn new(
        graph: &'a CausalGraph,
        ops: &'a Ops,
        recs: &'a Recs,
        nodes: &'a [usize],
    ) -> Anew<'a> {
        let recovers = |n: &usize| {
            matches!(
                ops.get(*n),
                Some(IdOp::Recover {
                    devices: Some(_),
                    ..
                })
            )
        };
        let mut recoveries = NodeList::default();
        let named: Vec<usize> = nodes.iter().copied().filter(recovers).collect();
        named.iter().for_each(|&n| recoveries.push(n, MANY));
        let people = nodes.iter().filter_map(|&n| ops.get(n));
        Anew {
            graph,
            ops,
            recs,
            nodes,
            people: people.map(IdOp::identity).collect(),
            recoveries,
            all_recoveries: named.into_iter().collect(),
        }
    }

    /// The recoveries of the one who signed `n` that it has seen.
    fn seen_by(&self, n: usize) -> Vec<&'a Rec> {
        let op = self.ops.get(n);
        op.map_or_else(Vec::new, |op| {
            self.recs.last(&op.identity(), &self.graph.past(n))
        })
    }

    /// Which entries stand for somebody who holds `set`.
    fn standing(&self, set: &impl Nodes) -> impl Fn(usize) -> bool {
        let last: BTreeMap<IdentityId, Vec<&Rec>> = self
            .people
            .iter()
            .map(|id| (*id, self.recs.last(id, set)))
            .collect();
        move |n| {
            // The identity itself never falls, only its first device does.
            if matches!(self.ops.get(n), Some(IdOp::Genesis { .. })) {
                return true;
            }
            let id = self.ops.get(n).map(IdOp::identity);
            let last = id.and_then(|id| last.get(&id));
            stands(self.graph, last.map_or(&[], Vec::as_slice), n)
        }
    }

    /// The verdict on every entry of the group, knowing everything. Adds to
    /// `settled` what wasn't there yet.
    pub(crate) fn resolve(&self, all: &BitSet, settled: &mut Settled) -> Verdicts {
        let mut early = BitSet::default();
        // What it remembers goes with `early`, so not shared either.
        let mut views = None;
        let mut gone = BitSet::default();
        for &n in self.nodes {
            if !self.ops.is_removal(n) {
                continue;
            }
            let none = self.seen_none(n);
            if settled[n].is_none() {
                settled[n] = Some(if none {
                    let views = views.get_or_insert_with(|| Views::new(self.graph.len()));
                    self.ops.judge_for(self.graph, n, &gone, &mut early, views);
                    self.ops.check(self.graph, &early, n)
                } else {
                    self.judge_removal(n, settled)
                });
            }
            if none && matches!(settled[n], Some(Ok(()))) {
                early.insert(n);
                gone.insert(n);
            }
        }
        self.judge(all, settled)
    }

    /// The same answers by the plainest way there is, for tests: for every
    /// removal, all of the group as its signer saw it.
    #[cfg(test)]
    pub(crate) fn resolve_plainly(&self, all: &BitSet) -> Verdicts {
        let mut settled: Settled = vec![None; self.graph.len()];
        for &n in self.nodes.iter().filter(|&&n| self.ops.is_removal(n)) {
            let past = self.graph.past(n);
            let mut counts = BitSet::default();
            for (m, verdict) in self.judge(&past, &settled) {
                put(&mut counts, m, verdict.is_ok());
            }
            settled[n] = Some(self.check(n, &counts));
        }
        self.judge(all, &settled)
    }

    /// True if nobody in the group had recovered as far as `n` knows: then
    /// the rules without recoveries say the same.
    fn seen_none(&self, n: usize) -> bool {
        let past = self.graph.past(n);
        self.recoveries
            .last_in(&past, &self.all_recoveries)
            .is_none()
    }

    /// What its own past says about the removal at `n`. The removals in it
    /// have been judged before.
    fn judge_removal(&self, n: usize, settled: &Settled) -> Result<(), IdReason> {
        let past = self.graph.past(n);
        // Not a recursion: a chain can be longer than the stack is deep.
        let (mut wanted, mut open) = (BTreeSet::new(), vec![n]);
        while let Some(m) = open.pop() {
            let device = match self.ops.get(m) {
                Some(IdOp::Genesis { device, .. } | IdOp::Add { device, .. }) => Some(device),
                _ => None,
            };
            let named = device.map_or(&[][..], |d| self.ops.named(d));
            let named = named.iter().copied().filter(|&i| past.contains(i));
            for i in self.ops.leans_on(self.graph, m).chain(named) {
                if wanted.insert(i) {
                    open.push(i);
                }
            }
        }
        let stands = self.standing(&past);
        let mut known: HashSet<usize> = HashSet::new();
        // Lower indices are parents: in order.
        for m in wanted {
            let counts = Asked(|i| self.counted(i, &past, &stands, &known, settled));
            if self.verdict(m, &stands, &counts).is_some_and(|v| v.is_ok()) {
                known.insert(m);
            }
        }
        let counts = Asked(|i| self.counted(i, &past, &stands, &known, settled));
        self.check(n, &counts)
    }

    fn counted(
        &self,
        i: usize,
        set: &impl Nodes,
        stands: &impl Fn(usize) -> bool,
        known: &HashSet<usize>,
        settled: &Settled,
    ) -> bool {
        if self.ops.is_removal(i) {
            set.has(i) && matches!(settled[i], Some(Ok(()))) && stands(i)
        } else {
            known.contains(&i)
        }
    }

    /// Judges the group's entries in `set`, as somebody who holds just that
    /// does. Every removal there must have been judged before.
    fn judge(&self, set: &impl Nodes, settled: &Settled) -> Verdicts {
        let stands = self.standing(set);
        let mut counts = BitSet::default();
        let mut out = Verdicts::new();
        let here = || self.nodes.iter().copied().filter(|&n| set.has(n));
        for n in here().filter(|&n| self.ops.is_removal(n)) {
            let verdict = match &settled[n] {
                Some(Ok(())) if stands(n) => Ok(()),
                Some(Err(e)) => Err(e.clone()),
                _ => Err(IdReason::Overruled),
            };
            put(&mut counts, n, verdict.is_ok());
            out.push((n, verdict));
        }
        for n in here().filter(|&n| !self.ops.is_removal(n)) {
            if let Some(verdict) = self.verdict(n, &stands, &counts) {
                put(&mut counts, n, verdict.is_ok());
                out.push((n, verdict));
            }
        }
        out
    }

    /// The verdict on anything but a removal, for somebody for whom
    /// `stands` and `counts` answer. `None` for a recovery that is void by
    /// itself: that has been said.
    fn verdict(
        &self,
        n: usize,
        stands: &impl Fn(usize) -> bool,
        counts: &impl Counts,
    ) -> Option<Result<(), IdReason>> {
        if matches!(self.ops.get(n), Some(IdOp::Recover { .. })) && !self.recs.nodes().contains(n) {
            return None;
        }
        Some(self.check(n, counts).and_then(|()| {
            if stands(n) {
                self.signer_stayed(n, counts)
            } else {
                Err(IdReason::Overruled)
            }
        }))
    }

    /// Was the signer of the addition at `n` still a device if one also
    /// takes the removals into account that it hadn't seen?
    fn signer_stayed(&self, n: usize, counts: &impl Counts) -> Result<(), IdReason> {
        let Some(IdOp::Add {
            identity, signer, ..
        }) = self.ops.get(n)
        else {
            return Ok(());
        };
        let (log, past) = ((self.graph, self.ops), self.graph.past(n));
        let last = self.seen_by(n);
        if current(log, &last, (identity, signer), &past, counts, Some(n)) {
            Ok(())
        } else {
            Err(IdReason::ConcurrentRevocation)
        }
    }

    /// The same questions as [`Ops::check`], with recoveries.
    fn check(&self, n: usize, counts: &impl Counts) -> Result<(), IdReason> {
        let Some(op) = self.ops.get(n) else {
            return Err(IdReason::BadBody);
        };
        let past = self.graph.past(n);
        let identity = op.identity();
        let taken = |device: &PublicKey| {
            let of_other = |i: usize| {
                let op = self.ops.get(i);
                op.is_some_and(|op| op.identity() != identity) && past.contains(i)
            };
            let mut named = self.ops.named(device).iter();
            self.ops.taken(&identity, device, &past, counts)
                || named.any(|&i| of_other(i) && counts.one(i))
        };
        let device = match op {
            IdOp::Genesis { device, .. } => {
                return if taken(device) {
                    Err(IdReason::DeviceKeyInUse)
                } else {
                    Ok(())
                };
            }
            IdOp::Recover { .. } => return Ok(()),
            IdOp::Add { device, .. } | IdOp::Remove { device, .. } => device,
        };
        let genesis = self.graph.idx(&identity);
        if !genesis.is_some_and(|g| past.contains(g) && counts.one(g)) {
            return Err(IdReason::MissingGenesis);
        }
        let last = self.seen_by(n);
        let is_current = |device: &PublicKey| {
            let (log, who) = ((self.graph, self.ops), (&identity, device));
            current(log, &last, who, &past, counts, None)
        };
        if !is_current(&op.signer()) {
            return Err(IdReason::SignerNotValid);
        }
        if self.ops.is_removal(n) {
            return if is_current(device) {
                Ok(())
            } else {
                Err(IdReason::DeviceNotInIdentity)
            };
        }
        // Once added, named or removed, a key can't be added again. (A
        // recovery can name it: the code decides about any device.)
        let own = |i: usize| {
            let op = self.ops.get(i);
            past.contains(i) && op.is_some_and(|op| op.identity() == identity)
        };
        let state = self.ops.device_state(counts, &identity, device, &past);
        let mut named = self.ops.named(device).iter();
        if state != (false, false) || named.any(|&i| own(i) && counts.one(i)) {
            Err(IdReason::DeviceAlreadyKnown)
        } else if taken(device) {
            Err(IdReason::DeviceKeyInUse)
        } else if self.ops.is_code(&identity, device, &past) {
            Err(IdReason::KeyOfBothKinds)
        } else {
            Ok(())
        }
    }
}
