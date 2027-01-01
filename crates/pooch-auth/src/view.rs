//! A resolved membership log: verdicts for every entry, and the community
//! state at any frontier.
//!
//! Building a view runs the two strata in order:
//!
//! 1. identity chains ([`pooch_identity::Identities`]), which need nothing
//!    from the community layer;
//! 2. permissions ([`crate::resolver`]).
//!
//! The view is a pure function of the set of entries. Rebuild it whenever an
//! entry arrives, or go on from the last one ([`MembershipView::with`]), which
//! gives the same. Validity is not monotone: a late owner action can
//! invalidate a removal and so revive what it had knocked out. So verdicts
//! are only kept if nothing new can touch them, and never patched.

use std::collections::{BTreeSet, HashMap};
use std::fmt;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use pooch_crypto::PublicKey;
use pooch_identity::{IdOp, IdReason, Identities};
use pooch_wire::body::{Body, Role};
use pooch_wire::dag::{BitSet, CausalGraph, Nodes};
use pooch_wire::label::Label;
use pooch_wire::{ChannelId, CommunityId, EntryId, IdentityId, Kind, LogClass, SignedEntry};

use crate::content::ContentCheck;
use crate::resolver::{Input, Parsed, Resolution};
use crate::rules::{Facts, Reason};
use crate::state::{CommunityState, Effective, Seen, Standing};

/// The verdict on one membership-log entry.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Verdict {
    /// Valid and applied.
    Valid,
    /// Part of a mutual removal: applied as a demotion (or device
    /// revocation); a contested ban waits for the owner.
    Contested,
    /// A permission-checked entry that is invalid.
    Invalid(Reason),
    /// An identity-chain entry that is invalid.
    IdentityInvalid(IdReason),
    /// An unknown kind: stored and synced, not applied.
    Ignored,
}

impl Verdict {
    /// `Valid` or `Contested`.
    pub fn is_effective(&self) -> bool {
        matches!(self, Verdict::Valid | Verdict::Contested)
    }
}

/// What became of a device ([`MembershipView::device_fates`]). Times are by
/// the clock of the device that signed, which can be wrong or lie.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DeviceFate {
    /// Its key.
    pub device: PublicKey,
    /// The device that added it, and when (ms). `None` for the first one.
    pub added: Option<(PublicKey, u64)>,
    /// Which devices removed it, and when. Empty for one that is out
    /// because the device that added it was removed at that moment.
    pub removed: Vec<(PublicKey, u64)>,
    /// It is one of the person's devices.
    pub now: bool,
    /// Whether it was one when the device that asks was added; `None` if
    /// nothing was known of it then.
    pub before: Option<bool>,
    /// A recovery code decided about it, and when (spike 17): it was named
    /// (`now`) or left out.
    pub recovery: Option<u64>,
    /// That same recovery named the device that asks, so it is no news to
    /// it.
    pub ours: bool,
}

/// Why a view could not be built.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ViewError {
    /// No entries.
    Empty,
    /// The first entry is not a well-formed community genesis.
    NotGenesis,
    /// An entry belongs to another community or log.
    WrongLog(EntryId),
    /// An entry's parents come later or are missing.
    MissingParents(EntryId),
}

impl fmt::Display for ViewError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ViewError::Empty => f.write_str("no entries"),
            ViewError::NotGenesis => f.write_str("first entry is not a community genesis"),
            ViewError::WrongLog(id) => write!(f, "entry {id:?} is not in this membership log"),
            ViewError::MissingParents(id) => write!(f, "entry {id:?} has missing parents"),
        }
    }
}

impl std::error::Error for ViewError {}

/// What a content entry's check depends on, besides the view.
type CheckKey = (IdentityId, PublicKey, Vec<EntryId>, ChannelId);

/// Answers worked out before (spike 10: a clean-up can delete thousands of
/// messages, and each would otherwise fold the whole membership log again).
/// A view never changes, so an answer never goes stale; a new entry builds
/// a new view with an empty memo.
#[derive(Default)]
struct MemoTables {
    checks: HashMap<CheckKey, ContentCheck>,
    cuts: HashMap<(IdentityId, PublicKey, Vec<EntryId>), Arc<[usize]>>,
    states: HashMap<Vec<EntryId>, Arc<CommunityState>>,
}

