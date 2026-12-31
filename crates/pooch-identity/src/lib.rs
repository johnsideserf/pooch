//! # pooch-identity
//!
//! Per-community identity chains (protocol-outline §4.1, DD §6).
//!
//! - **No master key.** An identity is a chain of signed device entries:
//!   a genesis signed by the first device, then `device_add` and
//!   `device_remove`.
//! - **Identity ID = hash of the genesis entry.** The community genesis is
//!   also the founder's identity genesis, so the founder's identity ID equals
//!   the community ID. Every other identity starts with `identity_genesis`.
//! - **Any current device can add or revoke another**, including itself.
//! - **Every removal stands** (spike 15). A `device_remove` counts if its
//!   signer was a current device, and the target too, **as far as the signer
//!   could know**: judged from the entry's own causal past and nothing else.
//!   Whatever anyone signs later, or pretends to have signed earlier, can't
//!   undo it. So a device that is removed can't take its own removal down.
//! - **Strong removal for additions.** A `device_add` signed by device D that
//!   is concurrent with a removal of D is invalid (this is what stops a
//!   stolen device from enrolling a new one behind the owner's back), and so
//!   is everything that relied on it, except removals.
//! - **Concurrent mutual removal removes both** (and circles of removals
//!   remove all their members). If that was all of them, nobody can be that
//!   identity any more, unless they have its recovery code.
//! - A removed device key can't be added again, and a device key belongs to
//!   one identity only.
//! - **A recovery code has the last word** (spike 17). An
//!   `identity_recover`, signed with the key made from it, names the
//!   identity's devices anew, whatever any device signed. The rules are in
//!   the `recovery` module, the code itself is [`RecoveryCode`]. The public
//!   half is in the genesis, so no device can add, swap or remove it. An
//!   identity without one has none for good.
//!
//! ## Why removals look only at their own past
//!
//! Up to spike 14 a removal could itself be knocked out, by a concurrent
//! removal of its signer. A thief who holds a device being removed can
//! always make one: directly, through a device added in secret,
//! or through one added long before. Any rule that lets *some* concurrent
//! entries void a removal has to tell the thief's devices from the owner's,
//! and nothing in the signed history does: they are all equals.
//!
//! The price: a removed device can still sign removals that pretend not to
//! know of its own, for as long as it exists, and those stand too. That
//! reaches every device that existed when it was removed, and what those
//! did since; up to spike 14 it reached only the one that removed it. See
//! `docs/poc/spike-15.md`.
//!
//! ## Why this has one answer
//!
//! A removal depends only on its past, which is the same for everyone who
//! holds it. An addition depends on its past and on the removals of its
//! signer. So nothing ever waits on itself: there are no circles to break,
//! and the result can't depend on the order entries arrived in. Recoveries
//! come before both, and depend on their past alone.
//!
//! ## Where chains live
//!
//! The entry structure (§5.2) has no field for "identity chain heads", but
//! validation step 3 needs "the author's device was valid at the cited
//! heads". So chain entries are written **into the membership log**: their
//! parents are membership heads, and "valid at these heads" means "valid in
//! the chain entries in the causal past of these membership heads". A
//! content entry cites membership heads through `auth_heads`.
//!
//! Nothing here looks at membership entries (roles, bans), so a circle that
//! mixes both kinds can't exist either: the chains are settled first, and
//! `pooch-auth` builds on the answer.

use std::collections::{BTreeMap, HashMap};
use std::fmt;
use std::rc::Rc;

use pooch_crypto::PublicKey;
use pooch_wire::body::{Body, CommunityGenesis, IdentityGenesis};
use pooch_wire::dag::{BitSet, CausalGraph};
use pooch_wire::label::Label;
use pooch_wire::{EntryId, IdentityId, Kind, SignedEntry};

mod code;
mod recovery;

pub use code::{CodeError, CodeText, GROUPS, RecoveryCode};
use recovery::{Anew, Recs};

