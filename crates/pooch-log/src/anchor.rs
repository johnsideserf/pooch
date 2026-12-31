//! Anchoring late content entries (spike 8).
//!
//! Hash links can't tell a late but genuine entry from a backdated one
//! (threat-model §6.1). The community's sequencers sign **heads
//! statements** (`pooch_wire::statement`) as they go; the order in which a
//! sequencer's statements first cover entries is a "first seen by the
//! community" order every replica can check. The full rule set, in plain
//! words, is in `docs/poc/spike-8.md`; in short:
//!
//! - A content entry is **anchored** only if its author has a **cut-off**
//!   outside the causal past of its `auth_heads`
//!   ([`pooch_auth::MembershipView::cut_offs`]: a stop, ban, revocation or
//!   their undoing). Every other entry is decided as before.
//! - For each cut-off `y`, the sequencers are walked in priority order at
//!   `y` ([`pooch_auth::sequencers`]), each with all the devices together
//!   that weren't taken away by then. Every device has a chain, and that has at
//!   most one **boundary pair** for `y`: consecutive statements `B` then
//!   `A`, `B` not covering `y`, `A` covering it; when `A` starts its chain
//!   and names nothing, `B` is "nothing". `B` covers the entry →
//!   **before**; neither covers it → **after**; `A` covers both → a **tie**;
//!   a missing head → **undecided**. Of what the devices say, one "after"
//!   stands against everything else, then "undecided", then "before", then
//!   a tie. A tie, or no pair at all: try the next sequencer. Ties all the
//!   way down count as after, unless a sequencer asked before the first tie
//!   has contradicted itself: then nobody can tell. No pair at all is
//!   undecided too. A statement that doesn't list a log covers nothing in
//!   it, so "after" is decided as soon as a pair without the entry exists,
//!   even before the entry arrives anywhere.
//! - Undecided → the entry is **pending**. Otherwise the author's standing
//!   in "the state at its `auth_heads` plus every cut-off seen before it"
//!   decides ([`pooch_auth::MembershipView::standing_in`]).
//!
//! **Placement.** This lives in `pooch-log`, not `pooch-auth`: deciding
//! whether a statement covers an entry needs the content logs' graphs,
//! which only the store holds. `pooch-auth` provides the membership side
//! (cut-offs, standing, the sequencer list); the store combines them in
//! the same place it already decides content status, so every caller
//! (sync, core, the server) gets one answer.
//!
//! **The book.** The store keeps statements in a book: the latest of each
//! chain, each chain's first statement and every consecutive pair whose
//! membership heads differ (the only statements that can form a
//! boundary), fork evidence, and a window of recent statements in memory.
//! All but the window are **durable**: the caller persists them through
//! [`CommunityStore::take_statement_changes`] and sync exchanges them by
//! ID. Since every possible boundary is durable, two replicas that have
//! exchanged statements decide alike whatever their windows hold. A
//! statement is admitted only if its signature verifies, its signer ever was
//! a sequencer, and its device was one of the signer's by the statement's own
//! membership heads. Until all of those are here it is set aside, so the
//! order in which entries and statements arrive makes no difference.
//!
//! **Nothing can be put in later.** The numbers of a chain have no gaps: `B`
//! has the number right before `A`'s, or nothing is decided. The first
//! statement of a new device names the last one that it knows of an earlier
//! device, and has nothing to say about what that one covers.
//!
//! **Forks.** Two statements of one chain with one `seq` (`SameSeq`), or a
//! later one whose heads don't include an earlier one's (`Rollback`), make
//! the chain **forked**. Its signer then counts for nothing, with all its
//! devices, on every replica holding the evidence, and the evidence is kept
//! and synced ([`CommunityStore::statement_forks`]); except at cut-offs that
//! come after the device was taken away. One statement is enough if its
//! heads in one log are ancestors of each other (`NotHeads`).

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use pooch_crypto::PublicKey;
use pooch_wire::dag::BitSet;
use pooch_wire::statement::{HeadsStatement, StatementDelta};
use pooch_wire::{EntryId, Hash, IdentityId, LogId};

use crate::store::CommunityStore;

/// A statement chain: the signing identity and device.
pub type Chain = (IdentityId, PublicKey);

/// Unpinned, non-latest statements kept in memory per chain, so a pair
/// whose halves arrive out of order can still be recognised.
const WINDOW: usize = 64;
/// How long the lists of all pinned statements of one person's chains may
/// be together, by [`length`]. The community's server states everything all
/// the time: this is 2,000 changes to the membership log with 3,000 threads
/// from the start, or 8,000 in a small community. It is for whoever was ever
/// on the server list: a server that was replaced had said a lot too.
///
/// Beyond it, pairs go that nothing depends on
/// ([`CommunityStore::choose`]): first those that name entries nobody here
/// has, then those between which nobody was put out. The **boundary of a
/// cut-off** goes last of all, because without it everything the person had
/// ever written would be undecided. Those are bounded too, by the same
/// number: one cut-off has at most two statements on a chain, so there is
/// room for about 2,000 of them with 3,000 threads, or 8,000 in a small
/// community. Whoever signed a cut-off has paid for it at the server's door
/// (1,000 at once and 144 a day for each person). If even those are too
/// many, the newest go of whoever signed the most.
const LISTED_BY_SERVER: usize = 32_000_000;
/// The same for anybody else, who states only while there is no server.
const LISTED: usize = 4_000_000;
/// What a statement counts besides its list. So a chain has at most 16,000
/// pinned ones.
const STATEMENT: usize = 2_000;
/// Logs unknown here that a statement may list. An honest admin states only
/// what they hold, which arrives here sooner or later: then the statement is
/// asked for again.
const UNKNOWN_LOGS: usize = 1_000;
/// The same for the community's server, besides twice the logs that are
/// known. Somebody who just joined knows none, and has to hear the server's
/// word before they can write.
const UNKNOWN_LOGS_SERVER: usize = 10_000;
/// Heads unknown here that a statement may list, but for the server's: 1 MB.
/// More than anybody has loose ends that somebody else lacks.
const UNKNOWN_HEADS: usize = 32_000;

/// How long the lists of a statement are. In memory that is a few bytes
/// each if other statements have the same list, and 32 if they don't.
fn length(s: &HeadsStatement) -> usize {
    let logs = s.logs.iter().map(|l| 1 + l.heads.len());
    STATEMENT + logs.sum::<usize>()
}

/// Whether `s`, whose `prev` is `b`, can be a boundary with it: another
/// state of the membership log, or the first word of a new device.
fn is_step(b: &HeadsStatement, s: &HeadsStatement, community: &Hash) -> bool {
    s.follows(b) && (s.seq == 1 || b.heads_of(community) != s.heads_of(community))
}

/// What [`CommunityStore::add_statement`] did with a statement.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StatementAdded {
    /// Kept durably (the chain's latest or first statement, part of a
    /// boundary-candidate pair, or fork evidence).
    Kept,
    /// Held in memory for now (a recent statement that may still pair up).
    Held,
    /// Already held, or dropped before as not needed.
    Known,
    /// The signer is not a sequencer (or its device isn't valid): ignored.
    NotSequencer,
    /// It lists too many logs that nobody here has heard of
    /// ([`CommunityStore::lists_too_much`]).
    TooLong,
    /// Wrong community or a signature that doesn't verify.
    Bad,
}

/// A change to the durable set of statements, for the caller to persist.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum StatementChange {
    /// Keep this statement, as what differs from another one that is kept
    /// for good, if there is one ([`CommunityStore::restore_statements`]).
    Keep(Box<StatementDelta>),
    /// This statement (by ID) is no longer needed.
    Drop(Hash),
}