#[derive(Default)]
struct Memo(Mutex<MemoTables>);

impl Memo {
    fn tables(&self) -> MutexGuard<'_, MemoTables> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

impl Clone for Memo {
    fn clone(&self) -> Self {
        Memo::default()
    }
}

impl fmt::Debug for Memo {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Memo")
    }
}

/// A resolved membership log.
#[derive(Clone, Debug)]
pub struct MembershipView {
    community: CommunityId,
    graph: CausalGraph,
    entries: Vec<SignedEntry>,
    parsed: Vec<Parsed>,
    /// Every entry, as a set.
    all: BitSet,
    // (On the heap: a view is moved about by value.)
    identities: Box<Identities>,
    resolution: Box<Resolution>,
    level: u32,
    memo: Memo,
}

fn parse(e: &SignedEntry) -> Parsed {
    let kind = e.entry().kind;
    match kind.info() {
        None => Parsed::Unknown,
        Some(info) if info.log != LogClass::Membership => Parsed::Bad,
        Some(_) if kind == Kind::COMMUNITY_GENESIS => Parsed::Genesis,
        Some(_)
            if kind == Kind::IDENTITY_GENESIS
                || kind == Kind::DEVICE_ADD
                || kind == Kind::DEVICE_REMOVE
                || kind == Kind::IDENTITY_RECOVER =>
        {
            Parsed::Identity
        }
        Some(_) => match Body::decode(kind, &e.entry().body) {
            Ok(b) => Parsed::Checked(Arc::new(b)),
            Err(_) => Parsed::Bad,
        },
    }
}

impl MembershipView {
    /// Builds a view. `entries` must start with the community genesis and
    /// list parents before children (any topological order gives the same
    /// result).
    pub fn build(entries: Vec<SignedEntry>) -> Result<MembershipView, ViewError> {
        let first = entries.first().ok_or(ViewError::Empty)?;
        let g = first.entry();
        if g.kind != Kind::COMMUNITY_GENESIS
            || !g.community.is_zero()
            || !g.log.is_zero()
            || !g.author.is_zero()
            || !g.parents.is_empty()
        {
            return Err(ViewError::NotGenesis);
        }
        let view = MembershipView {
            community: first.id(),
            graph: CausalGraph::new(),
            entries: Vec::with_capacity(entries.len()),
            parsed: Vec::with_capacity(entries.len()),
            all: BitSet::default(),
            identities: Box::default(),
            resolution: Box::default(),
            level: pooch_wire::FIRST_LEVEL,
            memo: Memo::default(),
        };
        view.with(entries)
    }

    /// The view with these entries as well, parents before children. Gives
    /// what [`MembershipView::build`] would for all of them, but doesn't
    /// read and order the old ones again.
    pub fn with(
        mut self,
        entries: impl IntoIterator<Item = SignedEntry>,
    ) -> Result<MembershipView, ViewError> {
        self.read(entries)?;
        let anew = self.identities.extend(&self.graph, &self.entries);
        let input = Input {
            graph: &self.graph,
            entries: &self.entries,
            parsed: &self.parsed,
            identities: &self.identities,
            owner: self.community,
        };
        self.resolution.extend(&input, anew);
        Ok(self.judged())
    }

    /// The view that somebody has who holds `e` and what it builds on, and
    /// nothing else: what [`MembershipView::build`] gives for just those.
    /// The other entries keep their places in the graph, but have no
    /// verdict and no effect. What each entry's own past says is taken from
    /// here, so a long log isn't read and ordered again.
    pub(crate) fn as_known_to(&self, e: &SignedEntry) -> Result<MembershipView, ViewError> {
        let mut v = MembershipView {
            community: self.community,
            graph: self.graph.clone(),
            entries: self.entries.clone(),
            parsed: self.parsed.clone(),
            all: self.all.clone(),
            identities: Box::default(),
            resolution: Box::default(),
            level: self.level,
            memo: Memo::default(),
        };
        v.read([e.clone()])?;
        v.all = v.graph.closure_of_ids(&[e.id()]);
        *v.identities = self.identities.within(&v.graph, &v.entries, &v.all);
        let input = Input {
            graph: &v.graph,
            entries: &v.entries,
            parsed: &v.parsed,
            identities: &v.identities,
            owner: v.community,
        };
        *v.resolution = self.resolution.within(&input, &v.all);
        Ok(v.judged())
    }

