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

use std::fmt;

use pooch_crypto::PublicKey;
use pooch_wire::body::{Body, CommunityGenesis, IdentityGenesis};
use pooch_wire::dag::{BitSet, CausalGraph, NodeList, Nodes};
use pooch_wire::label::Label;
use pooch_wire::{EntryId, IdentityId, Kind, SignedEntry};

mod code;
mod ops;
mod recovery;

pub use code::{CodeError, CodeText, GROUPS, RecoveryCode};
use ops::{Ops, Views, put};
use recovery::{Anew, Recs, Settled};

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

type Parsed = ops::Parsed;

/// The resolved identity chains of one community's membership log.
#[derive(Clone, Debug, Default)]
pub struct Identities {
    ops: Ops,
    recs: Recs,
    /// Every entry of the log, or those that somebody holds
    /// ([`Identities::within`]).
    all: BitSet,
    /// What its own past says about each removal, and about each recovery
    /// that doesn't count. That is so for good.
    settled: Settled,
    labels: Vec<Option<Label<IdReason>>>,
    /// The entries whose label says that they count.
    counts: BitSet,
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

impl Identities {
    /// Resolves every identity chain in a membership log. `entries[i]` must
    /// be the entry at index `i` of `graph`.
    pub fn resolve(graph: &CausalGraph, entries: &[SignedEntry]) -> Identities {
        let mut out = Identities::default();
        out.extend(graph, entries);
        out
    }

    /// The same with the entries that came in since. Gives what
    /// [`Identities::resolve`] would; only what can't change is kept.
    /// Returns whether what is said about any entry that was here before
    /// can be another one now.
    pub fn extend(&mut self, graph: &CausalGraph, entries: &[SignedEntry]) -> bool {
        let before = self.ops.len();
        (before..entries.len()).for_each(|n| self.all.insert(n));
        if !self.read(graph, entries) {
            self.labels.resize(entries.len(), None);
            return false;
        }
        self.judge_all(graph);
        // A removal or a recovery can touch what somebody else signed.
        (before..entries.len()).any(|n| {
            let op = self.ops.get(n);
            matches!(op, Some(IdOp::Remove { .. } | IdOp::Recover { .. }))
        })
    }

    /// The chains as somebody has them who holds only `set`, a causal
    /// closure: what [`Identities::resolve`] gives for just those entries,
    /// at the same places. What an entry's own past says needn't be worked
    /// out again. (Not to be extended.)
    pub fn within(&self, graph: &CausalGraph, entries: &[SignedEntry], set: &BitSet) -> Identities {
        let mut out = Identities {
            ops: self.ops.clone(),
            recs: self.recs.clone(),
            all: set.clone(),
            settled: self.settled.clone(),
            ..Identities::default()
        };
        out.read(graph, entries);
        out.judge_all(graph);
        out
    }

    /// Reads the entries that came in since, and says if any is about a
    /// chain.
    fn read(&mut self, graph: &CausalGraph, entries: &[SignedEntry]) -> bool {
        debug_assert_eq!(graph.len(), entries.len());
        let before = self.ops.len();
        let mut news = false;
        for (n, entry) in entries.iter().enumerate().skip(before) {
            let op = parse_op(entry);
            news |= op.is_some();
            let recovers = match &op {
                Some(Ok(op @ IdOp::Recover { .. })) => Some(op.identity()),
                _ => None,
            };
            self.ops.push(op);
            // 0. Recoveries, by their own past (spike 17).
            let void = recovers.and_then(|id| self.recs.add(graph, &mut self.ops, id, n).err());
            self.settled.push(void.map(Err));
        }
        if news {
            self.recs.grew();
        }
        news
    }

