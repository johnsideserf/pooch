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

use std::collections::{BTreeMap, BTreeSet, HashMap};

use pooch_crypto::PublicKey;
use pooch_wire::IdentityId;
use pooch_wire::dag::{BitSet, CausalGraph};
use pooch_wire::label::Label;

use crate::{IdOp, IdReason, Ops, Views, at};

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
    /// Everything before it that stood there, and stays.
    kept: BitSet,
    /// The identity's own chain entries that build on it.
    after: BitSet,
    /// The recoveries that replaced it first: those that have seen it, and
    /// none that did before them. Whoever holds any later one holds one of
    /// these, so nothing else has to be asked (a chain of thousands would
    /// take minutes otherwise).
    replaced_by: Vec<usize>,
}

impl Rec {
    pub(crate) fn names(&self, device: &PublicKey) -> bool {
        self.devices.as_ref().is_some_and(|d| d.contains(device))
    }

    /// Is `device` here because of this recovery: named by it, or added
    /// since?
    pub(crate) fn brought(&self, ops: &Ops, device: &PublicKey) -> bool {
        let since = |n: &usize| self.after.contains(*n);
        self.names(device) || at(&ops.adds, device).iter().any(since)
    }

    /// Does this recovery let the entry at `n` stand?
    fn lets_stand(&self, graph: &CausalGraph, n: usize) -> bool {
        n == self.node || graph.before(self.node, n) || self.kept.contains(n)
    }
}

/// Every recovery that counts, per identity, parents first.
#[derive(Clone, Debug, Default)]
pub(crate) struct Recs {
    of: BTreeMap<IdentityId, Vec<Rec>>,
}

impl Recs {
    /// Judges every recovery by its own past (rule 1). Those that don't
    /// count get their reason in `labels`.
    pub(crate) fn find(
        graph: &CausalGraph,
        ops: &Ops,
        labels: &mut [Option<Label<IdReason>>],
    ) -> Recs {
        let mut of = BTreeMap::new();
        for (identity, nodes) in &ops.by_identity {
            let mut mine: Vec<Rec> = Vec::new();
            for &n in nodes {
                if !matches!(ops.get(n), Some(IdOp::Recover { .. })) {
                    continue;
                }
                match judge(graph, ops, identity, &mine, n) {
                    Ok(r) => {
                        if r.devices.is_some() {
                            for e in mine.iter_mut().filter(|e| graph.before(e.node, n)) {
                                if !e.replaced_by.iter().any(|&l| graph.before(l, n)) {
                                    e.replaced_by.push(n);
                                }
                            }
                        }
                        mine.push(r);
                    }
                    Err(e) => labels[n] = Some(Label::Out(e)),
                }
            }
            if !mine.is_empty() {
                of.insert(*identity, mine);
            }
        }
        Recs { of }
    }

    pub(crate) fn of(&self, identity: &IdentityId) -> &[Rec] {
        self.of.get(identity).map_or(&[], Vec::as_slice)
    }

    /// Every recovery key there ever was, and the entries that name it.
    pub(crate) fn codes(&self, ops: &Ops) -> HashMap<(IdentityId, PublicKey), Vec<usize>> {
        let mut out: HashMap<_, Vec<usize>> = HashMap::new();
        for (n, op) in ops.ops.iter().enumerate() {
            if let Some(Ok(IdOp::Genesis {
                identity,
                recovery: Some(code),
                ..
            })) = op
            {
                out.entry((*identity, *code)).or_default().push(n);
            }
        }
        for (id, recs) in &self.of {
            for r in recs {
                out.entry((*id, r.next)).or_default().push(r.node);
            }
        }
        out
    }

    /// Whether `identity` ever started anew.
    pub(crate) fn any(&self, identity: &IdentityId) -> bool {
        self.of(identity).iter().any(|r| r.devices.is_some())
    }

    /// Pairs of recoveries made with the same key, neither knowing of the
    /// other.
    pub(crate) fn twice(&self, graph: &CausalGraph, identity: &IdentityId) -> Vec<(usize, usize)> {
        let all = self.of(identity);
        let mut out = Vec::new();
        for (i, a) in all.iter().enumerate() {
            for b in all[i + 1..].iter().filter(|b| b.key == a.key) {
                if graph.concurrent(a.node, b.node) {
                    out.push((a.node, b.node));
                }
            }
        }
        out
    }