    /// What follows from the verdicts.
    fn judged(mut self) -> MembershipView {
        self.level = Standing::level(&self.seen(&self.all));
        self.memo = Memo::default();
        self
    }

    /// Takes in these entries, without a verdict yet.
    fn read(&mut self, entries: impl IntoIterator<Item = SignedEntry>) -> Result<(), ViewError> {
        for e in entries {
            if self.graph.contains(&e.id()) {
                continue;
            }
            let fields = e.entry();
            if !self.graph.is_empty() {
                if fields.community != self.community
                    || fields.log != self.community
                    || fields.kind == Kind::COMMUNITY_GENESIS
                {
                    return Err(ViewError::WrongLog(e.id()));
                }
                if fields.parents.is_empty() {
                    return Err(ViewError::MissingParents(e.id()));
                }
            }
            let n = self
                .graph
                .insert(e.id(), &fields.parents)
                .map_err(|_| ViewError::MissingParents(e.id()))?;
            self.all.insert(n);
            self.parsed.push(parse(&e));
            self.entries.push(e);
        }
        Ok(())
    }

    /// [`MembershipView::with`], and this one stays.
    pub fn plus(
        &self,
        entries: impl IntoIterator<Item = SignedEntry>,
    ) -> Result<MembershipView, ViewError> {
        self.clone().with(entries)
    }

    /// The community as `past` (a causal closure) has it.
    pub(crate) fn seen<'a, P: Nodes>(&'a self, past: &'a P) -> Seen<'a, Resolution, P> {
        Seen {
            graph: &self.graph,
            owner: self.community,
            registers: &self.resolution.registers,
            src: &self.resolution,
            past,
            kept: None,
        }
    }

    /// The community's level now ([`pooch_wire::Kind`] has the rules). The
    /// same as the `level` of [`CommunityState`], without folding the log.
    pub fn level(&self) -> u32 {
        self.level
    }

    /// Whether `e` counted by the rules as far as its author knew: judged
    /// by what it cites and nothing else.
    ///
    /// **An honest app never signs one that didn't:** it asks the same rules
    /// first, and cites all it has. So a server can refuse it for good, and
    /// an honest entry passes however late it comes and whatever happened
    /// meanwhile (a ban, a mutual removal), in any order. As this looks at
    /// nothing but the entry's own past, the answer is the same everywhere
    /// and always.
    ///
    /// It is no rule about what counts. An entry that didn't count can do so
    /// later all the same: somebody bans a person although they know that
    /// they were demoted, and then the demotion falls. Refusing that takes
    /// nothing from anybody who kept to the rules.
    ///
    /// `false` too if something it cites is missing here.
    pub fn counted_when_signed(&self, e: &SignedEntry) -> bool {
        let f = e.entry();
        if !f.parents.iter().all(|p| self.graph.contains(p)) {
            return false;
        }
        let set = self.graph.closure_of_ids(&f.parents);
        let v = if set == self.all {
            // It has seen all there is here, as nearly always.
            self.plus([e.clone()])
        } else if set.len() < self.graph.len() / 8 {
            // Next to nothing, as if from long ago: quicker from the start.
            let past = set.iter().map(|n| self.entries[n].clone());
            Self::build(past.chain([e.clone()]).collect())
        } else {
            self.as_known_to(e)
        };
        let Ok(v) = v else {
            return false;
        };
        if v.level > pooch_wire::LEVEL && f.kind != Kind::PROTOCOL_LEVEL {
            // By rules that this build doesn't know.
            return true;
        }
        if f.kind.is_known() {
            return v.is_effective(&e.id());
        }
        // A critical one would need a higher level.
        !f.kind.is_critical()
            && v.device_valid_at(&f.author, &f.device, &f.parents)
            && v.role_at(&f.author, &f.parents).is_some()
    }

    /// What `identity` is at a frontier; `None` if no member.
    fn role_at(&self, identity: &IdentityId, heads: &[EntryId]) -> Option<Role> {
        self.seen(&self.graph.closure_of_ids(heads)).role(identity)
    }