/// What makes a chain forked.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum StatementForkKind {
    /// Two different statements with one `seq`.
    SameSeq,
    /// The later statement does not have `head` (listed in `log` by the
    /// earlier one) in its causal past.
    Rollback {
        /// The log.
        log: LogId,
        /// The head that disappeared.
        head: EntryId,
    },
    /// A statement whose heads in `log` aren't heads: one of them is in the
    /// past of another. No honest signer has such a list, and one is proof
    /// enough: `earlier` and `later` are the same.
    NotHeads {
        /// The log.
        log: LogId,
    },
}

/// Evidence that a chain forked. Both statements are kept durably.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StatementFork {
    /// The forked chain.
    pub chain: Chain,
    /// The statement with the lower `seq` (for `SameSeq`, the lower ID).
    pub earlier: Hash,
    /// The other one.
    pub later: Hash,
    /// What is wrong.
    pub kind: StatementForkKind,
}

/// Whether the community saw an entry before or after a cut-off.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Side {
    /// The entry was seen before the cut-off.
    Before,
    /// The cut-off was seen first, or at the same step.
    After,
    /// Not decidable from what this replica holds yet.
    Undecided,
}

/// What a sequencer says about a cut-off and something else.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Word {
    /// Nothing: the next one is asked.
    Nothing,
    /// It had both at once: the next one is asked too.
    Tie,
    /// This, and nobody else is asked.
    Is(Side),
}

impl Word {
    /// What a signer says of whom one device says this and another `other`.
    /// One "after" stands, whatever the others say.
    fn and(self, other: Word) -> Word {
        let rank = |w: &Word| match w {
            Word::Nothing => 0,
            Word::Tie => 1,
            Word::Is(Side::Before) => 2,
            Word::Is(Side::Undecided) => 3,
            Word::Is(Side::After) => 4,
        };
        if rank(&other) > rank(&self) {
            other
        } else {
            self
        }
    }
}

/// A chain's boundary for one cut-off.
enum Boundary<'a> {
    /// No statement of the chain covers the cut-off yet, or an earlier
    /// device's did, on which this chain builds.
    None,
    /// A statement needed to tell is missing here (a head, or the
    /// predecessor of the first statement covering the cut-off).
    Unknown,
    /// `A` is the first statement covering the cut-off and `B` the one
    /// before it (`None`: `A` starts the chain).
    Pair(Option<&'a HeadsStatement>, &'a HeadsStatement),
}

/// What a statement covers in one log ([`CommunityStore::covers`]).
struct Cover {
    /// Those of its heads that are here, and all before them.
    past: BitSet,
    /// How many of its heads are here.
    heads: usize,
    /// None is missing.
    complete: bool,
}

/// What there is of a signer about one cut-off.
#[derive(Clone, Debug)]
enum Kept {
    /// It has contradicted itself, so nothing that it says counts.
    Silent,
    /// Something is missing here.
    Unknown,
    /// A boundary, by the IDs of its statements.
    Pair(Option<Hash>, Hash),
}

/// Everything there is about one cut-off ([`CommunityStore::boundaries`]),
/// each with the place of its signer in the order.
type Pairs = Vec<(usize, Kept)>;

/// How many statements were taken in, forks found and membership entries
/// there were when something was worked out.
type Stamp = (u64, usize, usize);

/// Answers worked out before.
#[derive(Default)]
struct CoverTable {
    /// Of [`CommunityStore::cover`], by the statement's signature.
    covers: HashMap<([u8; 64], LogId), Arc<Cover>>,
    /// How many bytes all of this takes.
    bytes: usize,
    /// Of [`CommunityStore::boundaries`].
    pairs: HashMap<usize, (Stamp, Arc<Pairs>)>,
    /// Whether a device was one of its identity's, for whoever has seen an
    /// entry or what a statement lists, and no more. That never changes.
    was: HashMap<(Hash, Chain), bool>,
}

#[derive(Default)]
struct Covers(Mutex<CoverTable>);

/// Bytes kept of them, for all logs of a community. One about 200,000
/// entries takes 25 kB.
const MAX_COVERS: usize = 64 << 20;

/// What the place of one in its table takes.
const PLACE: usize = 250;

impl Covers {
    fn table(&self) -> MutexGuard<'_, CoverTable> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn keep(&self, key: ([u8; 64], LogId), c: &Arc<Cover>) {
        let mut table = self.table();
        let size = |c: &Arc<Cover>| PLACE + c.past.bytes();
        let old = table.covers.remove(&key);
        table.make_room(old.as_ref().map(size), size(c));
        table.covers.insert(key, c.clone());
    }

    fn keep_pairs(&self, y: usize, at: Stamp, pairs: &Arc<Pairs>) {
        let mut table = self.table();
        let size = |p: &Arc<Pairs>| PLACE + p.len() * size_of::<(usize, Kept)>();
        let old = table.pairs.remove(&y);
        table.make_room(old.map(|(_, p)| size(&p)), size(pairs));
        table.pairs.insert(y, (at, pairs.clone()));
    }

    /// The answer for `key`, worked out with `f` if it isn't here.
    fn was(&self, key: (Hash, Chain), f: impl FnOnce() -> bool) -> bool {
        if let Some(was) = self.table().was.get(&key) {
            return *was;
        }
        let was = f();
        let mut table = self.table();
        table.make_room(None, PLACE);
        table.was.insert(key, was);
        was
    }
}

impl CoverTable {
    /// Counts something new in, in place of something `old`. If there is no
    /// room for it, everything else goes: it is all quickly worked out again.
    fn make_room(&mut self, old: Option<usize>, new: usize) {
        self.bytes -= old.unwrap_or(0);
        if self.bytes + new > MAX_COVERS {
            *self = CoverTable::default();
        }
        self.bytes += new;
    }
}

impl Clone for Covers {
    fn clone(&self) -> Self {
        Covers::default()
    }
}

impl std::fmt::Debug for Covers {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Covers")
    }
}

/// The statements a store keeps (see the module docs).
#[derive(Clone, Debug, Default)]
pub(crate) struct Book {
    /// Every statement held, by ID.
    held: BTreeMap<Hash, HeadsStatement>,
    /// Those of them that list a membership entry which isn't here, and that
    /// one. Nobody can tell yet whether the device was one then, so they say
    /// nothing and prove nothing, as if they hadn't arrived. They are kept
    /// for good all the same, because a signer has to know what it signed.
    aside: BTreeMap<Hash, EntryId>,
    /// Per chain, but for those: `seq` → IDs (two IDs at one `seq` is a fork).
    chains: BTreeMap<Chain, BTreeMap<u64, BTreeSet<Hash>>>,
    /// Statements in a boundary-candidate pair or in fork evidence.
    pinned: BTreeSet<Hash>,
    /// The [`length`] of each chain's pinned statements together.
    listed: BTreeMap<Chain, usize>,
    /// Per chain, by `seq`: the statements that aren't pinned.
    loose: BTreeMap<Chain, BTreeSet<(u64, Hash)>>,
    /// The durable set as last reported, and on which other statement each
    /// builds there.
    durable: BTreeMap<Hash, Option<Hash>>,
    /// Forked chains.
    pub(crate) forks: BTreeMap<Chain, StatementFork>,
    /// Pairs of statements of one chain, the later one first, that nobody has
    /// compared yet: does it drop something that the earlier one listed?
    fresh: Vec<(Hash, Hash)>,
    /// Where that can't be told for a log yet: the entry that is missing for
    /// it, the log, and the two statements. None of these is ever let go of
    /// while both are here, or a fork could be hidden behind others.
    waits: BTreeSet<(EntryId, LogId, Hash, Hash)>,
    /// How many of them there may be before it is looked which are done.
    most_waits: usize,
    /// Statements that had such a comparison. If one goes, those before and
    /// after it are compared with each other in its place.
    doubted: BTreeSet<Hash>,
    /// Statements of which it isn't known yet whether their heads are heads:
    /// the entry each waits for, the statement, and how far it was looked
    /// through (log, head).
    unsure: BTreeSet<(EntryId, Hash, usize, usize)>,
    /// Signers that have stated more than is kept, and how many membership
    /// entries there were when it was last decided what stays.
    cut: BTreeMap<IdentityId, usize>,
    /// What those had stated in a boundary that isn't kept any more, as nodes
    /// of the membership log. They could put another one in its place, so
    /// nobody takes their word on it again.
    forgotten: BTreeMap<IdentityId, BitSet>,
    /// Changes to the durable set, when journaling.
    journal: Option<Vec<StatementChange>>,
    /// How many statements were taken in (see [`CommunityStore::standing`]).
    pub(crate) changes: u64,
    covers: Covers,
}

