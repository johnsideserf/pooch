//! The chain entries, where to find them, and what each one's own past says
//! about it.
//!
//! The rules ask the same few things of every entry: was this device added,
//! was it removed, does somebody else have it. Each goes by a list of the
//! entries that can matter, which is nearly always short. Somebody can make
//! one long, and those are asked as sets ([`NodeList`]).

use std::collections::{BTreeMap, HashMap};
use std::rc::Rc;

use pooch_crypto::PublicKey;
use pooch_wire::IdentityId;
use pooch_wire::dag::{BitSet, CausalGraph, NodeList, Nodes};

use crate::{IdOp, IdReason};

pub(crate) type Parsed = Option<Result<IdOp, IdReason>>;

/// From how many entries on a list is a long one.
pub(crate) const MANY: usize = if cfg!(test) { 3 } else { 32 };

/// Which entries count, for somebody.
pub(crate) trait Counts {
    fn one(&self, node: usize) -> bool;

    /// All of them, if they are known.
    fn all(&self) -> Option<&BitSet> {
        None
    }
}

impl Counts for BitSet {
    fn one(&self, node: usize) -> bool {
        self.contains(node)
    }

    fn all(&self) -> Option<&BitSet> {
        Some(self)
    }
}

/// [`Counts`], worked out for each that is asked about.
pub(crate) struct Asked<F>(pub(crate) F);

impl<F: Fn(usize) -> bool> Counts for Asked<F> {
    fn one(&self, node: usize) -> bool {
        self.0(node)
    }
}

/// Is one of `list` in `set` that counts?
pub(crate) fn any(list: Option<&NodeList>, set: &impl Nodes, counts: &impl Counts) -> bool {
    let Some(list) = list else {
        return false;
    };
    match counts.all() {
        Some(c) => list.last_in(set, c).is_some(),
        None => {
            let mut all = list.nodes().iter();
            all.any(|&n| set.has(n) && counts.one(n))
        }
    }
}

/// Those who claim a device key, whether that counts or not.
#[derive(Clone, Debug, Default)]
struct Claims {
    /// Every genesis and addition that names it.
    adds: NodeList,
    /// Of how many identities these are.
    identities: usize,
}

/// The chain entries and where to find them.
#[derive(Clone, Debug, Default)]
pub(crate) struct Ops {
    ops: Vec<Parsed>,
    /// All that are well formed, in index order.
    chain: Vec<usize>,
    /// Every op of an identity, in index order.
    pub(crate) by_identity: BTreeMap<IdentityId, Vec<usize>>,
    /// Geneses and additions per device key, of any identity.
    claims: HashMap<PublicKey, Claims>,
    /// The same of one identity.
    adds: HashMap<(IdentityId, PublicKey), NodeList>,
    /// Removals per (identity, removed device).
    removes: HashMap<(IdentityId, PublicKey), NodeList>,
    /// Recoveries per device key they name, of any identity (spike 17).
    named: HashMap<PublicKey, Vec<usize>>,
    /// Who has ever claimed a device key, in any of these ways; `None` if
    /// more than one identity did.
    whose: HashMap<PublicKey, Option<IdentityId>>,
    /// Who names a key as an identity's recovery key: its genesis and those
    /// of its recoveries that count. (Anybody can write one that doesn't.)
    codes: HashMap<(IdentityId, PublicKey), NodeList>,
}

/// What [`Ops::judge_for`] remembers from one removal to the next.
///
/// Whether an addition counts depends on which removals the viewer holds,
/// and only a few of those can matter to it. Two viewers who hold the same
/// ones of those get the same answer, so it isn't worked out twice.
pub(crate) struct Views {
    /// Per op that was judged: the removals its answer can turn on.
    turns_on: Vec<Option<Rc<[usize]>>>,
    /// Per op: the removals it was last judged for, and the answers. More
    /// than one, because removals can take turns in what they have seen.
    said: Vec<Vec<(usize, bool)>>,
    /// Per op: the removal it was last asked about for.
    asked: Vec<usize>,
}

