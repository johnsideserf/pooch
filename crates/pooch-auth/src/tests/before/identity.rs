//! The identity chains as they were worked out before: `Identities::resolve`
//! of `pooch-identity`, word for word but for the comments.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::rc::Rc;

use pooch_crypto::PublicKey;
use pooch_identity::{IdOp, IdReason};
use pooch_wire::body::{Body, CommunityGenesis, IdentityGenesis};
use pooch_wire::dag::BitSet;
use pooch_wire::label::Label;
use pooch_wire::{IdentityId, Kind, SignedEntry};

use super::CausalGraph;

type Parsed = Option<Result<IdOp, IdReason>>;

#[derive(Clone, Debug)]
struct Ops {
    ops: Vec<Parsed>,
    by_identity: BTreeMap<IdentityId, Vec<usize>>,
    adds: HashMap<PublicKey, Vec<usize>>,
    removes: HashMap<(IdentityId, PublicKey), Vec<usize>>,
    named: HashMap<PublicKey, Vec<usize>>,
    codes: HashMap<(IdentityId, PublicKey), Vec<usize>>,
}

#[derive(Clone, Debug)]
pub struct Identities {
    ops: Ops,
    recs: Recs,
    all: BitSet,
    labels: Vec<Option<Label<IdReason>>>,
}

fn parse_op(entry: &SignedEntry) -> Parsed {
    let e = entry.entry();
    let kind = e.kind;
    if !(kind == Kind::COMMUNITY_GENESIS
        || kind == Kind::IDENTITY_GENESIS
        || kind == Kind::DEVICE_ADD
        || kind == Kind::DEVICE_REMOVE
        || kind == Kind::IDENTITY_RECOVER)
    {
        return None;
    }
    let body = match Body::decode(kind, &e.body) {
        Ok(b) => b,
        Err(_) => return Some(Err(IdReason::BadBody)),
    };
    Some(match body {
        Body::CommunityGenesis(_) | Body::IdentityGenesis(_) if !e.author.is_zero() => {
            Err(IdReason::BadSentinel)
        }
        Body::CommunityGenesis(CommunityGenesis { recovery, .. })
        | Body::IdentityGenesis(IdentityGenesis::Person { recovery })
            if recovery == e.device =>
        {
            Err(IdReason::KeyOfBothKinds)
        }
        Body::CommunityGenesis(b) => Ok(IdOp::Genesis {
            identity: entry.id(),
            device: e.device,
            agent_of: None,
            recovery: Some(b.recovery),
        }),
        Body::IdentityGenesis(b) => Ok(IdOp::Genesis {
            identity: entry.id(),
            device: e.device,
            agent_of: b.agent_of(),
            recovery: b.recovery(),
        }),
        Body::IdentityRecover(b) => Ok(IdOp::Recover {
            identity: e.author,
            key: e.device,
            next: b.next,
            devices: b.devices,
        }),
        Body::DeviceAdd(d) => Ok(IdOp::Add {
            identity: e.author,
            signer: e.device,
            device: d.device,
        }),
        Body::DeviceRemove(d) => Ok(IdOp::Remove {
            identity: e.author,
            signer: e.device,
            device: d.device,
        }),
        _ => Err(IdReason::BadBody),
    })
}

fn at<'a, K: std::hash::Hash + Eq>(map: &'a HashMap<K, Vec<usize>>, key: &K) -> &'a [usize] {
    map.get(key).map(Vec::as_slice).unwrap_or(&[])
}

struct Views {
    last: Vec<Option<(Rc<[usize]>, usize)>>,
    asked: Vec<usize>,
}

impl Views {
    fn new(len: usize) -> Views {
        Views {
            last: vec![None; len],
            asked: vec![0; len],
        }
    }

    fn same(&self, graph: &CausalGraph, m: usize, past: &BitSet) -> bool {
        self.last[m].as_ref().is_some_and(|(turns_on, then)| {
            let then = graph.past(*then);
            turns_on
                .iter()
                .all(|&r| then.contains(r) == past.contains(r))
        })
    }
}