/// The chains of `signer`.
fn of_signer(signer: &IdentityId) -> std::ops::RangeInclusive<Chain> {
    (*signer, PublicKey([0; 32]))..=(*signer, PublicKey([0xff; 32]))
}

impl Book {
    /// Pins statements of `chain`.
    fn pin(&mut self, chain: &Chain, ids: &[Hash]) {
        for id in ids {
            if let Some(s) = self.held.get(id)
                && self.pinned.insert(*id)
            {
                *self.listed.entry(*chain).or_default() += length(s);
                if let Some(l) = self.loose.get_mut(chain) {
                    l.remove(&(s.seq, *id));
                }
            }
        }
    }

    fn unpin(&mut self, chain: &Chain, id: &Hash) {
        if let Some(s) = self.held.get(id)
            && self.pinned.remove(id)
        {
            if let Some(n) = self.listed.get_mut(chain) {
                *n = n.saturating_sub(length(s));
            }
            self.loose.entry(*chain).or_default().insert((s.seq, *id));
        }
    }

    /// The chains of `signer` that can still decide something.
    fn open_chains(&self, signer: &IdentityId) -> Vec<Chain> {
        let all = self.chains.range(of_signer(signer)).map(|(c, _)| *c);
        all.filter(|c| !self.forks.contains_key(c)).collect()
    }

    /// The [`length`] of all that `signer` has pinned.
    fn listed_by(&self, signer: &IdentityId) -> usize {
        let open = self.open_chains(signer).into_iter();
        open.filter_map(|c| self.listed.get(&c)).sum()
    }

    /// Whether the first statement of another device of the same signer
    /// builds on `id`.
    fn is_built_on(&self, signer: &IdentityId, id: &Hash) -> bool {
        let firsts = self.chains.range(of_signer(signer));
        let mut firsts = firsts.flat_map(|(c, _)| seqs_at(&self.chains, c, 1));
        firsts.any(|f| self.held.get(f).is_some_and(|f| f.prev == Some(*id)))
    }

    /// Records a fork (the first one found per chain) and pins its
    /// evidence. The rest of the chain counts for nothing from now on, so it
    /// goes, but for what another device builds on: that one's word is worth
    /// something once this device is taken away.
    fn fork(&mut self, chain: Chain, earlier: Hash, later: Hash, kind: StatementForkKind) {
        if self.forks.contains_key(&chain) {
            return;
        }
        let fork = StatementFork {
            chain,
            earlier,
            later,
            kind,
        };
        self.forks.insert(chain, fork);
        let mut stay = vec![earlier, later];
        let mine = self.chains.get(&chain).into_iter().flatten();
        let mine = mine.flat_map(|(_, ids)| ids).copied();
        stay.extend(mine.filter(|id| self.is_built_on(&chain.0, id)));
        let seqs = self.chains.remove(&chain).unwrap_or_default();
        for (seq, mut ids) in seqs {
            ids.retain(|id| {
                let stays = stay.contains(id);
                if !stays {
                    self.held.remove(id);
                    self.pinned.remove(id);
                    self.doubted.remove(id);
                }
                stays
            });
            if !ids.is_empty() {
                self.chains.entry(chain).or_default().insert(seq, ids);
            }
        }
        self.pinned.extend(stay);
        self.listed.remove(&chain);
        self.loose.remove(&chain);
    }

    /// Adds a statement that already passed the admission checks. Returns
    /// false if it was already held, or its chain is known to be forked.
    /// [`Book::trim`] comes after that.
    fn insert(&mut self, mut s: HeadsStatement, community: &Hash) -> bool {
        let id = s.id();
        let chain = s.chain();
        if self.held.contains_key(&id) {
            return false;
        }
        let seq = s.seq;
        if self.forks.contains_key(&chain) {
            let stays = self.is_built_on(&chain.0, &id);
            if stays {
                let seqs = self.chains.entry(chain).or_default();
                seqs.entry(seq).or_default().insert(id);
                self.held.insert(id, s);
                self.pinned.insert(id);
            }
            return stays;
        }
        let seqs = self.chains.entry(chain).or_default();
        let same = seqs.get(&seq).into_iter().flatten().next().copied();
        seqs.entry(seq).or_default().insert(id);
        // Neighbours by seq, for rollback checks.
        let below = seqs.range(..seq).next_back().map(|(_, ids)| ids.clone());
        let above = seqs
            .range(seq.saturating_add(1)..)
            .next()
            .map(|(_, ids)| ids.clone());
        if let Some(other) = same {
            self.held.insert(id, s);
            let (a, b) = if other < id { (other, id) } else { (id, other) };
            self.fork(chain, a, b, StatementForkKind::SameSeq);
            return true;
        }
        for e in below.into_iter().flatten() {
            if let Some(before) = self.held.get(&e) {
                s.share_with(before);
            }
            self.fresh.push((id, e));
        }
        for l in above.into_iter().flatten() {
            self.fresh.push((l, id));
        }
        // Pairs: this statement's predecessor, and any held successor. A
        // chain's first statement is pinned too, with the one of another
        // device that it builds on: every boundary is then durable, and
        // replicas that hold different windows still decide alike.
        let mut pins = Vec::new();
        if seq == 1 {
            pins.push((chain, id));
        }
        if let Some(p) = s.prev
            && let Some(b) = self.placed(&p)
            && is_step(b, &s, community)
        {
            pins.extend([(b.chain(), p), (chain, id)]);
        }
        let next = seqs_at(&self.chains, &chain, seq.saturating_add(1));
        let firsts = self.chains.range(of_signer(&chain.0));
        let firsts = firsts.flat_map(|(c, _)| seqs_at(&self.chains, c, 1));
        for a in next.chain(firsts).filter_map(|a| self.held.get(a)) {
            if a.prev == Some(id) && is_step(&s, a, community) {
                pins.extend([(chain, id), (a.chain(), a.id())]);
            }
        }
        self.held.insert(id, s);
        self.loose.entry(chain).or_default().insert((seq, id));
        for (chain, id) in pins {
            self.pin(&chain, &[id]);
        }
        true
    }

    /// The statement `id`, if it has its place in its chain: one that is set
    /// aside says nothing yet.
    fn placed(&self, id: &Hash) -> Option<&HeadsStatement> {
        let s = self.held.get(id)?;
        let mut here = seqs_at(&self.chains, &s.chain(), s.seq);
        here.any(|i| i == id).then_some(s)
    }

    /// Sets `s` aside until the membership entry `on` is here. Of each chain
    /// only the last [`WINDOW`] are: whoever has the others will say so again.
    fn set_aside(&mut self, s: HeadsStatement, on: EntryId) {
        let (id, chain) = (s.id(), s.chain());
        self.held.insert(id, s);
        self.aside.insert(id, on);
        let held = &self.held;
        let of = |id: &Hash| held.get(id).filter(|s| s.chain() == chain);
        let mut mine: Vec<(u64, Hash)> = self
            .aside
            .keys()
            .filter_map(|id| Some((of(id)?.seq, *id)))
            .collect();
        mine.sort_unstable();
        for (_, id) in mine.iter().rev().skip(WINDOW) {
            self.aside.remove(id);
            self.held.remove(id);
        }
    }