    /// Rule 4: the recoveries of `identity` in `set` (a causal closure) that
    /// no other one in it replaced. Those that only replace the code don't
    /// start anything.
    pub(crate) fn last(&self, identity: &IdentityId, set: &BitSet) -> Vec<&Rec> {
        last(self.of(identity), set)
    }
}

fn last<'a>(all: &'a [Rec], set: &BitSet) -> Vec<&'a Rec> {
    let here = |r: &&Rec| r.devices.is_some() && set.contains(r.node);
    let replaced = |r: &Rec| r.replaced_by.iter().any(|&l| set.contains(l));
    all.iter().filter(here).filter(|r| !replaced(r)).collect()
}

/// Rule 3: does the entry at `n` stand for somebody for whom `last` are the
/// recoveries that aren't replaced?
pub(crate) fn stands(graph: &CausalGraph, last: &[&Rec], n: usize) -> bool {
    last.is_empty() || last.iter().any(|r| r.lets_stand(graph, n))
}

/// Rule 1, for the recovery at `n`. `before` has every recovery of the same
/// identity that counts and comes earlier in the log.
fn judge(
    graph: &CausalGraph,
    ops: &Ops,
    identity: &IdentityId,
    before: &[Rec],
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
    let first = match genesis.and_then(|g| ops.get(g)) {
        Some(IdOp::Genesis { recovery, .. }) => recovery.ok_or(IdReason::NoRecoveryCode)?,
        _ => return Err(IdReason::MissingGenesis),
    };
    let seen: Vec<&Rec> = before.iter().filter(|r| past.contains(r.node)).collect();
    let known = |k: &PublicKey| *k == first || seen.iter().any(|r| r.next == *k);
    if !known(key) {
        return Err(IdReason::WrongRecoveryKey);
    }
    if seen.iter().any(|r| r.key == *key) {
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
    let kept = match devices {
        None => BitSet::default(),
        Some(devices) => {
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
                ops.claims(d).any(|(o, who)| {
                    let mine = |(c, own): (usize, IdentityId)| {
                        own == *identity && past.contains(c) && !graph.before(o, c)
                    };
                    who != *identity && past.contains(o) && !ops.claims(d).any(mine)
                })
            };
            if devices.iter().any(taken) {
                return Err(IdReason::BadRecovery);
            }
            let then = last(before, past);
            // What stood there. Without an earlier recovery: all of it.
            if then.is_empty() {
                past.clone()
            } else {
                let mut out = BitSet::default();
                for x in past.iter().filter(|&x| stands(graph, &then, x)) {
                    out.insert(x);
                }
                out
            }
        }
    };
    let mut after = BitSet::default();
    for &m in ops.by_identity.get(identity).into_iter().flatten() {
        if graph.before(n, m) {
            after.insert(m);
        }
    }
    Ok(Rec {
        node: n,
        key: *key,
        next: *next,
        devices: devices.clone(),
        kept,
        after,
        replaced_by: Vec::new(),
    })
}