    /// An entry on top of which `identity`'s `device` can sign one that
    /// counts: the latest one here that knows both as members. For an entry
    /// that doesn't cite all heads.
    pub fn stands_on(&self, identity: &IdentityId, device: &PublicKey) -> Option<EntryId> {
        let knows = |n: &usize| {
            let heads = [self.graph.id(*n)];
            self.device_valid_at(identity, device, &heads)
                && self.role_at(identity, &heads).is_some()
        };
        let latest = (0..self.graph.len()).rev().find(knows);
        latest.map(|n| self.graph.id(n))
    }

    /// [`MembershipView::state_at`], remembered.
    pub fn state_shared(&self, heads: &[EntryId]) -> Arc<CommunityState> {
        if let Some(s) = self.memo.tables().states.get(heads) {
            return s.clone();
        }
        let s = Arc::new(self.state_at(heads));
        self.memo.tables().states.insert(heads.to_vec(), s.clone());
        s
    }

    /// Checks a content entry by `author`, signed by `device`, citing
    /// `auth_heads`, posted in `channel` (for a thread: its parent channel).
    /// Remembered per view.
    pub fn check_content(
        &self,
        author: &IdentityId,
        device: &PublicKey,
        auth_heads: &[EntryId],
        channel: &ChannelId,
    ) -> ContentCheck {
        let key = (*author, *device, auth_heads.to_vec(), *channel);
        if let Some(c) = self.memo.tables().checks.get(&key) {
            return *c;
        }
        let c = self.check_content_now(author, device, auth_heads, channel);
        self.memo.tables().checks.insert(key, c);
        c
    }

    /// [`MembershipView::cut_offs`] for an entry citing `auth_heads`,
    /// remembered per view.
    pub fn cut_offs_at(
        &self,
        author: &IdentityId,
        device: &PublicKey,
        auth_heads: &[EntryId],
    ) -> Arc<[usize]> {
        let key = (*author, *device, auth_heads.to_vec());
        if let Some(c) = self.memo.tables().cuts.get(&key) {
            return c.clone();
        }
        let set = self.graph.closure_of_ids(auth_heads);
        let c: Arc<[usize]> = self.cut_offs(author, device, &set).into();
        self.memo.tables().cuts.insert(key, c.clone());
        c
    }

    /// The community ID.
    pub fn community(&self) -> CommunityId {
        self.community
    }

    /// The owner's identity: the founder, whose identity genesis is the
    /// community genesis, so its ID equals the community ID.
    pub fn owner(&self) -> IdentityId {
        self.community
    }

    /// The causal graph.
    pub fn graph(&self) -> &CausalGraph {
        &self.graph
    }

    /// The entries, in graph index order.
    pub fn entries(&self) -> &[SignedEntry] {
        &self.entries
    }

    /// Resolved identity chains.
    pub fn identities(&self) -> &Identities {
        &self.identities
    }

    /// Current heads.
    pub fn heads(&self) -> Vec<EntryId> {
        self.graph.heads()
    }

    /// The verdict on an entry, if it is in the log.
    pub fn verdict(&self, id: &EntryId) -> Option<Verdict> {
        self.graph.idx(id).map(|n| self.verdict_at(n))
    }

    pub(crate) fn verdict_at(&self, n: usize) -> Verdict {
        let from_label = |l: Option<&Label<Reason>>| match l {
            Some(Label::In) => Verdict::Valid,
            Some(Label::Contested) => Verdict::Contested,
            Some(Label::Out(r)) => Verdict::Invalid(r.clone()),
            None => Verdict::Invalid(Reason::BadBody),
        };
        match &self.parsed[n] {
            Parsed::Unknown => Verdict::Ignored,
            Parsed::Genesis | Parsed::Identity => match self.identities.label(n) {
                Some(Label::In) => Verdict::Valid,
                Some(Label::Contested) => Verdict::Contested,
                Some(Label::Out(r)) => Verdict::IdentityInvalid(r.clone()),
                None => Verdict::IdentityInvalid(IdReason::BadBody),
            },
            Parsed::Checked(_) | Parsed::Bad => {
                from_label(self.resolution.labels.get(n).and_then(Option::as_ref))
            }
        }
    }