impl Ops {
    fn new(entries: &[SignedEntry]) -> Ops {
        let mut out = Ops {
            ops: entries.iter().map(parse_op).collect(),
            by_identity: BTreeMap::new(),
            adds: HashMap::new(),
            removes: HashMap::new(),
            named: HashMap::new(),
            codes: HashMap::new(),
        };
        for (n, op) in out.ops.iter().enumerate() {
            let Some(Ok(op)) = op else { continue };
            out.by_identity.entry(op.identity()).or_default().push(n);
            match op {
                IdOp::Genesis { device, .. } | IdOp::Add { device, .. } => {
                    out.adds.entry(*device).or_default().push(n);
                }
                IdOp::Remove {
                    identity, device, ..
                } => out.removes.entry((*identity, *device)).or_default().push(n),
                IdOp::Recover { devices, .. } => {
                    for d in devices.iter().flatten() {
                        out.named.entry(*d).or_default().push(n);
                    }
                }
            }
        }
        out
    }

    fn get(&self, node: usize) -> Option<&IdOp> {
        self.ops.get(node)?.as_ref()?.as_ref().ok()
    }

    fn claims(&self, device: &PublicKey) -> impl Iterator<Item = (usize, IdentityId)> + '_ {
        let named = at(&self.named, device).iter();
        at(&self.adds, device)
            .iter()
            .chain(named)
            .filter_map(|&n| Some((n, self.get(n)?.identity())))
    }

    fn is_code(&self, identity: &IdentityId, key: &PublicKey, past: &BitSet) -> bool {
        let named = at(&self.codes, &(*identity, *key));
        named.iter().any(|&n| past.contains(n))
    }

    fn device_state(
        &self,
        counts: &impl Fn(usize) -> bool,
        identity: &IdentityId,
        device: &PublicKey,
        set: &BitSet,
    ) -> (bool, bool) {
        let here = |n: &usize| set.contains(*n) && counts(*n);
        let mine = |n: &&usize| self.get(**n).is_some_and(|op| op.identity() == *identity);
        let added = at(&self.adds, device).iter().filter(mine).any(here);
        let removed = at(&self.removes, &(*identity, *device)).iter().any(here);
        (added, removed)
    }

    fn check(
        &self,
        graph: &CausalGraph,
        counts: &impl Fn(usize) -> bool,
        node: usize,
    ) -> Result<(), IdReason> {
        let op = match &self.ops[node] {
            Some(Ok(op)) => op,
            Some(Err(r)) => return Err(r.clone()),
            None => return Err(IdReason::BadBody),
        };
        let past = graph.past(node);
        let identity = op.identity();
        let taken = |device: &PublicKey| {
            at(&self.adds, device).iter().any(|&n| {
                past.contains(n)
                    && counts(n)
                    && self.get(n).is_some_and(|op| op.identity() != identity)
            })
        };
        let device = match op {
            IdOp::Genesis { device, .. } => {
                return if taken(device) {
                    Err(IdReason::DeviceKeyInUse)
                } else {
                    Ok(())
                };
            }
            IdOp::Add { device, .. } | IdOp::Remove { device, .. } => device,
            IdOp::Recover { .. } => return Err(IdReason::BadBody),
        };
        let genesis_ok = graph
            .idx(&identity)
            .is_some_and(|g| past.contains(g) && counts(g));
        if !genesis_ok {
            return Err(IdReason::MissingGenesis);
        }
        let current = |s: (bool, bool)| s.0 && !s.1;
        if !current(self.device_state(counts, &identity, &op.signer(), past)) {
            return Err(IdReason::SignerNotValid);
        }
        let state = self.device_state(counts, &identity, device, past);
        if matches!(op, IdOp::Remove { .. }) {
            return if current(state) {
                Ok(())
            } else {
                Err(IdReason::DeviceNotInIdentity)
            };
        }
        if state != (false, false) {
            Err(IdReason::DeviceAlreadyKnown)
        } else if taken(device) {
            Err(IdReason::DeviceKeyInUse)
        } else if self.is_code(&identity, device, past) {
            Err(IdReason::KeyOfBothKinds)
        } else {
            Ok(())
        }
    }

    fn meanwhile<'a>(
        &'a self,
        graph: &'a CausalGraph,
        node: usize,
    ) -> impl Iterator<Item = usize> + 'a {
        self.get(node)
            .map(|op| at(&self.removes, &(op.identity(), op.signer())))
            .unwrap_or(&[])
            .iter()
            .copied()
            .filter(move |&r| graph.concurrent(r, node))
    }

    fn judge(
        &self,
        graph: &CausalGraph,
        nodes: &[usize],
        set: Option<&BitSet>,
        counts: &mut [bool],
    ) -> Vec<(usize, Result<(), IdReason>)> {
        let holds = |n: usize| set.is_none_or(|s| s.contains(n));
        let mut out = Vec::new();
        for &n in nodes {
            if !holds(n) || matches!(self.get(n), Some(IdOp::Remove { .. })) {
                continue;
            }
            let mut verdict = self.check(graph, &|i| counts[i], n);
            let add = matches!(self.get(n), Some(IdOp::Add { .. }));
            if verdict.is_ok() && add && self.meanwhile(graph, n).any(|r| holds(r) && counts[r]) {
                verdict = Err(IdReason::ConcurrentRevocation);
            }
            counts[n] = verdict.is_ok();
            out.push((n, verdict));
        }
        out
    }

    fn leans_on<'a>(
        &'a self,
        graph: &'a CausalGraph,
        node: usize,
    ) -> impl Iterator<Item = usize> + 'a {
        let past = graph.past(node);
        let op = self.get(node);
        let (signer, device) = match op {
            Some(IdOp::Genesis { device, .. }) => (None, Some(device)),
            Some(IdOp::Add { signer, device, .. } | IdOp::Remove { signer, device, .. }) => {
                (Some(signer), Some(device))
            }
            Some(IdOp::Recover { .. }) | None => (None, None),
        };
        let genesis = op
            .and_then(|op| graph.idx(&op.identity()))
            .filter(|&g| matches!(self.get(g), Some(IdOp::Genesis { .. })));
        let of = |key: Option<&PublicKey>| key.map_or(&[][..], |k| at(&self.adds, k));
        let claims = matches!(op, Some(IdOp::Genesis { .. } | IdOp::Add { .. }));
        let own = move |n: &usize| self.get(*n).map(IdOp::identity) == op.map(IdOp::identity);
        let about_signer = of(signer).iter().copied().filter(own);
        let about_device = of(device).iter().copied();
        let about_device = about_device.filter(move |n| claims || own(n));
        genesis
            .into_iter()
            .chain(about_signer)
            .chain(about_device)
            .filter(move |&n| past.contains(n))
    }

    fn judge_for(&self, graph: &CausalGraph, node: usize, counts: &mut [bool], views: &mut Views) {
        let past = graph.past(node);
        let mut wanted: Vec<usize> = Vec::new();
        let mut open = vec![node];
        while let Some(n) = open.pop() {
            for m in self.leans_on(graph, n) {
                if views.asked[m] != node && !views.same(graph, m, past) {
                    views.asked[m] = node;
                    wanted.push(m);
                    open.push(m);
                }
            }
        }
        wanted.sort_unstable();
        self.judge(graph, &wanted, Some(past), counts);
        for m in wanted {
            let turns_on = match views.last[m].take() {
                Some((on, _)) => on,
                None => self.turns_on(graph, m, views),
            };
            views.last[m] = Some((turns_on, node));
        }
    }

    fn turns_on(&self, graph: &CausalGraph, node: usize, views: &Views) -> Rc<[usize]> {
        let mut all: Vec<usize> = self.meanwhile(graph, node).collect();
        let mut from: Option<Rc<[usize]>> = None;
        for d in self.leans_on(graph, node) {
            if let Some((on, _)) = &views.last[d]
                && !on.is_empty()
                && !from.as_ref().is_some_and(|f| Rc::ptr_eq(f, on))
            {
                all.extend(on.iter());
                from.get_or_insert_with(|| on.clone());
            }
        }
        all.sort_unstable();
        all.dedup();
        from.filter(|f| **f == *all).unwrap_or_else(|| all.into())
    }

    fn groups(&self) -> Vec<Vec<usize>> {
        let ids: Vec<&IdentityId> = self.by_identity.keys().collect();
        let place: HashMap<&IdentityId, usize> =
            ids.iter().enumerate().map(|(i, id)| (*id, i)).collect();
        let mut group: Vec<usize> = (0..ids.len()).collect();
        fn root(group: &mut [usize], mut i: usize) -> usize {
            while group[i] != i {
                group[i] = group[group[i]];
                i = group[i];
            }
            i
        }
        for nodes in self.adds.keys().chain(self.named.keys()).map(|k| {
            let named = at(&self.named, k).iter();
            at(&self.adds, k).iter().chain(named)
        }) {
            let mut first = None;
            for op in nodes.filter_map(|&n| self.get(n)) {
                let Some(&i) = place.get(&op.identity()) else {
                    continue;
                };
                let r = root(&mut group, i);
                let f = *first.get_or_insert(r);
                let f = root(&mut group, f);
                group[r] = f;
            }
        }
        let mut out: HashMap<usize, Vec<usize>> = HashMap::new();
        for (i, id) in ids.iter().enumerate() {
            let r = root(&mut group, i);
            out.entry(r).or_default().extend(&self.by_identity[*id]);
        }
        out.into_values()
            .map(|mut nodes| {
                nodes.sort_unstable();
                nodes
            })
            .collect()
    }
}