/// Whether `device` is a current device of `identity`, for somebody who
/// has seen `seen`: rule 2, or without a recovery the rule it always was.
///
/// `last` are the recoveries there that aren't replaced, `counts` answers
/// for the additions in `seen` and for all removals, and `gone` picks the
/// removals to take into account.
pub(crate) fn current(
    ops: &Ops,
    last: &[&Rec],
    (identity, device): (&IdentityId, &PublicKey),
    seen: &BitSet,
    counts: &impl Fn(usize) -> bool,
    gone: impl Fn(usize) -> bool,
) -> bool {
    let theirs = |n: usize| ops.get(n).is_some_and(|op| op.identity() == *identity);
    let adds: Vec<usize> = at(&ops.adds, device)
        .iter()
        .copied()
        .filter(|&n| theirs(n) && seen.contains(n) && counts(n))
        .collect();
    let removes: Vec<usize> = at(&ops.removes, &(*identity, *device))
        .iter()
        .copied()
        .filter(|&n| counts(n) && gone(n))
        .collect();
    if last.is_empty() {
        return !adds.is_empty() && removes.is_empty();
    }
    last.iter().any(|r| {
        let builds_on = |n: &usize| r.after.contains(*n);
        (r.names(device) || adds.iter().any(builds_on)) && !removes.iter().any(builds_on)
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
    /// Per entry of the group: the recoveries in its own past.
    before: HashMap<usize, Vec<&'a Rec>>,
    /// The group's recovery entries, whether they count or not.
    recoveries: Vec<usize>,
    /// What its own past says about each removal.
    removals: HashMap<usize, Result<(), IdReason>>,
}

type Verdicts = Vec<(usize, Result<(), IdReason>)>;

impl<'a> Anew<'a> {
    pub(crate) fn new(
        graph: &'a CausalGraph,
        ops: &'a Ops,
        recs: &'a Recs,
        nodes: &'a [usize],
    ) -> Anew<'a> {
        let mut before = HashMap::new();
        for &n in nodes {
            if let Some(op) = ops.get(n) {
                let seen = recs.last(&op.identity(), graph.past(n));
                before.insert(n, seen);
            }
        }
        let recovers = |n: &usize| matches!(ops.get(*n), Some(IdOp::Recover { .. }));
        Anew {
            graph,
            ops,
            recs,
            nodes,
            before,
            recoveries: nodes.iter().copied().filter(recovers).collect(),
            removals: HashMap::new(),
        }
    }

    fn is_removal(&self, n: usize) -> bool {
        matches!(self.ops.get(n), Some(IdOp::Remove { .. }))
    }

    fn seen_by(&self, n: usize) -> &[&'a Rec] {
        self.before.get(&n).map_or(&[], Vec::as_slice)
    }

    /// Which entries stand for somebody who holds `set`.
    fn standing(&self, set: &BitSet) -> impl Fn(usize) -> bool {
        let mut last: BTreeMap<IdentityId, Vec<&Rec>> = BTreeMap::new();
        for op in self.nodes.iter().filter_map(|&n| self.ops.get(n)) {
            let id = op.identity();
            last.entry(id).or_insert_with(|| self.recs.last(&id, set));
        }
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

    /// The verdict on every entry of the group, knowing everything.
    pub(crate) fn resolve(mut self, all: &BitSet) -> Verdicts {
        let mut early = vec![false; self.graph.len()];
        // What it remembers goes with `early`, so not shared either.
        let mut views = Views::new(self.graph.len());
        for &n in self.nodes {
            if !self.is_removal(n) {
                continue;
            }
            let verdict = if self.seen_none(n) {
                self.ops.judge_for(self.graph, n, &mut early, &mut views);
                let v = self.ops.check(self.graph, &|i| early[i], n);
                early[n] = v.is_ok();
                v
            } else {
                self.judge_removal(n)
            };
            self.removals.insert(n, verdict);
        }
        let mut counts = vec![false; self.graph.len()];
        self.judge(all, &mut counts)
    }

    /// The same answers by the plainest way there is, for tests: for every
    /// removal, all of the group as its signer saw it.
    #[cfg(test)]
    pub(crate) fn resolve_plainly(mut self, all: &BitSet) -> Verdicts {
        for &n in self.nodes {
            if self.is_removal(n) {
                let mut counts = vec![false; self.graph.len()];
                self.judge(self.graph.past(n), &mut counts);
                let verdict = self.check(n, &|i| counts[i]);
                self.removals.insert(n, verdict);
            }
        }
        self.judge(all, &mut vec![false; self.graph.len()])
    }

    /// True if nobody in the group had recovered as far as `n` knows: then
    /// the rules without recoveries say the same.
    fn seen_none(&self, n: usize) -> bool {
        let past = self.graph.past(n);
        let starts = |i: &usize| {
            matches!(
                self.ops.get(*i),
                Some(IdOp::Recover {
                    devices: Some(_),
                    ..
                })
            )
        };
        let mut recs = self.recoveries.iter();
        recs.all(|i| !(starts(i) && past.contains(*i)))
    }

    /// What its own past says about the removal at `n`. The removals in it
    /// have been judged before.
    fn judge_removal(&self, n: usize) -> Result<(), IdReason> {
        let past = self.graph.past(n);
        // Not a recursion: a chain can be longer than the stack is deep.
        let (mut wanted, mut open) = (BTreeSet::new(), vec![n]);
        while let Some(m) = open.pop() {
            let device = match self.ops.get(m) {
                Some(IdOp::Genesis { device, .. } | IdOp::Add { device, .. }) => Some(device),
                _ => None,
            };
            let named = device.map_or(&[][..], |d| at(&self.ops.named, d));
            let named = named.iter().copied().filter(|&i| past.contains(i));
            for i in self.ops.leans_on(self.graph, m).chain(named) {
                if wanted.insert(i) {
                    open.push(i);
                }
            }
        }
        let stands = self.standing(past);
        let mut known: HashMap<usize, bool> = HashMap::new();
        // Lower indices are parents: in order.
        for m in wanted {
            let verdict = self.verdict(m, &stands, &|i| self.counted(i, past, &stands, &known));
            known.insert(m, verdict.is_some_and(|v| v.is_ok()));
        }
        self.check(n, &|i| self.counted(i, past, &stands, &known))
    }

    fn counted(
        &self,
        i: usize,
        set: &BitSet,
        stands: &impl Fn(usize) -> bool,
        known: &HashMap<usize, bool>,
    ) -> bool {
        if self.is_removal(i) {
            set.contains(i) && matches!(self.removals.get(&i), Some(Ok(()))) && stands(i)
        } else {
            known.get(&i) == Some(&true)
        }
    }

    /// Judges the group's entries in `set`, as somebody who holds just that
    /// does. Every removal there must have been judged before.
    fn judge(&self, set: &BitSet, counts: &mut [bool]) -> Verdicts {
        let stands = self.standing(set);
        let mut out = Verdicts::new();
        let here = || self.nodes.iter().copied().filter(|&n| set.contains(n));
        for n in here().filter(|&n| self.is_removal(n)) {
            let verdict = match self.removals.get(&n) {
                Some(Ok(())) if stands(n) => Ok(()),
                Some(Err(e)) => Err(e.clone()),
                _ => Err(IdReason::Overruled),
            };
            counts[n] = verdict.is_ok();
            out.push((n, verdict));
        }
        for n in here().filter(|&n| !self.is_removal(n)) {
            if let Some(verdict) = self.verdict(n, &stands, &|i| counts[i]) {
                counts[n] = verdict.is_ok();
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
        counts: &impl Fn(usize) -> bool,
    ) -> Option<Result<(), IdReason>> {
        if let Some(IdOp::Recover { identity, .. }) = self.ops.get(n)
            && self.recs.of(identity).iter().all(|r| r.node != n)
        {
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
    fn signer_stayed(&self, n: usize, counts: &impl Fn(usize) -> bool) -> Result<(), IdReason> {
        let Some(IdOp::Add {
            identity, signer, ..
        }) = self.ops.get(n)
        else {
            return Ok(());
        };
        let not_later = |y: usize| !self.graph.before(n, y);
        let (past, last) = (self.graph.past(n), self.seen_by(n));
        let who = (identity, signer);
        if current(self.ops, last, who, past, counts, not_later) {
            Ok(())
        } else {
            Err(IdReason::ConcurrentRevocation)
        }
    }

    /// The same questions as [`Ops::check`], with recoveries.
    fn check(&self, n: usize, counts: &impl Fn(usize) -> bool) -> Result<(), IdReason> {
        let Some(op) = self.ops.get(n) else {
            return Err(IdReason::BadBody);
        };
        let past = self.graph.past(n);
        let identity = op.identity();
        let taken = |device: &PublicKey| {
            let other = |i: &usize| {
                self.ops.get(*i).is_some_and(|op| op.identity() != identity) && past.contains(*i)
            };
            let used = |i: &usize| other(i) && counts(*i);
            at(&self.ops.adds, device).iter().any(used)
                || at(&self.ops.named, device).iter().any(used)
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
        if !genesis.is_some_and(|g| past.contains(g) && counts(g)) {
            return Err(IdReason::MissingGenesis);
        }
        let is_current = |device: &PublicKey| {
            let (last, who) = (self.seen_by(n), (&identity, device));
            let seen = |y: usize| past.contains(y);
            current(self.ops, last, who, past, counts, seen)
        };
        if !is_current(&op.signer()) {
            return Err(IdReason::SignerNotValid);
        }
        if self.is_removal(n) {
            return if is_current(device) {
                Ok(())
            } else {
                Err(IdReason::DeviceNotInIdentity)
            };
        }
        // Once added, named or removed, a key can't be added again. (A
        // recovery can name it: the code decides about any device.)
        let theirs = |i: &usize| {
            past.contains(*i)
                && counts(*i)
                && self.ops.get(*i).is_some_and(|op| op.identity() == identity)
        };
        let known = [&self.ops.adds, &self.ops.named]
            .iter()
            .any(|m| at(m, device).iter().any(theirs))
            || at(&self.ops.removes, &(identity, *device))
                .iter()
                .any(theirs);
        if known {
            Err(IdReason::DeviceAlreadyKnown)
        } else if taken(device) {
            Err(IdReason::DeviceKeyInUse)
        } else if self.ops.is_code(&identity, device, past) {
            Err(IdReason::KeyOfBothKinds)
        } else {
            Ok(())
        }
    }
}