    /// Works out the label of everything in `all`.
    fn judge_all(&mut self, graph: &CausalGraph) {
        let (ops, recs, len) = (&self.ops, &self.recs, self.ops.len());
        let label = |v: Result<(), IdReason>| match v {
            Ok(()) => Label::In,
            Err(r) => Label::Out(r),
        };
        let bad = |op: &Parsed| match op {
            Some(Err(r)) => Some(Label::Out(r.clone())),
            _ => None,
        };
        let here = |n: &usize| self.all.contains(*n);
        let all = ops.parsed().iter().enumerate();
        let mut labels: Vec<Option<Label<IdReason>>> =
            all.map(|(n, op)| bad(op).filter(|_| here(&n))).collect();
        // Which ops count, and which removals do. For those that is settled
        // once and for all, unless a recovery came later.
        let (mut counts, mut gone) = (BitSet::default(), BitSet::default());
        let (groups, rest) = ops.groups(&self.all, |id| recs.any(id, &self.all));
        for nodes in &groups {
            let group = Anew::new(graph, ops, recs, nodes);
            for (n, verdict) in group.resolve(&self.all, &mut self.settled) {
                put(&mut counts, n, verdict.is_ok());
                if ops.is_removal(n) {
                    put(&mut gone, n, verdict.is_ok());
                }
                labels[n] = Some(label(verdict));
            }
        }
        // Nobody else started anew: what is left of recoveries only
        // replaces a code, and touches no device.
        let recovers = |n: &usize| matches!(ops.get(*n), Some(IdOp::Recover { .. }));
        let rest: Vec<usize> = rest.into_iter().filter(|n| !recovers(n)).collect();
        // 1. Removals, each as its own signer saw things. An index is only
        //    used to visit parents first.
        let mut views = None;
        for n in rest.iter().copied().filter(|&n| ops.is_removal(n)) {
            if self.settled[n].is_none() {
                let views = views.get_or_insert_with(|| Views::new(len));
                ops.judge_for(graph, n, &gone, &mut counts, views);
                self.settled[n] = Some(ops.check(graph, &counts, n));
            }
            let verdict = self.settled[n].clone().unwrap_or(Ok(()));
            put(&mut counts, n, verdict.is_ok());
            put(&mut gone, n, verdict.is_ok());
            labels[n] = Some(label(verdict));
        }
        // 2. The rest, knowing everything.
        ops.judge(graph, rest.iter().copied(), &gone, &mut counts, |n, v| {
            labels[n] = Some(label(v));
        });
        // 3. A removal whose signer was removed meanwhile stands all the
        //    same, and says so.
        for n in gone.iter() {
            if ops.meanwhile(graph, n, &gone).is_some() {
                labels[n] = Some(Label::Contested);
            }
        }
        for n in recs.nodes().iter().filter(here) {
            labels[n].get_or_insert(Label::In);
        }
        for n in ops.recoveries().filter(here) {
            if let Some(Err(e)) = &self.settled[n] {
                labels[n] = Some(Label::Out(e.clone()));
            }
        }
        // The same code, used twice without knowing: both count.
        for n in recs.twice(graph, &self.all) {
            if labels[n] == Some(Label::In) {
                labels[n] = Some(Label::Contested);
            }
        }
        let count = |n: &usize| labels[*n].as_ref().is_some_and(Label::is_effective);
        self.counts = (0..len).filter(count).collect();
        self.labels = labels;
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
        self.counts.contains(node)
    }