impl Identities {
    pub fn resolve(graph: &CausalGraph, entries: &[SignedEntry]) -> Identities {
        debug_assert_eq!(graph.len(), entries.len());
        let mut ops = Ops::new(entries);
        let mut labels: Vec<Option<Label<IdReason>>> = ops
            .ops
            .iter()
            .map(|op| match op {
                Some(Err(r)) => Some(Label::Out(r.clone())),
                _ => None,
            })
            .collect();
        let label = |v: Result<(), IdReason>| match v {
            Ok(()) => Label::In,
            Err(r) => Label::Out(r),
        };
        let recs = Recs::find(graph, &ops, &mut labels);
        ops.codes = recs.codes(&ops);
        let mut all = BitSet::default();
        (0..entries.len()).for_each(|n| all.insert(n));
        let mut counts = vec![false; entries.len()];
        let mut views = Views::new(entries.len());
        for mut nodes in ops.groups() {
            let anew = |n: &usize| ops.get(*n).is_some_and(|op| recs.any(&op.identity()));
            if nodes.iter().any(anew) {
                let verdicts = Anew::new(graph, &ops, &recs, &nodes).resolve(&all);
                for (n, verdict) in verdicts {
                    counts[n] = verdict.is_ok();
                    labels[n] = Some(label(verdict));
                }
            } else {
                nodes.retain(|&n| !matches!(ops.get(n), Some(IdOp::Recover { .. })));
                for &n in &nodes {
                    if !matches!(ops.get(n), Some(IdOp::Remove { .. })) {
                        continue;
                    }
                    ops.judge_for(graph, n, &mut counts, &mut views);
                    let verdict = ops.check(graph, &|i| counts[i], n);
                    counts[n] = verdict.is_ok();
                    labels[n] = Some(label(verdict));
                }
                for (n, verdict) in ops.judge(graph, &nodes, None, &mut counts) {
                    labels[n] = Some(label(verdict));
                }
            }
            for &n in &nodes {
                if matches!(ops.get(n), Some(IdOp::Remove { .. }))
                    && counts[n]
                    && ops.meanwhile(graph, n).any(|r| counts[r])
                {
                    labels[n] = Some(Label::Contested);
                }
            }
        }
        for r in ops.by_identity.keys().flat_map(|id| recs.of(id)) {
            labels[r.node].get_or_insert(Label::In);
        }
        for id in ops.by_identity.keys() {
            for (a, b) in recs.twice(graph, id) {
                for n in [a, b] {
                    if labels[n] == Some(Label::In) {
                        labels[n] = Some(Label::Contested);
                    }
                }
            }
        }
        Identities {
            ops,
            recs,
            all,
            labels,
        }
    }