    /// Drops unpinned, non-latest statements of `chain` beyond the window.
    fn trim(&mut self, chain: &Chain) {
        let (Some(seqs), Some(loose)) = (self.chains.get_mut(chain), self.loose.get_mut(chain))
        else {
            return;
        };
        let latest = seqs.keys().next_back().copied();
        let is_latest = |l: &BTreeSet<(u64, Hash)>| l.last().is_some_and(|x| Some(x.0) == latest);
        while loose.len() > WINDOW + usize::from(is_latest(loose)) {
            let Some((seq, id)) = loose.pop_first() else {
                return;
            };
            if let Some(ids) = seqs.get_mut(&seq) {
                ids.remove(&id);
                if ids.is_empty() {
                    seqs.remove(&seq);
                }
            }
            self.held.remove(&id);
            // (Not compared yet is open too: several can go at once.)
            let fresh = self.fresh.iter().any(|(b, a)| *b == id || *a == id);
            if self.doubted.remove(&id) || fresh {
                let below = seqs.range(..seq).next_back().into_iter();
                let below = below.flat_map(|(_, ids)| ids);
                for b in below {
                    let above = seqs.range(seq..).next().into_iter();
                    let above = above.flat_map(|(_, ids)| ids);
                    self.fresh.extend(above.map(|a| (*a, *b)));
                }
            }
        }
    }

    /// The durable set: pinned statements and each chain's latest.
    fn durable_now(&self) -> BTreeSet<Hash> {
        let mut out: BTreeSet<Hash> = self
            .pinned
            .iter()
            .filter(|id| self.held.contains_key(id))
            .copied()
            .collect();
        for seqs in self.chains.values() {
            if let Some((_, ids)) = seqs.iter().next_back() {
                out.extend(ids.iter().copied());
            }
        }
        out.extend(self.aside.keys());
        out
    }

    /// Reports changes to the durable set to the journal.
    fn settle(&mut self) {
        let now = self.durable_now();
        let gone: BTreeSet<Hash> = self.durable.keys().copied().collect();
        let gone: BTreeSet<Hash> = gone.difference(&now).copied().collect();
        self.durable.retain(|id, _| !gone.contains(id));
        let mut changes = Vec::new();
        for id in now {
            // What was written as the difference to one that goes now has to
            // be written again.
            let stands = self.durable.get(&id);
            if stands.is_some_and(|base| base.is_none_or(|b| !gone.contains(&b))) {
                continue;
            }
            if let Some(s) = self.held.get(&id) {
                // The latest pinned one before it: that is on disk, or goes
                // there with this one.
                let before = self.chains.get(&s.chain()).into_iter();
                let base = before
                    .flat_map(|seqs| seqs.range(..s.seq).rev())
                    .flat_map(|(_, ids)| ids)
                    .find(|b| self.pinned.contains(b))
                    .and_then(|b| self.held.get(b));
                let d = StatementDelta::new(s, base);
                self.durable.insert(id, d.base());
                changes.push(StatementChange::Keep(Box::new(d)));
            }
        }
        changes.extend(gone.into_iter().map(StatementChange::Drop));
        if let Some(j) = self.journal.as_mut() {
            j.append(&mut changes);
        }
    }
}

/// The IDs in `chain` with the number `seq`.
fn seqs_at<'a>(
    chains: &'a BTreeMap<Chain, BTreeMap<u64, BTreeSet<Hash>>>,
    chain: &Chain,
    seq: u64,
) -> impl Iterator<Item = &'a Hash> + use<'a> {
    let at = chains.get(chain).and_then(|s| s.get(&seq));
    at.into_iter().flatten()
}

impl CommunityStore {
    /// Does statement `s` cover the entry at `node` of `log`: is that one of
    /// the heads it lists for the log, or in their past? `None` if a head
    /// that isn't stored here yet could tell.
    pub(crate) fn covers(&self, s: &HeadsStatement, log: &LogId, node: usize) -> Option<bool> {
        let c = self.cover(s, log);
        if c.past.contains(node) {
            Some(true)
        } else {
            c.complete.then_some(false)
        }
    }

    /// Everything in `log` that `s` covers. Whoever looks at a channel asks
    /// that about each entry of somebody who was put out, so it is worked out
    /// once. What is before a head never changes; only heads that were
    /// missing can arrive.
    fn cover(&self, s: &HeadsStatement, log: &LogId) -> Arc<Cover> {
        let key = (s.sig.0, *log);
        let kept = self.book().covers.table().covers.get(&key).cloned();
        if let Some(c) = &kept
            && c.complete
        {
            return c.clone();
        }
        let heads = s.heads_of(log);
        let graph = self.graph_of(log);
        let here = graph.into_iter();
        let known = here.flat_map(|g| heads.iter().filter_map(|h| g.idx(h)));
        let known: Vec<usize> = known.collect();
        let complete = heads.iter().all(|h| self.contains(h));
        if let Some(c) = kept
            && c.heads == known.len()
            && !complete
        {
            return c;
        }
        let c = Arc::new(Cover {
            past: graph.map(|g| g.closure(&known)).unwrap_or_default(),
            heads: known.len(),
            complete,
        });
        self.book().covers.keep(key, &c);
        c
    }

    /// Is `identity` a sequencer in the current state (§7.4)?
    pub fn is_sequencer(&self, identity: &IdentityId) -> bool {
        let view = self.membership();
        pooch_auth::sequencers(view, &view.state()).contains(identity)
    }

    /// Adds a heads statement (from any peer, or signed here). It is
    /// checked (community, signature, signer is a sequencer now or at the
    /// statement's own membership heads), kept if it can matter for
    /// anchoring, and checked against the chain's other statements for
    /// forks. Entries' statuses may change.
    pub fn add_statement(&mut self, s: HeadsStatement) -> StatementAdded {
        // The first has the number 1, and every other one names the one
        // before it.
        let has_place = s.seq == 1 || (s.seq > 1 && s.prev.is_some());
        if s.community != self.community() || !has_place || !s.verify() {
            return StatementAdded::Bad;
        }
        if self.book().held.contains_key(&s.id()) {
            return StatementAdded::Known;
        }
        if self.lists_too_much(&s) {
            return StatementAdded::TooLong;
        }
        // Whether somebody ever had a say is asked of all that is known here,
        // and only keeps strangers out: whose turn it is at a cut-off is
        // asked there. What the statement is worth depends on it alone.
        let view = self.membership();
        let named = || view.device_gone(&s.signer, &s.device);
        let known = view.device_valid_at(&s.signer, &s.device, &view.heads()) || named();
        if !known || !view.was_sequencer(&s.signer) {
            return StatementAdded::NotSequencer;
        }
        let id = s.id();
        let added = self.take_statement(s, &mut BTreeMap::new());
        if added != StatementAdded::Kept {
            return added;
        }
        self.book_mut().settle();
        let book = self.book();
        if book.durable.contains_key(&id) {
            StatementAdded::Kept
        } else if book.held.contains_key(&id) {
            StatementAdded::Held
        } else {
            StatementAdded::Known
        }
    }

    /// Takes in a statement that is genuine, if its device was one of its
    /// signer's by the statement's own membership heads. If one of those is
    /// missing here, it is set aside. So whoever has the same entries and was
    /// given the same statements takes the same ones, in whatever order all
    /// of it came.
    fn take_statement(
        &mut self,
        s: HeadsStatement,
        room: &mut BTreeMap<IdentityId, usize>,
    ) -> StatementAdded {
        if let Some(on) = self.waits_for(&s) {
            self.book_mut().set_aside(s, on);
            return StatementAdded::Kept;
        }
        let heads = s.heads_of(&self.community());
        let set = self.membership().graph().closure_of_ids(heads);
        if !self.stood(&s.chain(), &set, s.id(), heads) {
            return StatementAdded::NotSequencer;
        }
        if self.admit(s, room) {
            StatementAdded::Kept
        } else {
            StatementAdded::Known
        }
    }