/// What an identity-chain entry does.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum IdOp {
    /// Starts identity `identity` with first device `device`.
    Genesis {
        /// The new identity (the entry's own ID).
        identity: IdentityId,
        /// The first device.
        device: PublicKey,
        /// Agent identities name their owner here.
        agent_of: Option<IdentityId>,
        /// The public half of the first recovery code (spike 17).
        recovery: Option<PublicKey>,
    },
    /// The recovery code whose key is `key` starts `identity`'s devices
    /// anew, or only makes way for the next code (spike 17).
    Recover {
        /// The identity.
        identity: IdentityId,
        /// The recovery key that signed.
        key: PublicKey,
        /// The next one.
        next: PublicKey,
        /// The devices from here on; `None` only replaces the code.
        devices: Option<Vec<PublicKey>>,
    },
    /// `signer` adds `device` to `identity`.
    Add {
        /// The identity.
        identity: IdentityId,
        /// The device that signed.
        signer: PublicKey,
        /// The new device.
        device: PublicKey,
    },
    /// `signer` revokes `device` from `identity`.
    Remove {
        /// The identity.
        identity: IdentityId,
        /// The device that signed.
        signer: PublicKey,
        /// The revoked device.
        device: PublicKey,
    },
}

impl IdOp {
    /// The identity this op belongs to.
    pub fn identity(&self) -> IdentityId {
        match self {
            IdOp::Genesis { identity, .. }
            | IdOp::Recover { identity, .. }
            | IdOp::Add { identity, .. }
            | IdOp::Remove { identity, .. } => *identity,
        }
    }

    /// The device that signed the op. For a recovery: its key, which is no
    /// device's.
    pub fn signer(&self) -> PublicKey {
        match self {
            IdOp::Genesis { device, .. } => *device,
            IdOp::Recover { key, .. } => *key,
            IdOp::Add { signer, .. } | IdOp::Remove { signer, .. } => *signer,
        }
    }
}

/// Why an identity-chain entry is invalid.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum IdReason {
    /// The body did not decode.
    BadBody,
    /// A genesis entry whose `author` is not the zero sentinel.
    BadSentinel,
    /// The identity's genesis is not in the entry's causal past (or is
    /// itself invalid).
    MissingGenesis,
    /// The signing device was not a current device of the identity at the
    /// entry's parents.
    SignerNotValid,
    /// The device was already added to (or revoked from) this identity.
    DeviceAlreadyKnown,
    /// The device key is already used by another identity.
    DeviceKeyInUse,
    /// The device to revoke is not a current device of the identity.
    DeviceNotInIdentity,
    /// An addition whose signer was removed concurrently (strong removal).
    ConcurrentRevocation,
    /// A recovery of an identity that has no recovery code (spike 17).
    NoRecoveryCode,
    /// A recovery signed with another key than the identity's.
    WrongRecoveryKey,
    /// A recovery signed with a key that had been used by then.
    RecoveryKeyUsed,
    /// A recovery that names a device somebody else has, or a next code
    /// that isn't new.
    BadRecovery,
    /// A recovery key can't be a device's too, nor the other way round: an
    /// entry signed with it could pass for either.
    KeyOfBothKinds,
    /// Undone by a later recovery with the identity's code.
    Overruled,
}

impl fmt::Display for IdReason {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let s = match self {
            IdReason::BadBody => "body did not decode",
            IdReason::BadSentinel => "genesis author must be zero",
            IdReason::MissingGenesis => "identity genesis not in causal past",
            IdReason::SignerNotValid => "signing device not valid in identity",
            IdReason::DeviceAlreadyKnown => "device already added or revoked",
            IdReason::DeviceKeyInUse => "device key used by another identity",
            IdReason::DeviceNotInIdentity => "device not in identity",
            IdReason::ConcurrentRevocation => "signer revoked concurrently",
            IdReason::NoRecoveryCode => "identity has no recovery code",
            IdReason::WrongRecoveryKey => "not signed with the identity's recovery key",
            IdReason::RecoveryKeyUsed => "recovery key already used",
            IdReason::BadRecovery => "recovery contradicts its own past",
            IdReason::KeyOfBothKinds => "recovery key used for a device",
            IdReason::Overruled => "undone by a recovery",
        };
        f.write_str(s)
    }
}