    /// Facts the resolver recorded for a permission-checked entry.
    pub fn facts(&self, id: &EntryId) -> Option<&Facts> {
        let n = self.graph.idx(id)?;
        self.resolution.facts.get(n)?.as_ref()
    }

    /// True if the entry is valid or contested.
    pub fn is_effective(&self, id: &EntryId) -> bool {
        self.verdict(id).is_some_and(|v| v.is_effective())
    }

    /// The state given the entries in `set` (a causal closure).
    pub fn state_in(&self, set: &BitSet) -> CommunityState {
        self.seen(set).fold()
    }

    /// The state at a frontier of membership entry IDs. Unknown IDs are
    /// ignored.
    pub fn state_at(&self, heads: &[EntryId]) -> CommunityState {
        self.state_in(&self.graph.closure_of_ids(heads))
    }

    /// The state with every entry applied.
    pub fn state(&self) -> CommunityState {
        self.state_at(&self.heads())
    }

    /// The log as someone holding only `heads` and what they build on
    /// resolves it. Unlike [`MembershipView::state_at`], which judges those
    /// entries knowing everything this view knows (a ban that arrived later
    /// can void one of them), this never changes: whoever asks, whenever,
    /// gets the same view (spike 10).
    pub fn as_of(&self, heads: &[EntryId]) -> Result<MembershipView, ViewError> {
        if let Some(h) = heads.iter().find(|h| !self.graph.contains(h)) {
            return Err(ViewError::MissingParents(*h));
        }
        let set = self.graph.closure_of_ids(heads);
        let past = self.entries.iter().enumerate();
        Self::build(
            past.filter(|(n, _)| set.contains(*n))
                .map(|(_, e)| e.clone())
                .collect(),
        )
    }

    /// Was `device` valid in `identity` at `heads`? (Validation step 3.)
    pub fn device_valid_at(
        &self,
        identity: &IdentityId,
        device: &PublicKey,
        heads: &[EntryId],
    ) -> bool {
        self.identities
            .device_valid_at(&self.graph, identity, device, heads)
    }

    /// True if `device` was added to `identity` once and isn't one of its
    /// devices any more, knowing everything here (spike 15).
    pub fn device_gone(&self, identity: &IdentityId, device: &PublicKey) -> bool {
        let all = self.graph.closure_of_ids(&self.heads());
        self.identities
            .device_gone(&self.graph, identity, device, &all)
    }

    /// The current devices of `identity`, each with the device that added
    /// it and when, by that one's clock (`None` for the first device):
    /// earlier ones before those that build on them (spike 15). Also `None`
    /// for one that a recovery named ([`MembershipView::recovered_at`]).
    pub fn devices_of(&self, identity: &IdentityId) -> Vec<(PublicKey, Option<(PublicKey, u64)>)> {
        let all = self.graph.closure_of_ids(&self.heads());
        let ids = &self.identities;
        let last = ids.recoveries_in(identity, &all);
        let mut out: Vec<(PublicKey, Option<(PublicKey, u64)>)> = Vec::new();
        for (n, e) in self.entries.iter().enumerate() {
            let (devices, added): (&[PublicKey], _) = match ids.op(n) {
                Some(IdOp::Genesis { device, .. }) => (std::slice::from_ref(device), None),
                Some(IdOp::Add { device, signer, .. }) => {
                    (std::slice::from_ref(device), Some((*signer, e.entry().ts)))
                }
                Some(IdOp::Recover {
                    devices: Some(d), ..
                }) if last.contains(&n) => (d, None),
                _ => continue,
            };
            if !ids.op(n).is_some_and(|op| op.identity() == *identity) || !ids.is_effective(n) {
                continue;
            }
            for device in devices {
                if ids.device_valid_in(&self.graph, identity, device, &all)
                    && (last.is_empty()
                        || self.recovered_at(identity, device).is_some() == last.contains(&n))
                    && out.iter().all(|(d, _)| d != device)
                {
                    out.push((*device, added));
                }
            }
        }
        out
    }