    /// True if `identity` has an effective genesis inside `set`.
    pub fn exists_in(&self, graph: &CausalGraph, identity: &IdentityId, set: &impl Nodes) -> bool {
        graph
            .idx(identity)
            .is_some_and(|g| set.has(g) && self.is_effective(g) && self.is_genesis(g))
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
    pub fn device_valid_in(
        &self,
        graph: &CausalGraph,
        identity: &IdentityId,
        device: &PublicKey,
        set: &impl Nodes,
    ) -> bool {
        let last = self.recs.last(identity, set);
        let who = (identity, device);
        recovery::current((graph, &self.ops), &last, who, set, &self.counts, None)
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
        self.recs.used(identity, key)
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
        self.device_valid_in(graph, identity, device, &graph.closure_of_ids(heads))
    }

    /// Current devices of `identity` within `set`, sorted.
    pub fn devices_in(
        &self,
        graph: &CausalGraph,
        identity: &IdentityId,
        set: &BitSet,
    ) -> Vec<PublicKey> {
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
        out.retain(|d| self.device_valid_in(graph, identity, d, set));
        out
    }

    /// Removals of `device` in `identity` that count (node indices), for
    /// callers applying strong removal to membership entries the device
    /// signed. What a recovery leaves standing is another question
    /// ([`Identities::stands`]).
    pub fn removals(&self, identity: &IdentityId, device: &PublicKey) -> Vec<usize> {
        let all = self.ops.removes(identity, device);
        let all = all.map_or(&[][..], NodeList::nodes).iter().copied();
        all.filter(|&n| self.is_effective(n)).collect()
    }

    /// True if one of [`Identities::removals`] neither saw the entry at
    /// `node` nor was seen by it.
    pub fn removed_meanwhile(
        &self,
        graph: &CausalGraph,
        identity: &IdentityId,
        device: &PublicKey,
        node: usize,
    ) -> bool {
        let all = self.ops.removes(identity, device);
        all.is_some_and(|r| r.apart(graph, node, &self.counts).is_some())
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
            .filter(|r| r.brought(graph, &self.ops, (identity, device)))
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
        graph: &CausalGraph,
        identity: &IdentityId,
        device: &PublicKey,
        set: &BitSet,
    ) -> bool {
        let last = self.recs.last(identity, set);
        let brought = |r: &recovery::Rec| r.brought(graph, &self.ops, (identity, device));
        !last.is_empty()
            && self.device_gone(graph, identity, device, set)
            && !last.iter().any(|r| brought(r))
    }

    /// True if somebody added `device` to `identity`, and it isn't a current
    /// device all the same: it was removed, or the device that added it was
    /// removed at that moment (spike 15). False for a device nobody added.
    pub fn device_gone(
        &self,
        graph: &CausalGraph,
        identity: &IdentityId,
        device: &PublicKey,
        set: &BitSet,
    ) -> bool {
        self.names(identity, device, set) && !self.device_valid_in(graph, identity, device, set)
    }

    /// Whether something in `set` says that `device` is one of `identity`'s,
    /// counting or not.
    pub fn names(&self, identity: &IdentityId, device: &PublicKey, set: &BitSet) -> bool {
        let mut claims = self.ops.claims(device);
        claims.any(|(n, who)| set.contains(n) && who == *identity)
    }

    /// Whether `device` was one of `identity`'s for whoever has seen `set`
    /// and no more, if that is plain from what is known now. `None` if it has
    /// to be worked out ([`Identities::stood`]): after a recovery, or if an
    /// addition may have stopped counting. (One can also start to count, if
    /// somebody else had claimed the key first and that claim falls. That
    /// gives a device a word that it didn't have, and takes none away.)
    pub fn stood_in(
        &self,
        graph: &CausalGraph,
        identity: &IdentityId,
        device: &PublicKey,
        set: &BitSet,
    ) -> Option<bool> {
        if !self.names(identity, device, set) {
            return Some(false);
        }
        if self.recs.of(identity).iter().any(|r| r.devices.is_some()) {
            return None;
        }
        if self.device_valid_in(graph, identity, device, set) {
            return Some(true);
        }
        let removals = self.removals(identity, device);
        let gone = removals.iter().any(|n| set.contains(*n));
        gone.then_some(false)
    }

    /// The same, worked out from the chain entries in `set` alone: those of
    /// `identity`, and of whoever shares a key with it. What arrives later
    /// never changes that.
    pub fn stood(
        &self,
        graph: &CausalGraph,
        identity: &IdentityId,
        device: &PublicKey,
        set: &BitSet,
    ) -> bool {
        let (groups, _) = self.ops.groups(set, |id| id == identity);
        // What its own past says about a removal is known for all that are
        // here, so nothing is added to this.
        let mut settled = self.settled.clone();
        let mut counts = BitSet::default();
        for nodes in &groups {
            let group = Anew::new(graph, &self.ops, &self.recs, nodes);
            for (n, verdict) in group.resolve(set, &mut settled) {
                put(&mut counts, n, verdict.is_ok());
            }
        }
        let last = self.recs.last(identity, set);
        let (who, ops) = ((identity, device), &self.ops);
        recovery::current((graph, ops), &last, who, set, &counts, None)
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