type Parsed = Option<Result<IdOp, IdReason>>;

/// The chain entries and where to find them.
#[derive(Clone, Debug)]
struct Ops {
    ops: Vec<Parsed>,
    /// Every op of an identity, in index order.
    by_identity: BTreeMap<IdentityId, Vec<usize>>,
    /// Geneses and additions per device key, of any identity.
    adds: HashMap<PublicKey, Vec<usize>>,
    /// Removals per (identity, removed device).
    removes: HashMap<(IdentityId, PublicKey), Vec<usize>>,
    /// Recoveries per device key they name, of any identity (spike 17).
    named: HashMap<PublicKey, Vec<usize>>,
    /// Who names a key as an identity's recovery key: its genesis and those
    /// of its recoveries that count. (Anybody can write one that doesn't.)
    codes: HashMap<(IdentityId, PublicKey), Vec<usize>>,
}

/// The resolved identity chains of one community's membership log.
#[derive(Clone, Debug)]
pub struct Identities {
    ops: Ops,
    recs: Recs,
    /// Every entry of the log.
    all: BitSet,
    labels: Vec<Option<Label<IdReason>>>,
}

/// Parses the identity op of an entry, if it is an identity-chain kind.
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

/// What [`Ops::judge_for`] remembers from one removal to the next.
///
/// Whether an addition counts depends on which removals the viewer holds,
/// and only a few of those can matter to it. Two viewers who hold the same
/// ones of those get the same answer, so it isn't worked out twice.
struct Views {
    /// Per op that was judged: the removals its answer can turn on, and the
    /// removal it was last judged for.
    last: Vec<Option<(Rc<[usize]>, usize)>>,
    /// Per op: the removal it was last asked about for.
    asked: Vec<usize>,
}

impl Views {
    fn new(len: usize) -> Views {
        Views {
            last: vec![None; len],
            // Index 0 is the community genesis, never a removal.
            asked: vec![0; len],
        }
    }

    /// Is the last answer for `m` right for someone who holds `past` too?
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