    pub fn label(&self, node: usize) -> Option<&Label<IdReason>> {
        self.labels.get(node)?.as_ref()
    }

    pub fn op(&self, node: usize) -> Option<&IdOp> {
        self.ops.get(node)
    }

    pub fn is_effective(&self, node: usize) -> bool {
        self.label(node).is_some_and(Label::is_effective)
    }

    pub fn exists_in(&self, graph: &CausalGraph, identity: &IdentityId, set: &BitSet) -> bool {
        graph
            .idx(identity)
            .is_some_and(|g| set.contains(g) && self.is_effective(g) && self.is_genesis(g))
    }

    fn is_genesis(&self, node: usize) -> bool {
        matches!(self.op(node), Some(IdOp::Genesis { .. }))
    }

    pub fn genesis(&self, graph: &CausalGraph, identity: &IdentityId) -> Option<&IdOp> {
        let g = graph.idx(identity)?;
        if self.is_effective(g) && self.is_genesis(g) {
            self.op(g)
        } else {
            None
        }
    }

    pub fn agent_of(&self, graph: &CausalGraph, identity: &IdentityId) -> Option<IdentityId> {
        match self.genesis(graph, identity)? {
            IdOp::Genesis { agent_of, .. } => *agent_of,
            _ => None,
        }
    }