/// How many answers are kept for each.
const ANSWERS: usize = 4;

impl Views {
    pub(crate) fn new(len: usize) -> Views {
        Views {
            turns_on: vec![None; len],
            said: vec![Vec::new(); len],
            // Index 0 is the community genesis, never a removal.
            asked: vec![0; len],
        }
    }

    /// An answer for `m` that is right for someone who holds `past` too.
    fn known(&self, graph: &CausalGraph, m: usize, past: &impl Nodes) -> Option<bool> {
        let on = self.turns_on[m].as_ref()?;
        let same = |then: usize| {
            let then = graph.past(then);
            on.iter().all(|&r| then.contains(r) == past.has(r))
        };
        let mut said = self.said[m].iter().rev();
        said.find(|(then, _)| same(*then)).map(|(_, ok)| *ok)
    }
}

impl Ops {
    /// Adds the op of the next entry.
    pub(crate) fn push(&mut self, op: Parsed) {
        let n = self.ops.len();
        if let Some(Ok(op)) = &op {
            let id = op.identity();
            self.chain.push(n);
            self.by_identity.entry(id).or_default().push(n);
            match op {
                IdOp::Genesis { device, .. } | IdOp::Add { device, .. } => {
                    let own = self.adds.entry((id, *device)).or_default();
                    let claims = self.claims.entry(*device).or_default();
                    claims.identities += usize::from(own.nodes().is_empty());
                    own.push(n, MANY);
                    claims.adds.push(n, MANY);
                    self.claimed_by(id, *device);
                }
                IdOp::Remove { device, .. } => {
                    let of = self.removes.entry((id, *device)).or_default();
                    of.push(n, MANY);
                }
                IdOp::Recover { devices, .. } => {
                    for d in devices.iter().flatten() {
                        self.named.entry(*d).or_default().push(n);
                        self.claimed_by(id, *d);
                    }
                }
            }
            if let IdOp::Genesis {
                recovery: Some(code),
                ..
            } = op
            {
                self.name_code(id, *code, n);
            }
        }
        self.ops.push(op);
    }

    fn claimed_by(&mut self, id: IdentityId, device: PublicKey) {
        let whose = self.whose.entry(device).or_insert(Some(id));
        if *whose != Some(id) {
            *whose = None;
        }
    }

    /// Whether nobody but `identity` ever claimed `device`. (Somebody can
    /// name the same one thousands of times, so that is asked before each
    /// claim is looked at.)
    pub(crate) fn only_of(&self, identity: &IdentityId, device: &PublicKey) -> bool {
        let whose = self.whose.get(device);
        whose.is_none_or(|w| w.as_ref() == Some(identity))
    }

    /// Notes that the entry at `n` makes `code` one of the identity's.
    pub(crate) fn name_code(&mut self, id: IdentityId, code: PublicKey, n: usize) {
        self.codes.entry((id, code)).or_default().push(n, MANY);
    }

    pub(crate) fn len(&self) -> usize {
        self.ops.len()
    }

    /// The entries as they were read, for every entry of the log.
    pub(crate) fn parsed(&self) -> &[Parsed] {
        &self.ops
    }

    pub(crate) fn get(&self, node: usize) -> Option<&IdOp> {
        self.ops.get(node)?.as_ref()?.as_ref().ok()
    }