    /// Whether `s` lists more logs that aren't here than an honest signer's
    /// would. It isn't kept then, and neither may a caller. Everybody can
    /// make up logs, and with each statement on top of a long one everybody
    /// would hold another long list.
    pub fn lists_too_much(&self, s: &HeadsStatement) -> bool {
        let community = self.community();
        let known = |l: &LogId| *l == community || self.content_log(l).is_some();
        let unknown = s.logs.iter().filter(|l| !known(&l.log)).count();
        let missing = || {
            s.logs
                .iter()
                .flat_map(|l| &l.heads)
                .filter(|h| !self.contains(h))
        };
        // Most are short, and need no look at each head.
        let many = s.logs.iter().map(|l| l.heads.len()).sum::<usize>() > UNKNOWN_HEADS
            && missing().count() > UNKNOWN_HEADS;
        (unknown > UNKNOWN_LOGS || many)
            && (unknown > 2 * self.content_logs().len() + UNKNOWN_LOGS_SERVER
                || !self.servers().contains(&s.signer))
    }

    fn servers(&self) -> Vec<IdentityId> {
        self.membership().state().servers
    }

    /// Adds everything that [`CommunityStore::take_statement_changes`] had
    /// said to keep, in any order. Of each only the community and the
    /// signature are checked, since the signer may have stopped being a
    /// sequencer since, and the limits. What can't be read any more is left
    /// out: sync fetches it again if it still matters. False if there was
    /// such a one.
    pub fn restore_statements(&mut self, mut kept: Vec<StatementDelta>) -> bool {
        // A statement builds on an earlier one of its chain.
        kept.sort_by_key(StatementDelta::seq);
        let many = kept.len();
        let mut room = BTreeMap::new();
        let mut read: BTreeMap<Hash, HeadsStatement> = BTreeMap::new();
        for d in kept {
            let base = d.base();
            self.book_mut().durable.insert(d.id(), base);
            if let Some(s) = d.on(base.and_then(|b| read.get(&b)))
                && s.community == self.community()
                && s.verify()
                && !self.lists_too_much(&s)
            {
                read.insert(s.id(), s.clone());
                self.take_statement(s, &mut room);
            }
        }
        // Whoever had stated more than is kept: what is missing between two
        // statements had to go then, and stays forgotten.
        for (signer, most) in room {
            if self.book().listed_by(&signer) > most / 2 {
                let lost = self.between(&signer);
                let forgotten = &mut self.book_mut().forgotten;
                forgotten.entry(signer).or_default().union_with(&lost);
            }
        }
        read.len() == many
    }

    /// The membership entries that `signer` stated in a statement that isn't
    /// here, by the ones before and after it.
    fn between(&self, signer: &IdentityId) -> BitSet {
        let (book, community) = (self.book(), self.community());
        let graph = self.membership().graph();
        let mut out = BitSet::default();
        for chain in book.open_chains(signer) {
            let ids = book.chains.get(&chain).into_iter().flatten();
            let mut before: &[EntryId] = &[];
            for s in ids.flat_map(|(_, ids)| ids) {
                let Some(s) = book.held.get(s) else {
                    continue;
                };
                let heads = s.heads_of(&community);
                if heads != before && s.prev.is_some_and(|p| !book.held.contains_key(&p)) {
                    let had = graph.closure_of_ids(before);
                    let has = graph.closure_of_ids(heads);
                    let new = has.iter().filter(|&n| !had.contains(n));
                    new.for_each(|n| out.insert(n));
                }
                before = heads;
            }
        }
        out
    }

    /// False if it was here already, or its chain is known to be forked.
    /// `room`: how much is kept of each signer, as far as that was asked.
    fn admit(&mut self, s: HeadsStatement, room: &mut BTreeMap<IdentityId, usize>) -> bool {
        let community = self.community();
        let (id, chain) = (s.id(), s.chain());
        let most = *room.entry(chain.0).or_insert_with(|| {
            if self.membership().was_server(&chain.0) {
                LISTED_BY_SERVER
            } else {
                LISTED
            }
        });
        if !self.book_mut().insert(s, &community) {
            return false;
        }
        self.look_at_heads(id, 0, 0);
        self.run_statement_checks(None);
        self.keep_within(&chain.0, most);
        self.book_mut().trim(&chain);
        self.run_statement_checks(None);
        let book = self.book_mut();
        book.changes += 1;
        if book.unsure.len() > 1_000 + 2 * book.held.len() {
            let held = &book.held;
            book.unsure.retain(|(_, id, ..)| held.contains_key(id));
        }
        if book.waits.len() > book.most_waits {
            // A statement that isn't kept shows nothing any more.
            let held = &book.held;
            book.waits
                .retain(|(_, _, b, a)| held.contains_key(b) && held.contains_key(a));
            book.most_waits = 1_000 + 2 * book.waits.len();
        }
        true
    }

    /// Whether the heads that statement `id` lists are heads, from the
    /// `head`th of the `log`th log on. If an entry is missing for that, it
    /// goes on when it arrives. A statement whose heads aren't heads is
    /// refused together with its chain, as two that contradict each other
    /// are: whoever hears of it before the entries and whoever hears of it
    /// after them come to the same.
    fn look_at_heads(&mut self, id: Hash, log: usize, mut head: usize) {
        let Some(s) = self.book().held.get(&id) else {
            return;
        };
        let chain = s.chain();
        for (n, l) in s.logs.iter().enumerate().skip(log) {
            let missing = l.heads.iter().enumerate().skip(head);
            let missing = missing
                .map(|(i, h)| (i, *h))
                .find(|(_, h)| !self.contains(h));
            head = 0;
            if let Some((i, h)) = missing {
                self.book_mut().unsure.insert((h, id, n, i));
                return;
            }
            let apart = l.heads.len() < 2
                || self.graph_of(&l.log).is_none_or(|g| {
                    let nodes = l.heads.iter().filter_map(|h| g.idx(h));
                    g.are_apart(&nodes.collect::<Vec<_>>())
                });
            if !apart {
                let kind = StatementForkKind::NotHeads { log: l.log };
                return self.book_mut().fork(chain, id, id, kind);
            }
        }
    }

    /// If `signer` has more than `most` ([`length`]) pinned, unpins what is
    /// needed least ([`CommunityStore::choose`]). It is decided anew when
    /// there are new membership entries too: a statement can come before the
    /// ban that it lists, and until then nobody can tell what it is good
    /// for.
    fn keep_within(&mut self, signer: &IdentityId, most: usize) {
        let entries = self.membership().graph().len();
        let book = self.book();
        let due = book.cut.get(signer).is_some_and(|n| *n != entries);
        if !due && book.listed_by(signer) <= most {
            return;
        }
        let stays = self.choose(signer, most);
        let lost = self.stated_only_by(signer, &stays);
        let book = self.book_mut();
        book.cut.insert(*signer, entries);
        if !lost.is_empty() {
            book.forgotten.entry(*signer).or_default().union_with(&lost);
        }
        for chain in book.open_chains(signer) {
            let ids = book.chains.get(&chain).into_iter().flatten();
            let ids: Vec<Hash> = ids.flat_map(|(_, ids)| ids).copied().collect();
            let (pins, rest): (Vec<Hash>, Vec<Hash>) =
                ids.into_iter().partition(|id| stays.contains(id));
            rest.iter().for_each(|id| book.unpin(&chain, id));
            book.pin(&chain, &pins);
            book.trim(&chain);
        }
    }