    /// If a recovery that isn't replaced names `device`: when that was, by
    /// the clock of whoever signed it (spike 17).
    pub fn recovered_at(&self, identity: &IdentityId, device: &PublicKey) -> Option<u64> {
        let all = self.graph.closure_of_ids(&self.heads());
        let last = self.identities.recoveries_in(identity, &all);
        last.into_iter()
            .find(|&n| {
                matches!(self.identities.op(n),
                    Some(IdOp::Recover { devices: Some(d), .. }) if d.contains(device))
            })
            .map(|n| self.entries[n].entry().ts)
    }

    /// The entries of the recoveries behind `identity`'s devices now
    /// (spike 17): none if the code was never used, two if it was used
    /// twice at once.
    pub fn recoveries_of(&self, identity: &IdentityId) -> Vec<EntryId> {
        let all = self.graph.closure_of_ids(&self.heads());
        let last = self.identities.recoveries_in(identity, &all);
        last.into_iter().map(|n| self.graph.id(n)).collect()
    }

    /// The recovery keys that can still speak for `identity` (spike 17).
    /// Empty for an agent or a server.
    pub fn recovery_keys_of(&self, identity: &IdentityId) -> Vec<PublicKey> {
        let all = self.graph.closure_of_ids(&self.heads());
        self.identities
            .recovery_keys_in(&self.graph, identity, &all)
    }

    /// Whose recovery key `key` is, and whether it can still speak for them
    /// or was used (spike 17).
    ///
    /// Keys are public, so anybody can put somebody else's into their own
    /// first entry. They can only do that after it was published, so **the
    /// identity whose entry came first here** has it. That is for a server,
    /// which was there: two devices can disagree, and no rule may ask this.
    pub fn whose_recovery_key(&self, key: &PublicKey) -> Option<(IdentityId, bool)> {
        self.entries().iter().find_map(|e| {
            let f = e.entry();
            let (id, named) = match Body::decode(f.kind, &f.body).ok()? {
                Body::CommunityGenesis(b) => (e.id(), b.recovery),
                Body::IdentityGenesis(b) => (e.id(), b.recovery()?),
                Body::IdentityRecover(b) => (f.author, b.next),
                _ => return None,
            };
            let of = (named == *key).then_some(id)?;
            Some((of, self.recovery_key_open(&of, key)?))
        })
    }

    /// Whether `key` can still speak for `identity`, or was used. `None` if
    /// it isn't one of its recovery keys.
    pub fn recovery_key_open(&self, identity: &IdentityId, key: &PublicKey) -> Option<bool> {
        if self.recovery_keys_of(identity).contains(key) {
            return Some(true);
        }
        let used = self.identities.recovery_key_used(identity, key);
        used.then_some(false)
    }

    /// True if `device` is out because `identity`'s recovery code was used
    /// (spike 17).
    pub fn put_out_by_recovery(&self, identity: &IdentityId, device: &PublicKey) -> bool {
        let all = self.graph.closure_of_ids(&self.heads());
        self.identities
            .put_out_by_recovery(&self.graph, identity, device, &all)
    }