    /// Every recovery that is well formed, whether it counts or not.
    pub(crate) fn recoveries(&self) -> impl Iterator<Item = usize> + '_ {
        let recovers = |n: &usize| matches!(self.get(*n), Some(IdOp::Recover { .. }));
        self.chain.iter().copied().filter(recovers)
    }

    pub(crate) fn is_removal(&self, node: usize) -> bool {
        matches!(self.get(node), Some(IdOp::Remove { .. }))
    }

    /// The geneses and additions with which `identity` claims `device`.
    pub(crate) fn adds(&self, identity: &IdentityId, device: &PublicKey) -> Option<&NodeList> {
        self.adds.get(&(*identity, *device))
    }

    pub(crate) fn removes(&self, identity: &IdentityId, device: &PublicKey) -> Option<&NodeList> {
        self.removes.get(&(*identity, *device))
    }

    /// The recoveries that name `device`.
    pub(crate) fn named(&self, device: &PublicKey) -> &[usize] {
        self.named.get(device).map_or(&[], Vec::as_slice)
    }

    /// Every genesis and addition that names `device`.
    fn claimed(&self, device: &PublicKey) -> &[usize] {
        let of = self.claims.get(device);
        of.map_or(&[], |c| c.adds.nodes())
    }

    /// Every op that says `device` belongs to an identity, and to which,
    /// whether it counts or not.
    pub(crate) fn claims(
        &self,
        device: &PublicKey,
    ) -> impl Iterator<Item = (usize, IdentityId)> + '_ {
        let all = self.claimed(device).iter().chain(self.named(device));
        all.filter_map(|&n| Some((n, self.get(n)?.identity())))
    }

    /// Does an identity other than this one have `device` by a genesis or
    /// addition in `past` that counts?
    pub(crate) fn taken(
        &self,
        identity: &IdentityId,
        device: &PublicKey,
        past: &impl Nodes,
        counts: &impl Counts,
    ) -> bool {
        let Some(claims) = self.claims.get(device) else {
            return false;
        };
        let own = self.adds(identity, device);
        if claims.identities == usize::from(own.is_some()) {
            return false;
        }
        if let (Some(all), Some(c)) = (claims.adds.bits(), counts.all()) {
            if claims.adds.last_in(past, c).is_none() {
                return false;
            }
            let mut others = all.clone();
            match own.map(|o| (o.bits(), o.nodes())) {
                Some((Some(own), _)) => others.take_out(own),
                Some((None, own)) => own.iter().for_each(|n| others.remove(*n)),
                None => {}
            }
            return past.last_with(&[&others, c]).is_some();
        }
        let of_other = |n: usize| self.get(n).is_some_and(|op| op.identity() != *identity);
        let mut all = claims.adds.nodes().iter();
        all.any(|&n| past.has(n) && counts.one(n) && of_other(n))
    }

    /// Is `key` one of `identity`'s recovery keys, as far as `past` says?
    pub(crate) fn is_code(
        &self,
        identity: &IdentityId,
        key: &PublicKey,
        past: &impl Nodes,
    ) -> bool {
        let named = self.codes.get(&(*identity, *key));
        any(named, past, &Asked(|_| true))
    }

    /// Was `device` ever added to `identity`, and ever removed from it, by
    /// the ops in `set` that count?
    pub(crate) fn device_state(
        &self,
        counts: &impl Counts,
        identity: &IdentityId,
        device: &PublicKey,
        set: &impl Nodes,
    ) -> (bool, bool) {
        let added = any(self.adds(identity, device), set, counts);
        let removed = any(self.removes(identity, device), set, counts);
        (added, removed)
    }

    /// What an entry's own past says about it. `counts` answers for the
    /// ops in that past.
    pub(crate) fn check(
        &self,
        graph: &CausalGraph,
        counts: &impl Counts,
        node: usize,
    ) -> Result<(), IdReason> {
        let op = match &self.ops[node] {
            Some(Ok(op)) => op,
            Some(Err(r)) => return Err(r.clone()),
            None => return Err(IdReason::BadBody),
        };
        let past = graph.past(node);
        let identity = op.identity();
        let device = match op {
            IdOp::Genesis { device, .. } => {
                return if self.taken(&identity, device, &past, counts) {
                    Err(IdReason::DeviceKeyInUse)
                } else {
                    Ok(())
                };
            }
            IdOp::Add { device, .. } | IdOp::Remove { device, .. } => device,
            // Judged by its key (`recovery`), never here.
            IdOp::Recover { .. } => return Err(IdReason::BadBody),
        };
        // The identity's genesis must be an ancestor that counts.
        let genesis_ok = graph
            .idx(&identity)
            .is_some_and(|g| past.contains(g) && counts.one(g));
        if !genesis_ok {
            return Err(IdReason::MissingGenesis);
        }
        let current = |s: (bool, bool)| s.0 && !s.1;
        if !current(self.device_state(counts, &identity, &op.signer(), &past)) {
            return Err(IdReason::SignerNotValid);
        }
        let state = self.device_state(counts, &identity, device, &past);
        if matches!(op, IdOp::Remove { .. }) {
            return if current(state) {
                Ok(())
            } else {
                Err(IdReason::DeviceNotInIdentity)
            };
        }
        if state != (false, false) {
            Err(IdReason::DeviceAlreadyKnown)
        } else if self.taken(&identity, device, &past, counts) {
            Err(IdReason::DeviceKeyInUse)
        } else if self.is_code(&identity, device, &past) {
            Err(IdReason::KeyOfBothKinds)
        } else {
            Ok(())
        }
    }

    /// One of `gone`, if there is one, that removes the device that signed
    /// `node` and neither saw it nor was seen by it.
    pub(crate) fn meanwhile(
        &self,
        graph: &CausalGraph,
        node: usize,
        gone: &BitSet,
    ) -> Option<usize> {
        let op = self.get(node)?;
        let removes = self.removes(&op.identity(), &op.signer())?;
        removes.apart(graph, node, gone)
    }

    /// Judges the geneses and additions among `nodes`, as someone who holds
    /// `gone` of the removals that count. `counts` already has the answer
    /// for every removal, and gets the ones for the rest. `nodes` must list
    /// parents before children.
    pub(crate) fn judge(
        &self,
        graph: &CausalGraph,
        nodes: impl Iterator<Item = usize>,
        gone: &BitSet,
        counts: &mut BitSet,
        mut said: impl FnMut(usize, Result<(), IdReason>),
    ) {
        for n in nodes {
            if self.is_removal(n) {
                continue;
            }
            let mut verdict = self.check(graph, counts, n);
            let add = matches!(self.get(n), Some(IdOp::Add { .. }));
            if verdict.is_ok() && add && self.meanwhile(graph, n, gone).is_some() {
                verdict = Err(IdReason::ConcurrentRevocation);
            }
            put(counts, n, verdict.is_ok());
            said(n, verdict);
        }
    }

    /// The geneses and additions in the past of `node` that [`Ops::check`]
    /// asks about for it: who its signer is, and what is known of the
    /// device it names.
    pub(crate) fn leans_on<'a>(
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
        let own = |key: Option<&PublicKey>| {
            let list = op.zip(key).and_then(|(op, k)| self.adds(&op.identity(), k));
            list.map_or(&[][..], NodeList::nodes)
        };
        // Who else has the key matters only to whoever claims it (`taken`).
        let claims = matches!(op, Some(IdOp::Genesis { .. } | IdOp::Add { .. }));
        let about_device = match device {
            Some(d) if claims => self.claimed(d),
            d => own(d),
        };
        genesis
            .into_iter()
            .chain(own(signer).iter().copied())
            .chain(about_device.iter().copied())
            .filter(move |&n| past.contains(n))
    }

    /// Brings `counts` up to date for whatever [`Ops::check`] asks about
    /// removal `node`, as its signer saw it, and leaves out what it doesn't
    /// ask about (spike 16: a long chain used to be judged from its start
    /// for every removal in it). `gone` has every earlier removal that
    /// counts.
    pub(crate) fn judge_for(
        &self,
        graph: &CausalGraph,
        node: usize,
        gone: &BitSet,
        counts: &mut BitSet,
        views: &mut Views,
    ) {
        let past = graph.past(node);
        let mut wanted: Vec<usize> = Vec::new();
        // Not a recursion: a chain can be longer than the stack is deep.
        let mut open = vec![node];
        while let Some(n) = open.pop() {
            for m in self.leans_on(graph, n) {
                if views.asked[m] == node {
                    continue;
                }
                views.asked[m] = node;
                if let Some(ok) = views.known(graph, m, &past) {
                    put(counts, m, ok);
                } else {
                    wanted.push(m);
                    open.push(m);
                }
            }
        }
        if wanted.is_empty() {
            return;
        }
        // Lower indices are parents: in order.
        wanted.sort_unstable();
        let mut held = gone.clone();
        past.keep_in(&mut held);
        self.judge(graph, wanted.iter().copied(), &held, counts, |_, _| {});
        for m in wanted {
            if views.turns_on[m].is_none() {
                views.turns_on[m] = Some(self.turns_on(graph, m, views));
            }
            let said = &mut views.said[m];
            if said.len() == ANSWERS {
                said.remove(0);
            }
            said.push((node, counts.contains(m)));
        }
    }

    /// The removals the answer for `node` can turn on: those of its signer
    /// that happened meanwhile, and the same for all it leans on.
    fn turns_on(&self, graph: &CausalGraph, node: usize, views: &Views) -> Rc<[usize]> {
        let op = self.get(node);
        let gone = op.and_then(|op| self.removes(&op.identity(), &op.signer()));
        let gone = gone.map_or(&[][..], NodeList::nodes).iter().copied();
        let mut all: Vec<usize> = gone.filter(|&r| graph.concurrent(r, node)).collect();
        let mut from: Option<Rc<[usize]>> = None;
        for d in self.leans_on(graph, node) {
            if let Some(on) = &views.turns_on[d]
                && !on.is_empty()
                && !from.as_ref().is_some_and(|f| Rc::ptr_eq(f, on))
            {
                all.extend(on.iter());
                from.get_or_insert_with(|| on.clone());
            }
        }
        all.sort_unstable();
        all.dedup();
        // A chain usually hands on the same ones: keep them once.
        from.filter(|f| **f == *all).unwrap_or_else(|| all.into())
    }

    /// Every chain entry in `set`, in two parts: the groups of identities in
    /// which somebody `recovered`, and the rest. Identities are in one group if
    /// their chains can depend on each other, because they name the same
    /// device key: usually each is by itself. All in index order (parents
    /// first).
    pub(crate) fn groups(
        &self,
        set: &BitSet,
        recovered: impl Fn(&IdentityId) -> bool,
    ) -> (Vec<Vec<usize>>, Vec<usize>) {
        let chain = self.chain.iter().copied().filter(|&n| set.contains(n));
        if !self.by_identity.keys().any(&recovered) {
            return (Vec::new(), chain.collect());
        }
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
        for nodes in self
            .claims
            .keys()
            .chain(self.named.keys())
            .map(|k| self.claimed(k).iter().chain(self.named(k)))
        {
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
        let mut anew: BTreeMap<usize, Vec<usize>> = BTreeMap::new();
        for (i, id) in ids.iter().enumerate() {
            if recovered(id) {
                anew.entry(root(&mut group, i)).or_default();
            }
        }
        let mut rest = Vec::new();
        for n in chain {
            let i = self.get(n).and_then(|op| place.get(&op.identity()));
            let of = i.and_then(|&i| anew.get_mut(&root(&mut group, i)));
            of.unwrap_or(&mut rest).push(n);
        }
        (anew.into_values().collect(), rest)
    }
}

pub(crate) fn put(set: &mut BitSet, n: usize, is_in: bool) {
    if is_in {
        set.insert(n);
    } else {
        set.remove(n);
    }
}