    pub fn device_valid_in(&self, identity: &IdentityId, device: &PublicKey, set: &BitSet) -> bool {
        let counts = |n: usize| self.is_effective(n);
        if !self.recs.any(identity) {
            let (added, removed) = self.ops.device_state(&counts, identity, device, set);
            return added && !removed;
        }
        let last = self.recs.last(identity, set);
        let here = |n: usize| set.contains(n);
        current(&self.ops, &last, (identity, device), set, &counts, here)
    }

    pub fn recoveries_in(&self, identity: &IdentityId, set: &BitSet) -> Vec<usize> {
        let last = self.recs.last(identity, set);
        last.into_iter().map(|r| r.node).collect()
    }

    pub fn stands(&self, graph: &CausalGraph, identity: &IdentityId, node: usize) -> bool {
        stands(graph, &self.recs.last(identity, &self.all), node)
    }

    pub fn removals(&self, identity: &IdentityId, device: &PublicKey) -> Vec<usize> {
        at(&self.ops.removes, &(*identity, *device))
            .iter()
            .copied()
            .filter(|&n| self.is_effective(n))
            .collect()
    }

    pub fn revocations(
        &self,
        graph: &CausalGraph,
        identity: &IdentityId,
        device: &PublicKey,
    ) -> Vec<usize> {
        let recs = || {
            let all = self.recs.of(identity).iter();
            all.filter(|r| r.devices.is_some() && self.is_effective(r.node))
        };
        let brought: Vec<usize> = recs()
            .filter(|r| r.brought(&self.ops, device))
            .map(|r| r.node)
            .collect();
        let puts_out = |n: &usize| !brought.iter().any(|&b| graph.concurrent(b, *n));
        let mut out = self.removals(identity, device);
        out.extend(
            recs()
                .filter(|r| !r.names(device))
                .map(|r| r.node)
                .filter(puts_out),
        );
        out
    }
}