    /// What became of every device `identity` ever had, in the order this
    /// log learned of them (spike 16). An entry that never counted, such as
    /// one by somebody who isn't `identity`, is left out: only a device
    /// that was added by one that was `identity`'s as far as it knew is
    /// here.
    ///
    /// `viewer` is the device that asks. What had happened before it was
    /// added itself is history to it ([`DeviceFate::before`]).
    pub fn device_fates(&self, identity: &IdentityId, viewer: &PublicKey) -> Vec<DeviceFate> {
        let ids = &self.identities;
        let was_theirs = |n: usize| {
            ids.is_effective(n)
                || matches!(
                    ids.label(n),
                    Some(Label::Out(IdReason::ConcurrentRevocation))
                )
        };
        let mine = |n: &usize| ids.op(*n).is_some_and(|op| op.identity() == *identity);
        let all: Vec<usize> = (0..self.entries.len()).filter(mine).collect();
        let joined: Vec<usize> = all
            .iter()
            .copied()
            .filter(|&n| {
                matches!(ids.op(n), Some(IdOp::Add { device, .. }) if device == viewer)
                    && was_theirs(n)
            })
            .collect();
        // Before all of them: somebody else can add the same device again,
        // and claim to have seen more.
        let before =
            |n: usize| !joined.is_empty() && joined.iter().all(|&j| self.graph.before(n, j));
        let mut out: Vec<DeviceFate> = Vec::new();
        let mut place: HashMap<PublicKey, usize> = HashMap::new();
        for &n in all.iter().filter(|&&n| was_theirs(n)) {
            let (device, by) = match ids.op(n) {
                Some(IdOp::Genesis { device, .. }) => (*device, None),
                Some(IdOp::Add { device, signer, .. }) => {
                    (*device, Some((*signer, self.entries[n].entry().ts)))
                }
                _ => continue,
            };
            let at = *place.entry(device).or_insert(out.len());
            if at == out.len() {
                out.push(DeviceFate {
                    device,
                    added: by,
                    removed: Vec::new(),
                    now: false,
                    before: None,
                    recovery: None,
                    ours: false,
                });
            }
            let fate = &mut out[at];
            if ids.is_effective(n) && !fate.now {
                // The one that counts says who added it.
                fate.now = true;
                fate.added = by;
            }
            if before(n) {
                // Void because its signer was removed meanwhile: was that
                // known by then?
                let fell = !ids.is_effective(n)
                    && by.is_some_and(|(signer, _)| {
                        let gone = ids.revocations(&self.graph, identity, &signer);
                        gone.iter()
                            .any(|&r| before(r) && self.graph.concurrent(r, n))
                    });
                fate.before = Some(!fell || fate.before == Some(true));
            }
        }
        for &n in &all {
            if let Some(IdOp::Remove { device, signer, .. }) = ids.op(n)
                && ids.is_effective(n)
                && let Some(&at) = place.get(device)
            {
                let fate = &mut out[at];
                fate.now = false;
                fate.removed.push((*signer, self.entries[n].entry().ts));
                if before(n) {
                    fate.before = Some(false);
                }
            }
        }
        // Spike 17: a recovery has the last word about all of them.
        let everything = self.graph.closure_of_ids(&self.heads());
        for n in ids.recoveries_in(identity, &everything) {
            let Some(IdOp::Recover {
                devices: Some(devices),
                ..
            }) = ids.op(n)
            else {
                continue;
            };
            let ts = self.entries[n].entry().ts;
            for device in devices {
                if !out.iter().any(|f| f.device == *device) {
                    out.push(DeviceFate {
                        device: *device,
                        added: None,
                        removed: Vec::new(),
                        now: true,
                        before: None,
                        recovery: None,
                        ours: false,
                    });
                }
            }
            for f in &mut out {
                f.now = ids.device_valid_in(&self.graph, identity, &f.device, &everything);
                let named = devices.contains(&f.device);
                if named || ids.put_out_by_recovery(&self.graph, identity, &f.device, &everything) {
                    f.recovery = Some(ts);
                    f.ours |= devices.contains(viewer);
                    f.removed.clear();
                    if named {
                        f.added = None;
                    }
                }
            }
        }
        out
    }

    /// Would the community accept `body` from `author`'s `device` if it were
    /// signed now, on top of every entry in this view? The same rule table
    /// the resolver applies (spike 5), so an app can refuse in plain words
    /// instead of signing an entry everyone would reject. A concurrent
    /// entry elsewhere can still change the outcome later; the resolver
    /// stays the authority.
    pub fn check_new(
        &self,
        author: &IdentityId,
        device: &PublicKey,
        body: &Body,
    ) -> Result<(), Reason> {
        let heads = self.heads();
        if !self.device_valid_at(author, device, &heads) {
            return Err(Reason::DeviceNotValid);
        }
        let server = crate::rules::about_a_server(body, *author == self.owner());
        let conflicts = &self.resolution.conflicts;
        let listed = |who: &IdentityId| conflicts.is_listed(&self.graph, who, &self.all);
        if let Some((_, why)) = server.filter(|(who, _)| listed(who)) {
            return Err(why);
        }
        let all = &self.all;
        let state = self.seen(all);
        let exists = |id: &IdentityId| self.identities.exists_in(&self.graph, id, all);
        let agent_of = |id: &IdentityId| {
            if self.identities.exists_in(&self.graph, id, all) {
                self.identities.agent_of(&self.graph, id)
            } else {
                None
            }
        };
        crate::rules::check(&crate::rules::RuleInput {
            id: EntryId::ZERO,
            author: *author,
            device: *device,
            body,
            state: &state,
            identity_exists: &exists,
            agent_of: &agent_of,
        })
        .map(|_| ())?;
        if let Body::Void(b) = body {
            // (What it can list never changes, so the resolver looks at that
            // before anybody's permission.)
            let fits = |id: &&EntryId| {
                let n = self.graph.idx(id);
                n.and_then(|n| self.checked_body(n))
                    .is_some_and(crate::rules::can_be_void)
            };
            if let Some(bad) = b.entries.iter().find(|id| !fits(id)) {
                return Err(Reason::NotVoidable(*bad));
            }
        }
        Ok(())
    }