    /// Every op that says `device` belongs to an identity, and to which,
    /// whether it counts or not.
    fn claims(&self, device: &PublicKey) -> impl Iterator<Item = (usize, IdentityId)> + '_ {
        let named = at(&self.named, device).iter();
        at(&self.adds, device)
            .iter()
            .chain(named)
            .filter_map(|&n| Some((n, self.get(n)?.identity())))
    }

    /// Is `key` one of `identity`'s recovery keys, as far as `past` says?
    fn is_code(&self, identity: &IdentityId, key: &PublicKey, past: &BitSet) -> bool {
        let named = at(&self.codes, &(*identity, *key));
        named.iter().any(|&n| past.contains(n))
    }

    /// Was `device` ever added to `identity`, and ever removed from it, by
    /// the ops in `set` that count?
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

    /// What an entry's own past says about it. `counts` answers for the
    /// ops in that past.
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
        // True if another identity uses this key.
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
            // Judged by its key (`recovery`), never here.
            IdOp::Recover { .. } => return Err(IdReason::BadBody),
        };
        // The identity's genesis must be an ancestor that counts.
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

    /// Removals of the device that signed `node` that neither saw it nor
    /// were seen by it.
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

    /// Judges the geneses and additions among `nodes` that are in `set`
    /// (all of them if `None`), as someone who holds just `set` does.
    /// `counts` already has the answer for every removal in `set`, and gets
    /// the ones for the rest. `nodes` must list parents before children.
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

    /// The geneses and additions in the past of `node` that [`Ops::check`]
    /// asks about for it: who its signer is, and what is known of the
    /// device it names.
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
        // Who else has the key matters only to whoever claims it (`taken`).
        // Asking about others for a removal would lead into a chain of
        // another group, which may not have been worked out yet.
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

    /// Brings `counts` up to date for whatever [`Ops::check`] asks about
    /// removal `node`, as its signer saw it, and leaves out what it doesn't
    /// ask about (spike 16: a long chain used to be judged from its start
    /// for every removal in it).
    fn judge_for(&self, graph: &CausalGraph, node: usize, counts: &mut [bool], views: &mut Views) {
        let past = graph.past(node);
        let mut wanted: Vec<usize> = Vec::new();
        // Not a recursion: a chain can be longer than the stack is deep.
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
        // Lower indices are parents: in order.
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

    /// The removals the answer for `node` can turn on: those of its signer
    /// that happened meanwhile, and the same for all it leans on.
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
        // A chain usually hands on the same ones: keep them once.
        from.filter(|f| **f == *all).unwrap_or_else(|| all.into())
    }

    /// The identities whose chains can depend on each other, because they
    /// name the same device key: usually each one by itself. Per group, its
    /// ops in index order (parents first).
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
    /// Resolves every identity chain in a membership log. `entries[i]` must
    /// be the entry at index `i` of `graph`.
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
        // 0. Recoveries, by their own past (spike 17).
        let recs = Recs::find(graph, &ops, &mut labels);
        ops.codes = recs.codes(&ops);
        let mut all = BitSet::default();
        (0..entries.len()).for_each(|n| all.insert(n));
        // Which ops count. For removals that is settled once and for all;
        // for the others it is worked out anew for each view that matters.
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
                // Nobody here started anew: what is left of recoveries only
                // replaces a code, and touches no device.
                nodes.retain(|&n| !matches!(ops.get(n), Some(IdOp::Recover { .. })));
                // 1. Removals, each as its own signer saw things. An index
                //    is only used to visit parents first.
                for &n in &nodes {
                    if !matches!(ops.get(n), Some(IdOp::Remove { .. })) {
                        continue;
                    }
                    ops.judge_for(graph, n, &mut counts, &mut views);
                    let verdict = ops.check(graph, &|i| counts[i], n);
                    counts[n] = verdict.is_ok();
                    labels[n] = Some(label(verdict));
                }
                // 2. The rest, knowing everything.
                for (n, verdict) in ops.judge(graph, &nodes, None, &mut counts) {
                    labels[n] = Some(label(verdict));
                }
            }
            // 3. A removal whose signer was removed meanwhile stands all
            //    the same, and says so.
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
        // The same code, used twice without knowing: both count.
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

    /// The label of an identity-chain entry (`None` for other kinds). A
    /// `Contested` removal is one whose signer was removed at the same
    /// time: it counts like any other.
    pub fn label(&self, node: usize) -> Option<&Label<IdReason>> {
        self.labels.get(node)?.as_ref()
    }

    /// The parsed op of an identity-chain entry.
    pub fn op(&self, node: usize) -> Option<&IdOp> {
        self.ops.get(node)
    }

    /// True if the entry at `node` is an effective identity-chain entry.
    pub fn is_effective(&self, node: usize) -> bool {
        self.label(node).is_some_and(Label::is_effective)
    }

    /// True if `identity` has an effective genesis inside `set`.
    pub fn exists_in(&self, graph: &CausalGraph, identity: &IdentityId, set: &BitSet) -> bool {
        graph
            .idx(identity)
            .is_some_and(|g| set.contains(g) && self.is_effective(g) && self.is_genesis(g))
    }

    fn is_genesis(&self, node: usize) -> bool {
        matches!(self.op(node), Some(IdOp::Genesis { .. }))
    }

    /// The genesis op of an identity, if its genesis is effective.
    pub fn genesis(&self, graph: &CausalGraph, identity: &IdentityId) -> Option<&IdOp> {
        let g = graph.idx(identity)?;
        if self.is_effective(g) && self.is_genesis(g) {
            self.op(g)
        } else {
            None
        }
    }

    /// For an agent identity, the owner its genesis names.
    pub fn agent_of(&self, graph: &CausalGraph, identity: &IdentityId) -> Option<IdentityId> {
        match self.genesis(graph, identity)? {
            IdOp::Genesis { agent_of, .. } => *agent_of,
            _ => None,
        }
    }

    /// Was `device` a current device of `identity` given the chain entries
    /// in `set` (a causal closure)?
    pub fn device_valid_in(&self, identity: &IdentityId, device: &PublicKey, set: &BitSet) -> bool {
        let counts = |n: usize| self.is_effective(n);
        if !self.recs.any(identity) {
            let (added, removed) = self.ops.device_state(&counts, identity, device, set);
            return added && !removed;
        }
        let last = self.recs.last(identity, set);
        let here = |n: usize| set.contains(n);
        recovery::current(&self.ops, &last, (identity, device), set, &counts, here)
    }

    /// The recoveries of `identity` in `set` that start its devices anew
    /// and that no other one there replaced (node indices). Usually none or
    /// one; two if the same code was used twice at the same time.
    pub fn recoveries_in(&self, identity: &IdentityId, set: &BitSet) -> Vec<usize> {
        let last = self.recs.last(identity, set);
        last.into_iter().map(|r| r.node).collect()
    }

    /// Does what a device of `identity` signed at `node` still stand? Not
    /// if a recovery left it out (spike 17). For entries of any kind in the
    /// membership log.
    pub fn stands(&self, graph: &CausalGraph, identity: &IdentityId, node: usize) -> bool {
        recovery::stands(graph, &self.recs.last(identity, &self.all), node)
    }

    /// The identity's recovery keys that a code could still use, as `set`
    /// has it. Empty if it never had one. More than one only after two
    /// recoveries at once.
    pub fn recovery_keys_in(
        &self,
        graph: &CausalGraph,
        identity: &IdentityId,
        set: &BitSet,
    ) -> Vec<PublicKey> {
        let first = match self.genesis(graph, identity) {
            Some(IdOp::Genesis { recovery, .. }) => *recovery,
            _ => None,
        };
        let mine = self.recs.of(identity).iter();
        let mine: Vec<_> = mine.filter(|r| set.contains(r.node)).collect();
        let keys = first.into_iter().chain(mine.iter().map(|r| r.next));
        let mut out: Vec<PublicKey> = keys.filter(|k| mine.iter().all(|r| r.key != *k)).collect();
        out.sort();
        out.dedup();
        out
    }

    /// How often `identity`'s devices were started anew with a code
    /// (spike 17), replaced recoveries included. Only ever grows.
    pub fn recovery_count(&self, identity: &IdentityId) -> u32 {
        let anew = self
            .recs
            .of(identity)
            .iter()
            .filter(|r| r.devices.is_some());
        u32::try_from(anew.count()).unwrap_or(u32::MAX)
    }

    /// True if a recovery of `identity` that counts was signed with `key`.
    pub fn recovery_key_used(&self, identity: &IdentityId, key: &PublicKey) -> bool {
        self.recs.of(identity).iter().any(|r| r.key == *key)
    }

    /// **Was device `device` valid in identity `identity` at these chain
    /// heads?** `heads` are membership-log entry IDs; unknown IDs are
    /// ignored (callers check presence first).
    pub fn device_valid_at(
        &self,
        graph: &CausalGraph,
        identity: &IdentityId,
        device: &PublicKey,
        heads: &[EntryId],
    ) -> bool {
        self.device_valid_in(identity, device, &graph.closure_of_ids(heads))
    }

    /// Current devices of `identity` within `set`, sorted.
    pub fn devices_in(&self, identity: &IdentityId, set: &BitSet) -> Vec<PublicKey> {
        let mut out: Vec<PublicKey> = Vec::new();
        for &n in self
            .ops
            .by_identity
            .get(identity)
            .map(Vec::as_slice)
            .unwrap_or(&[])
        {
            if !set.contains(n) || !self.is_effective(n) {
                continue;
            }
            let named: &[PublicKey] = match self.op(n) {
                Some(IdOp::Genesis { device, .. } | IdOp::Add { device, .. }) => {
                    core::slice::from_ref(device)
                }
                Some(IdOp::Recover {
                    devices: Some(d), ..
                }) => d,
                _ => &[],
            };
            out.extend(named);
        }
        out.sort();
        out.dedup();
        out.retain(|d| self.device_valid_in(identity, d, set));
        out
    }

    /// Removals of `device` in `identity` that count (node indices), for
    /// callers applying strong removal to membership entries the device
    /// signed. What a recovery leaves standing is another question
    /// ([`Identities::stands`]).
    pub fn removals(&self, identity: &IdentityId, device: &PublicKey) -> Vec<usize> {
        at(&self.ops.removes, &(*identity, *device))
            .iter()
            .copied()
            .filter(|&n| self.is_effective(n))
            .collect()
    }

    /// Everything that put `device` out of `identity` (node indices): its
    /// removals, and recoveries that don't name it (spike 17). Not a
    /// recovery that didn't know of another one, which brought the device:
    /// both count, and neither takes back what the other did.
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

    /// Whether the entry at `node` is a recovery that names devices, and not
    /// only a new code.
    pub fn starts_anew(&self, node: usize) -> bool {
        let op = self.op(node);
        matches!(op, Some(IdOp::Recover { devices, .. }) if devices.is_some())
    }

    /// Chain entries of `identity` that count and that somebody who has
    /// seen only `past` doesn't know: a recovery that is as ignorant as
    /// that would leave them out.
    pub fn missed_by(&self, identity: &IdentityId, past: &BitSet) -> Vec<usize> {
        let mine = self.ops.by_identity.get(identity).into_iter().flatten();
        mine.copied()
            .filter(|&n| self.is_effective(n) && !past.contains(n))
            .collect()
    }

    /// True if `device` was one of `identity`'s and is out because of a
    /// recovery, not because a device removed it (spike 17).
    pub fn put_out_by_recovery(
        &self,
        identity: &IdentityId,
        device: &PublicKey,
        set: &BitSet,
    ) -> bool {
        let last = self.recs.last(identity, set);
        !last.is_empty()
            && self.device_gone(identity, device, set)
            && !last.iter().any(|r| r.brought(&self.ops, device))
    }

    /// True if somebody added `device` to `identity`, and it isn't a current
    /// device all the same: it was removed, or the device that added it was
    /// removed at that moment (spike 15). False for a device nobody added.
    pub fn device_gone(&self, identity: &IdentityId, device: &PublicKey, set: &BitSet) -> bool {
        self.names(identity, device, set) && !self.device_valid_in(identity, device, set)
    }

    /// Whether something in `set` says that `device` is one of `identity`'s,
    /// counting or not.
    pub fn names(&self, identity: &IdentityId, device: &PublicKey, set: &BitSet) -> bool {
        let mut claims = self.ops.claims(device);
        claims.any(|(n, who)| set.contains(n) && who == *identity)
    }

    /// Whether `device` was one of `identity`'s for whoever has seen `set`
    /// and no more, if that is plain from here. Then it never changes, whatever
    /// arrives later: a removal is judged by its own past alone, and an
    /// addition can only stop counting. `None` if somebody has to look at the
    /// log as it was then: after a recovery, or if an addition may have
    /// stopped counting.
    pub fn stood_in(
        &self,
        identity: &IdentityId,
        device: &PublicKey,
        set: &BitSet,
    ) -> Option<bool> {
        if !self.names(identity, device, set) {
            return Some(false);
        }
        if self.recs.any(identity) {
            return None;
        }
        if self.device_valid_in(identity, device, set) {
            return Some(true);
        }
        let mut removals = at(&self.ops.removes, &(*identity, *device)).iter();
        let gone = removals.any(|&n| set.contains(n) && self.is_effective(n));
        gone.then_some(false)
    }

    /// Every identity with an effective genesis, sorted.
    pub fn identities(&self) -> Vec<IdentityId> {
        self.ops
            .by_identity
            .iter()
            .filter(|(_, nodes)| {
                nodes
                    .iter()
                    .any(|&n| self.is_effective(n) && self.is_genesis(n))
            })
            .map(|(id, _)| *id)
            .collect()
    }
}

#[cfg(test)]
mod tests;