#[derive(Clone, Debug)]
struct Rec {
    node: usize,
    key: PublicKey,
    next: PublicKey,
    devices: Option<Vec<PublicKey>>,
    kept: BitSet,
    after: BitSet,
    replaced_by: Vec<usize>,
}

impl Rec {
    fn names(&self, device: &PublicKey) -> bool {
        self.devices.as_ref().is_some_and(|d| d.contains(device))
    }

    fn brought(&self, ops: &Ops, device: &PublicKey) -> bool {
        let since = |n: &usize| self.after.contains(*n);
        self.names(device) || at(&ops.adds, device).iter().any(since)
    }

    fn lets_stand(&self, graph: &CausalGraph, n: usize) -> bool {
        n == self.node || graph.before(self.node, n) || self.kept.contains(n)
    }
}

#[derive(Clone, Debug, Default)]
struct Recs {
    of: BTreeMap<IdentityId, Vec<Rec>>,
}

impl Recs {
    fn find(graph: &CausalGraph, ops: &Ops, labels: &mut [Option<Label<IdReason>>]) -> Recs {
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

    fn of(&self, identity: &IdentityId) -> &[Rec] {
        self.of.get(identity).map_or(&[], Vec::as_slice)
    }

    fn codes(&self, ops: &Ops) -> HashMap<(IdentityId, PublicKey), Vec<usize>> {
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

    fn any(&self, identity: &IdentityId) -> bool {
        self.of(identity).iter().any(|r| r.devices.is_some())
    }

    fn twice(&self, graph: &CausalGraph, identity: &IdentityId) -> Vec<(usize, usize)> {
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

    fn last(&self, identity: &IdentityId, set: &BitSet) -> Vec<&Rec> {
        last(self.of(identity), set)
    }
}

fn last<'a>(all: &'a [Rec], set: &BitSet) -> Vec<&'a Rec> {
    let here = |r: &&Rec| r.devices.is_some() && set.contains(r.node);
    let replaced = |r: &Rec| r.replaced_by.iter().any(|&l| set.contains(l));
    all.iter().filter(here).filter(|r| !replaced(r)).collect()
}

fn stands(graph: &CausalGraph, last: &[&Rec], n: usize) -> bool {
    last.is_empty() || last.iter().any(|r| r.lets_stand(graph, n))
}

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
    if known(next) {
        return Err(IdReason::BadRecovery);
    }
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

fn current(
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

struct Anew<'a> {
    graph: &'a CausalGraph,
    ops: &'a Ops,
    recs: &'a Recs,
    nodes: &'a [usize],
    before: HashMap<usize, Vec<&'a Rec>>,
    recoveries: Vec<usize>,
    removals: HashMap<usize, Result<(), IdReason>>,
}

type Verdicts = Vec<(usize, Result<(), IdReason>)>;

impl<'a> Anew<'a> {
    fn new(graph: &'a CausalGraph, ops: &'a Ops, recs: &'a Recs, nodes: &'a [usize]) -> Anew<'a> {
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

    fn standing(&self, set: &BitSet) -> impl Fn(usize) -> bool {
        let mut last: BTreeMap<IdentityId, Vec<&Rec>> = BTreeMap::new();
        for op in self.nodes.iter().filter_map(|&n| self.ops.get(n)) {
            let id = op.identity();
            last.entry(id).or_insert_with(|| self.recs.last(&id, set));
        }
        move |n| {
            if matches!(self.ops.get(n), Some(IdOp::Genesis { .. })) {
                return true;
            }
            let id = self.ops.get(n).map(IdOp::identity);
            let last = id.and_then(|id| last.get(&id));
            stands(self.graph, last.map_or(&[], Vec::as_slice), n)
        }
    }

    fn resolve(mut self, all: &BitSet) -> Verdicts {
        let mut early = vec![false; self.graph.len()];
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

    fn judge_removal(&self, n: usize) -> Result<(), IdReason> {
        let past = self.graph.past(n);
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