    /// The membership entries of which `signer`'s boundaries go if only
    /// `stays` are kept.
    fn stated_only_by(&self, signer: &IdentityId, stays: &BTreeSet<Hash>) -> BitSet {
        let (book, community) = (self.book(), self.community());
        let graph = self.membership().graph();
        let past = |s: &HeadsStatement| graph.closure_of_ids(s.heads_of(&community));
        let goes = |id: &Hash| book.pinned.contains(id) && !stays.contains(id);
        let mut out = BitSet::default();
        for chain in book.open_chains(signer) {
            let ids = book.chains.get(&chain).into_iter().flatten();
            for a in ids.flat_map(|(_, ids)| ids) {
                let Some(s) = book.held.get(a) else {
                    continue;
                };
                let before = s.prev.and_then(|p| book.held.get(&p));
                let before = before.filter(|b| is_step(b, s, &community));
                if (before.is_none() && s.prev.is_some())
                    || !(goes(a) || s.prev.is_some_and(|p| goes(&p)))
                {
                    continue;
                }
                let had = before.map(past).unwrap_or_default();
                past(s)
                    .iter()
                    .filter(|&n| !had.contains(n))
                    .for_each(|n| out.insert(n));
            }
        }
        out
    }

    /// Of all statements held of `signer`, those to keep, no longer than
    /// `most` together. All that can be a boundary, but for these steps, in
    /// this order, until it fits:
    ///
    /// 1. those in which no cut-off was stated: nothing ever asks for them.
    ///    The last of the longest chain first, so that one device uses up
    ///    nothing that another needs;
    /// 2. those of a cut-off, the last first of whoever signed the most.
    ///    So nobody can push out somebody else's by making many.
    ///
    /// Whoever holds the same statements and entries keeps the same.
    fn choose(&self, signer: &IdentityId, most: usize) -> BTreeSet<Hash> {
        struct Step {
            chain: usize,
            pair: Vec<Hash>,
            /// Who signed the cut-offs that it states first.
            by: BTreeSet<IdentityId>,
        }
        let (view, book, community) = (self.membership(), self.book(), self.community());
        let cut_offs = view.all_cut_offs();
        let mut steps: Vec<Step> = Vec::new();
        // By chain: the steps to let go of first.
        let mut plain: BTreeMap<usize, Vec<usize>> = BTreeMap::new();
        let mut of: BTreeMap<IdentityId, BTreeSet<(u64, usize)>> = BTreeMap::new();
        for (c, chain) in book.open_chains(signer).iter().enumerate() {
            let mut open = cut_offs.clone();
            let ids = book.chains.get(chain).into_iter().flatten();
            for s in ids.filter_map(|(_, ids)| book.held.get(ids.first()?)) {
                let heads = s.heads_of(&community);
                let mut pair = vec![s.id()];
                let before = s.prev.and_then(|p| book.placed(&p));
                let before = before.filter(|b| is_step(b, s, &community));
                if let Some(b) = before {
                    pair.push(b.id());
                } else if s.seq != 1 {
                    continue;
                }
                let mut by = BTreeSet::new();
                if let Some(b) = before.filter(|_| s.seq == 1) {
                    // Another device had stated these.
                    let covered = view.closure(b.heads_of(&community));
                    open.retain(|(n, _)| !covered.contains(*n));
                }
                let covered = view.closure(heads);
                open.retain(|(n, who)| {
                    let here = covered.contains(*n);
                    if here {
                        by.insert(*who);
                    }
                    !here
                });
                let n = steps.len();
                if by.is_empty() {
                    plain.entry(c).or_default().push(n);
                }
                for who in &by {
                    of.entry(*who).or_default().insert((s.seq, n));
                }
                steps.push(Step { chain: c, pair, by });
            }
        }
        // How many steps need each statement, for which chain it was counted
        // first, and how long the chains are.
        let mut needed: BTreeMap<Hash, usize> = BTreeMap::new();
        let mut counted: BTreeMap<Hash, usize> = BTreeMap::new();
        let mut long: BTreeMap<usize, usize> = BTreeMap::new();
        let size = |id: &Hash| book.held.get(id).map_or(0, length);
        for s in &steps {
            for id in &s.pair {
                let n = needed.entry(*id).or_default();
                *n += 1;
                if *n == 1 {
                    counted.insert(*id, s.chain);
                    *long.entry(s.chain).or_default() += size(id);
                }
            }
        }
        let mut let_go = |s: &Step, long: &mut BTreeMap<usize, usize>| {
            for id in &s.pair {
                let n = needed.entry(*id).or_default();
                *n = n.saturating_sub(1);
                if *n == 0 {
                    needed.remove(id);
                    let chain = counted.get(id).copied().unwrap_or(s.chain);
                    *long.entry(chain).or_default() -= size(id);
                }
            }
        };
        while long.values().sum::<usize>() > most {
            let left = plain.iter().filter(|(_, steps)| !steps.is_empty());
            let longest = left.max_by_key(|(c, _)| long.get(c)).map(|(c, _)| *c);
            let step = longest.and_then(|c| plain.get_mut(&c)?.pop());
            let Some(s) = step.and_then(|n| steps.get(n)) else {
                break;
            };
            let_go(s, &mut long);
        }
        while long.values().sum::<usize>() > most {
            let with_most = of.iter_mut().max_by_key(|(_, steps)| steps.len());
            let Some((who, (_, n))) =
                with_most.and_then(|(who, all)| Some((*who, all.pop_last()?)))
            else {
                break;
            };
            if let Some(s) = steps.get_mut(n) {
                s.by.remove(&who);
                if s.by.is_empty() {
                    let_go(s, &mut long);
                }
            }
        }
        needed.into_keys().collect()
    }

    /// `id` was stored: a check may have been waiting for it.
    pub(crate) fn entry_arrived(&mut self, id: &EntryId) {
        let before = self.book().forks.len();
        let due = self.book().aside.iter().filter(|(_, on)| *on == id);
        let due: Vec<Hash> = due.map(|(s, _)| *s).collect();
        for s in &due {
            let book = self.book_mut();
            book.aside.remove(s);
            if let Some(s) = book.held.remove(s) {
                self.take_statement(s, &mut BTreeMap::new());
            }
        }
        let waiting = (*id, Hash::ZERO, 0, 0)..=(*id, Hash([0xff; 32]), usize::MAX, usize::MAX);
        let waiting: Vec<_> = self.book().unsure.range(waiting).copied().collect();
        for w in waiting {
            self.book_mut().unsure.remove(&w);
            self.look_at_heads(w.1, w.2, w.3);
        }
        self.run_statement_checks(Some(id));
        if !due.is_empty() || self.book().forks.len() != before {
            self.book_mut().settle();
        }
    }

    /// Compares the statements that nobody has compared yet, and those that
    /// were waiting for `arrived`.
    fn run_statement_checks(&mut self, arrived: Option<&EntryId>) {
        for (b, a) in std::mem::take(&mut self.book_mut().fresh) {
            let book = self.book();
            let (Some(earlier), Some(later)) = (book.held.get(&a), book.held.get(&b)) else {
                continue;
            };
            let chain = later.chain();
            match self.rollback(earlier, later) {
                Ok(None) => {}
                Ok(Some((log, head))) => {
                    let kind = StatementForkKind::Rollback { log, head };
                    self.book_mut().fork(chain, a, b, kind);
                }
                Err(missing) => {
                    let waits = missing.into_iter().map(|(log, e)| (e, log, b, a));
                    let book = self.book_mut();
                    book.waits.extend(waits);
                    book.doubted.extend([a, b]);
                }
            }
        }
        let Some(e) = arrived else {
            return;
        };
        let [no, all] = [Hash::ZERO, Hash([0xff; 32])];
        let due = self
            .book()
            .waits
            .range((*e, no, no, no)..=(*e, all, all, all));
        let due: Vec<_> = due.copied().collect();
        for wait in due {
            let (_, log, b, a) = wait;
            self.book_mut().waits.remove(&wait);
            let book = self.book();
            let (Some(earlier), Some(later)) = (book.held.get(&a), book.held.get(&b)) else {
                continue;
            };
            let chain = later.chain();
            // Nothing is new in the other logs.
            match self.dropped(&log, earlier.heads_of(&log), later.heads_of(&log)) {
                Ok(None) => {}
                Ok(Some(head)) => {
                    let kind = StatementForkKind::Rollback { log, head };
                    self.book_mut().fork(chain, a, b, kind);
                }
                Err(missing) => {
                    self.book_mut().waits.insert((missing, log, b, a));
                }
            }
        }
    }