    /// The resolver's output, for the moderation log.
    pub(crate) fn resolution(&self) -> &Resolution {
        &self.resolution
    }

    /// The body of a permission-checked entry.
    pub(crate) fn checked_body(&self, n: usize) -> Option<&Body> {
        match self.parsed.get(n)? {
            Parsed::Checked(b) => Some(b.as_ref()),
            _ => None,
        }
    }

    /// Effective (valid or contested) permission-checked entries whose body
    /// matches `pred`, as node indices.
    pub(crate) fn effective_matching(&self, pred: impl Fn(&Body) -> bool) -> Vec<usize> {
        (0..self.graph.len())
            .filter(|&n| {
                matches!(&self.parsed[n], Parsed::Checked(body) if pred(body.as_ref()))
                    && self.resolution.effective(n).is_some()
            })
            .collect()
    }

    /// Effective `agent_pause` / `agent_mute` entries that turn `agent`'s
    /// flag on.
    pub(crate) fn effective_stops_of(&self, agent: &IdentityId) -> Vec<usize> {
        (0..self.graph.len())
            .filter(|&n| {
                matches!(&self.parsed[n], Parsed::Checked(body)
                    if matches!(body.as_ref(),
                        Body::AgentPause(b) | Body::AgentMute(b) if &b.agent == agent && b.on))
                    && self.resolution.effective(n).is_some()
            })
            .collect()
    }

    /// True if `identity` was removed or banned by an entry that `heads`
    /// don't include (spike 10): was it put out after, or without knowing
    /// of, whatever was made at `heads`? Unknown heads count for nothing.
    pub fn removed_since(&self, identity: &IdentityId, heads: &[EntryId]) -> bool {
        let known = self.graph.closure_of_ids(heads);
        self.effective_removals_of(identity)
            .into_iter()
            .any(|n| !known.contains(n))
    }

    /// The owner of `identity` if it is an agent whose owner isn't a
    /// member (removed or banned): it has stopped (spike 10).
    pub fn stopped_with_owner(
        &self,
        state: &CommunityState,
        identity: &IdentityId,
    ) -> Option<IdentityId> {
        self.identities
            .agent_of(&self.graph, identity)
            .filter(|owner| !state.is_member(owner))
    }

    /// Whether somebody's `member_add` for `identity` is here, or it is the
    /// owner. Also one that counts for nothing today, because whoever
    /// signed it was banned as if from before: a server took it as right.
    pub fn was_let_in(&self, identity: &IdentityId) -> bool {
        let lets_in = |b: &Body| matches!(b, Body::MemberAdd(b) if b.identity == *identity);
        *identity == self.owner()
            || (0..self.graph.len()).any(|n| self.checked_body(n).is_some_and(lets_in))
    }

    /// Everyone an effective `member_add` ever let in, whatever became of
    /// them since (spike 10).
    pub fn ever_added(&self) -> BTreeSet<IdentityId> {
        self.effective_matching(|b| matches!(b, Body::MemberAdd(_)))
            .into_iter()
            .filter_map(|n| match self.checked_body(n) {
                Some(Body::MemberAdd(b)) => Some(b.identity),
                _ => None,
            })
            .collect()
    }

    /// Effective bans and removals (valid or contested) of `identity`, as
    /// node indices.
    pub(crate) fn effective_removals_of(&self, identity: &IdentityId) -> Vec<usize> {
        self.effective_matching(|b| match b {
            Body::Ban(b) => &b.target == identity,
            Body::MemberRemove(b) => &b.target == identity,
            _ => false,
        })
    }
}