    /// Does `later` drop a head that `earlier` listed? Which one, if so. Each
    /// log is judged by itself: what is missing in one hides nothing in
    /// another. If nothing shows yet, but could, for each of those logs an
    /// entry that is missing here: asking again is no use before one of them
    /// arrives.
    #[allow(clippy::type_complexity)]
    pub fn rollback(
        &self,
        earlier: &HeadsStatement,
        later: &HeadsStatement,
    ) -> Result<Option<(LogId, EntryId)>, Vec<(LogId, EntryId)>> {
        let mut missing = Vec::new();
        for l in &earlier.logs {
            match self.dropped(&l.log, &l.heads, later.heads_of(&l.log)) {
                Ok(None) => {}
                Ok(Some(head)) => return Ok(Some((l.log, head))),
                Err(e) => missing.push((l.log, e)),
            }
        }
        if missing.is_empty() {
            Ok(None)
        } else {
            Err(missing)
        }
    }

    /// [`Self::rollback`] for one log, of which first `heads` were listed and
    /// then `now`.
    fn dropped(
        &self,
        log: &LogId,
        heads: &[EntryId],
        now: &[EntryId],
    ) -> Result<Option<EntryId>, EntryId> {
        // Most logs still have the heads they had.
        if heads.iter().all(|h| now.binary_search(h).is_ok()) {
            return Ok(None);
        }
        if let Some(missing) = now.iter().find(|h| !self.contains(h)) {
            return Err(*missing);
        }
        // Every head of the later one is here, so one that isn't is not in
        // their past either. The past is worked out once for the log: both
        // lists can be long.
        let graph = self.graph_of(log);
        let past = graph.map(|g| (g, g.closure_of_ids(now)));
        let in_past = |h: &EntryId| {
            past.as_ref()
                .is_some_and(|(g, past)| g.idx(h).is_some_and(|n| past.contains(n)))
        };
        let kept = |h: &EntryId| now.binary_search(h).is_ok() || in_past(h);
        Ok(heads.iter().find(|h| !kept(h)).copied())
    }

    /// The boundary for membership node `y` on `chain`: the lowest-`seq`
    /// statement `A` covering `y`, with its predecessor `B`. `B` is `None`
    /// when `A` starts the chain (`prev` is `None`): nothing was stated
    /// before it, so `B` covers nothing. If `A` is a device's first and `B`,
    /// of another device, covers `y` as well, this chain has nothing to say
    /// about `y`: the other one has.
    fn boundary(&self, chain: &Chain, y: usize) -> Boundary<'_> {
        let book = self.book();
        let community = self.community();
        let Some(seqs) = book.chains.get(chain) else {
            return Boundary::None;
        };
        for ids in seqs.values() {
            // Two statements at one seq is a fork; forked chains are
            // skipped before this is called.
            let Some(a) = ids.iter().find_map(|id| book.held.get(id)) else {
                continue;
            };
            match self.covers(a, &community, y) {
                Some(true) => {}
                Some(false) => continue,
                None => return Boundary::Unknown,
            }
            let Some(p) = a.prev else {
                return Boundary::Pair(None, a);
            };
            let Some(b) = book.placed(&p) else {
                // Its predecessor will come with it (sync keeps pairs).
                return Boundary::Unknown;
            };
            if !a.follows(b) {
                // The signer broke its own chain.
                return Boundary::Unknown;
            }
            return match self.covers(b, &community, y) {
                Some(false) => Boundary::Pair(Some(b), a),
                Some(true) if a.seq == 1 => Boundary::None,
                // The lowest held statement covering `y` follows one that
                // also does: that one was trimmed or is missing.
                Some(true) | None => Boundary::Unknown,
            };
        }
        Boundary::None
    }

    /// Was the entry at `node` of `log` seen before or after the
    /// membership entry at node `y`? See the module docs.
    pub(crate) fn side(&self, y: usize, log: &LogId, node: usize) -> Side {
        let held = &self.book().held;
        let covers = |id: &Hash| held.get(id).and_then(|s| self.covers(s, log, node));
        let asked = |of: &Kept| {
            let Kept::Pair(b, a) = of else {
                return Word::Is(Side::Undecided);
            };
            match (b.as_ref().map_or(Some(false), covers), covers(a)) {
                (Some(true), _) => Word::Is(Side::Before),
                (Some(false), Some(false)) => Word::Is(Side::After),
                (Some(false), Some(true)) => Word::Tie,
                (None, _) | (Some(false), None) => Word::Is(Side::Undecided),
            }
        };
        let (mut tie, mut silent) = (false, false);
        // One signer after the other, all devices of each together.
        for of in self.boundaries(y).chunk_by(|x, y| x.0 == y.0) {
            if matches!(of, [(_, Kept::Silent)]) {
                // It may have known. Whoever is asked next and had both at
                // once doesn't make that "after".
                silent |= !tie;
                continue;
            }
            let said = of.iter().map(|(_, p)| asked(p));
            match said.fold(Word::Nothing, Word::and) {
                Word::Nothing => {}
                Word::Tie => tie = true,
                Word::Is(side) => return side,
            }
        }
        if tie && !silent {
            Side::After
        } else {
            Side::Undecided
        }
    }

    /// Whether the device of `chain` was one of its signer's for whoever has
    /// seen `heads` and what is before them, all of which is in `set`, and no
    /// more. What arrives later never changes that, or a signer could take
    /// back what a device had said by changing its own history.
    fn stood(&self, chain: &Chain, set: &BitSet, key: Hash, heads: &[EntryId]) -> bool {
        let view = self.membership();
        let (signer, device) = chain;
        let plain = view
            .identities()
            .stood_in(view.graph(), signer, device, set);
        plain.unwrap_or_else(|| {
            self.book().covers.was((key, *chain), || {
                let then = view.as_of(heads);
                then.is_ok_and(|v| v.device_valid_at(signer, device, heads))
            })
        })
    }

    /// Whether the device of `chain` had been taken away when membership
    /// entry `y` came, whose past with itself is `at_y`.
    fn gone_by(&self, chain: &Chain, y: usize, at_y: &BitSet) -> bool {
        let view = self.membership();
        let y = view.graph().id(y);
        view.identities().names(&chain.0, &chain.1, at_y) && !self.stood(chain, at_y, y, &[y])
    }

    /// The first membership entry that `s` lists and that isn't here.
    fn waits_for(&self, s: &HeadsStatement) -> Option<EntryId> {
        let mut heads = s.heads_of(&self.community()).iter();
        heads.find(|h| !self.contains(h)).copied()
    }

    /// What decides about the membership entry at node `y`, in the order in
    /// which it is asked. [`Kept::Unknown`] ends it: what would come next
    /// isn't known yet. The same for every entry of whoever that one is
    /// about, so worked out once, until there is another statement, fork or
    /// membership entry.
    fn boundaries(&self, y: usize) -> Arc<Pairs> {
        let view = self.membership();
        let graph = view.graph();
        let book = self.book();
        let now = (book.changes, book.forks.len(), graph.len());
        let kept = book.covers.table().pairs.get(&y).cloned();
        if let Some((at, pairs)) = kept
            && at == now
        {
            return pairs;
        }
        let at_y = graph.closure(&[y]);
        let mut pairs = Vec::new();
        let order = pooch_auth::sequencers(view, &view.state_in(&at_y));
        for (n, signer) in order.iter().enumerate() {
            // A device that had been taken away before has nothing to say,
            // and nothing that it does harms the others.
            let gone = |c: &Chain| self.gone_by(c, y, &at_y);
            let mut forked = book.forks.range(of_signer(signer)).map(|(c, _)| c);
            if forked.any(|c| !gone(c)) {
                pairs.push((n, Kept::Silent));
                continue;
            }
            let mut unknown = false;
            if book.forgotten.get(signer).is_some_and(|f| f.contains(y)) {
                pairs.push((n, Kept::Unknown));
                unknown = true;
            }
            for chain in book.open_chains(signer).iter().filter(|c| !gone(c)) {
                match self.boundary(chain, y) {
                    Boundary::None => {}
                    Boundary::Unknown => {
                        pairs.push((n, Kept::Unknown));
                        unknown = true;
                    }
                    Boundary::Pair(b, a) => {
                        pairs.push((n, Kept::Pair(b.map(HeadsStatement::id), a.id())));
                    }
                }
            }
            // It says "after" or "undecided": nobody else is asked.
            if unknown {
                break;
            }
        }
        let pairs = Arc::new(pairs);
        book.covers.keep_pairs(y, now, &pairs);
        pairs
    }

    /// Whether what `signer` says about the order counts for nothing now,
    /// because one of its devices, not taken away yet, contradicted itself.
    pub fn is_silent(&self, signer: &IdentityId) -> bool {
        let view = self.membership();
        let mut forked = self.book().forks.range(of_signer(signer));
        forked.any(|(c, _)| !view.device_gone(signer, &c.1))
    }

    /// Statements kept durably: each chain's latest, boundary-candidate
    /// pairs and fork evidence. What sync announces and a caller persists.
    pub fn statements(&self) -> impl Iterator<Item = &HeadsStatement> {
        let book = self.book();
        book.durable.keys().filter_map(|id| book.held.get(id))
    }

    /// IDs of the statements kept durably, sorted.
    pub fn statement_ids(&self) -> Vec<Hash> {
        let book = self.book();
        let held = |id: &&Hash| book.held.contains_key(id);
        book.durable.keys().filter(held).copied().collect()
    }

    /// What two replicas compare: the statements kept durably that both must
    /// have if they hold the same entries. Whoever holds others too, says so
    /// only when these differ.
    ///
    /// - Only those of whoever ever had a say, by what counts here: somebody
    ///   else's were taken because that counted once.
    /// - Not those that are set aside: whoever has the missing entry may have
    ///   refused them.
    /// - Not those of forked chains: two replicas may hold different evidence
    ///   that a chain is forked, and neither takes more of it.
    pub fn open_statement_ids(&self) -> Vec<Hash> {
        let (book, community) = (self.book(), self.community());
        let mut had_say: BTreeMap<IdentityId, bool> = BTreeMap::new();
        let mut ids = BTreeSet::new();
        for (chain, seqs) in &book.chains {
            let had = had_say.entry(chain.0);
            let had = *had.or_insert_with(|| self.membership().was_sequencer(&chain.0));
            if !had || book.forks.contains_key(chain) {
                continue;
            }
            let all = seqs.values().flatten();
            let all: Vec<(&Hash, &HeadsStatement)> =
                all.filter_map(|id| book.held.get_key_value(id)).collect();
            ids.extend(all.last().map(|(id, _)| **id));
            for (id, s) in all {
                if !book.pinned.contains(id) {
                    continue;
                }
                if s.seq == 1 {
                    ids.insert(*id);
                }
                let Some(p) = s.prev else {
                    continue;
                };
                let before = book.placed(&p);
                if before.is_some_and(|b| book.pinned.contains(&p) && is_step(b, s, &community)) {
                    ids.extend([p, *id]);
                }
            }
        }
        ids.into_iter().collect()
    }

    /// A held statement by ID.
    pub fn statement(&self, id: &Hash) -> Option<&HeadsStatement> {
        self.book().held.get(id)
    }

    /// True if the statement is held (durably or in the window).
    pub fn has_statement(&self, id: &Hash) -> bool {
        self.book().held.contains_key(id)
    }

    /// The latest statement held for the chain of `device`.
    pub fn latest_statement_of(&self, device: &PublicKey) -> Option<&HeadsStatement> {
        let book = self.book();
        let aside = book.aside.keys().filter_map(|id| book.held.get(id));
        book.chains
            .iter()
            .filter(|(chain, _)| chain.1 == *device)
            .filter_map(|(_, seqs)| seqs.iter().next_back())
            .flat_map(|(_, ids)| ids.iter())
            .filter_map(|id| book.held.get(id))
            .chain(aside.filter(|s| s.device == *device))
            .max_by_key(|s| (s.seq, s.id()))
    }

    /// What the first statement of `device` builds on: of the last
    /// statements of `signer`'s other devices, the one that covers most of
    /// the membership log.
    pub fn statement_before(
        &self,
        signer: &IdentityId,
        device: &PublicKey,
    ) -> Option<&HeadsStatement> {
        let (view, community) = (self.membership(), self.community());
        let others = self.book().open_chains(signer).into_iter();
        let others = others.filter(|c| c.1 != *device);
        let last = others.filter_map(|c| self.latest_statement_of(&c.1));
        last.max_by_key(|s| (view.closure(s.heads_of(&community)).len(), s.id()))
    }

    /// Chains found forked, with their evidence.
    pub fn statement_forks(&self) -> Vec<StatementFork> {
        self.book().forks.values().cloned().collect()
    }

    /// From now on, record changes to the durable statement set for
    /// [`CommunityStore::take_statement_changes`].
    pub fn enable_statement_journal(&mut self) {
        let book = self.book_mut();
        book.journal.get_or_insert_with(Vec::new);
    }

    /// Changes to the durable statement set since the last call (empty
    /// unless journaling). Persist them before sending anything that
    /// depends on them.
    pub fn take_statement_changes(&mut self) -> Vec<StatementChange> {
        self.book_mut()
            .journal
            .as_mut()
            .map(std::mem::take)
            .unwrap_or_default()
    }

    /// Spike 8: whether the community saw `entry` before or after the
    /// membership entry `cut_off`, from the statements held here. `None`
    /// if either is not stored, or `entry` is not a content entry.
    pub fn anchor_side(&self, cut_off: &EntryId, entry: &EntryId) -> Option<Side> {
        let y = self.membership().graph().idx(cut_off)?;
        let log = self.content_log_of(entry)?;
        let node = self.graph_of(&log)?.idx(entry)?;
        Some(self.side(y, &log, node))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// About `n` entries.
    fn cover(n: usize) -> Arc<Cover> {
        let mut past = BitSet::default();
        past.insert(n - 1);
        Arc::new(Cover {
            past,
            heads: 1,
            complete: true,
        })
    }

    /// What all of it really takes, but for its place in the tables.
    fn taken(covers: &Covers) -> usize {
        let table = covers.table();
        let sets = table.covers.values().map(|c| c.past.bytes());
        let pairs = table.pairs.values();
        let pairs = pairs.map(|(_, p)| p.len() * size_of::<(usize, Kept)>());
        sets.sum::<usize>() + pairs.sum::<usize>()
    }

    /// Everything that is kept counts, and never comes to more than the
    /// limit, for all logs and all bans together.
    #[test]
    fn what_statements_cover_stays_within_its_room() {
        let covers = Covers::default();
        let pairs: Arc<Pairs> = Arc::new(vec![(0, Kept::Unknown); 20_000]);
        let one = cover(8 << 20);
        for n in 0..100u8 {
            covers.keep(([n; 64], Hash([n; 32])), &one);
            covers.keep_pairs(usize::from(n), (0, 0, 0), &pairs);
            assert!(taken(&covers) <= MAX_COVERS, "{} bytes", taken(&covers));
            assert!(taken(&covers) <= covers.table().bytes);
        }
        // What replaces something doesn't count twice.
        let covers = Covers::default();
        for n in 0..100 {
            covers.keep(([1; 64], Hash([1; 32])), &one);
            covers.keep_pairs(1, (n, 0, 0), &pairs);
        }
        let twice = 2 * taken(&covers);
        assert!(covers.table().bytes < twice);
    }
}
