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
//!   `y` ([`pooch_auth::sequencers`]; whoever `y` puts out isn't one any
//!   more), each with all the devices together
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
//! exchanged statements decide alike whatever their windows hold. If there
//! is too much of a signer ([`StatementLimits`]), whatever isn't kept or taken
//! in leaves them undecided about it, and nobody else is asked instead. A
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

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use pooch_crypto::PublicKey;
use pooch_wire::dag::BitSet;
use pooch_wire::statement::{HeadsStatement, LogHeads, StatementDelta};
use pooch_wire::{EntryId, Hash, IdentityId, LogId};

use crate::store::CommunityStore;

/// A statement chain: the signing identity and device.
pub type Chain = (IdentityId, PublicKey);

/// Unpinned, non-latest statements kept in memory per chain, so a pair
/// whose halves arrive out of order can still be recognised.
const WINDOW: usize = 64;
/// How much room statements may take, in bytes: the lists, what is still to
/// be compared, what is set aside, and the copy of the file on the disk that
/// is kept in memory.
///
/// Whoever is over it loses first what can't decide anything: statements
/// between which nobody was put out. Then the newest boundaries go
/// (see `choose`), and nobody can know any more what that
/// signer had said about those cut-offs. If all that isn't enough, nobody
/// knows it about any. It is always "undecided" then, for good, and never as
/// if they had said nothing, or the next signer would be asked in their
/// place.
///
/// Nobody else can push out the word of whoever was ever a server. The others
/// share what there is for all of them: many who fill it leave each the same
/// part of it, an honest one too.
#[derive(Clone, Copy, Debug)]
pub struct StatementLimits {
    /// For each one who was ever on the server list. The community's server
    /// states everything all the time: this is 5,000 changes of the
    /// membership with 100 channels that are all in use, or 2,000 with 3,000
    /// threads besides.
    pub server: usize,
    /// For each of the others, who state only while there is no server.
    pub other: usize,
    /// For all of those together. If it isn't enough, whoever has the most
    /// goes down first.
    pub others: usize,
    /// For what is set aside of one signer. That is part of the others.
    pub aside: usize,
    /// For the list of one statement, whoever signed it.
    pub longest: usize,
}

impl Default for StatementLimits {
    fn default() -> Self {
        StatementLimits {
            server: 144 << 20,
            other: 24 << 20,
            others: 52 << 20,
            aside: 4 << 20,
            longest: LONGEST,
        }
    }
}

/// What a statement takes besides its list: itself, its places in the
/// tables, and what is on the disk.
const STATEMENT: usize = 2_500;
/// What a log takes in a list that is shared with the statement before.
const LOG: usize = 8;
/// An open comparison, for one log ([`Open::waits`]).
const WAIT: usize = 200;
/// A list of which it isn't known yet whether it is one of heads.
const UNSURE: usize = 300;
/// An entry that is remembered as forgotten, here and on the disk.
const GAP: usize = 150;
/// The longest list of one statement, in bytes: about 55,000 logs. A longer
/// one could be sent whole to nobody who joins later, but by the server.
const LONGEST: usize = 4_000_000;
/// Logs unknown here that a statement may list. An honest admin states only
/// what they hold, which arrives here sooner or later: then the statement is
/// asked for again.
const UNKNOWN_LOGS: usize = 1_000;
/// The same for the community's server, besides twice the logs that are
/// known. Somebody who just joined knows none. More than people can start
/// ([`crate::LogLimits`]), with the channels.
const UNKNOWN_LOGS_SERVER: usize = 25_000;
/// Heads unknown here that a statement may list, but for the server's: 1 MB.
/// More than anybody has loose ends that somebody else lacks.
const UNKNOWN_HEADS: usize = 32_000;

/// What the heads of one log take, in memory.
fn row(l: &LogHeads) -> usize {
    110 + 32 * l.heads.len()
}

/// What `s` takes in memory, if `before` is there too and shares with it what
/// is the same.
fn room(s: &HeadsStatement, before: Option<&HeadsStatement>) -> usize {
    STATEMENT + LOG * s.logs.len() + new_rows(s, before).map(|l| row(l)).sum::<usize>()
}

/// The heads that `s` doesn't share with `before`.
fn new_rows<'a>(
    s: &'a HeadsStatement,
    before: Option<&'a HeadsStatement>,
) -> impl Iterator<Item = &'a Arc<LogHeads>> {
    let mut old = before.into_iter().flat_map(|b| &b.logs).peekable();
    s.logs.iter().filter(move |l| {
        while old.next_if(|o| o.log < l.log).is_some() {}
        !old.peek().is_some_and(|o| Arc::ptr_eq(o, l))
    })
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
    /// What this signer had said about these membership entries is gone for
    /// good ([`CommunityStore::restore_forgotten`]). `None`: about any.
    Forgotten(IdentityId, Option<BTreeSet<EntryId>>),
    /// A statement of this chain with this number wasn't taken in
    /// ([`CommunityStore::restore_missed`]).
    Missed(Chain, u64),
    /// This chain has forked ([`CommunityStore::restore_forked`]). The proof
    /// is among the statements, as long as there is room for it.
    Forked(Chain),
}

/// What nobody here can know any more of a signer's word, because it was
/// more than is kept.
#[derive(Clone, Debug)]
enum Gone {
    /// What they had said about these membership entries.
    About(BTreeSet<EntryId>),
    /// Everything, and whatever they say from now on.
    All,
}

impl Default for Gone {
    fn default() -> Self {
        Gone::About(BTreeSet::new())
    }
}

impl Gone {
    /// How many there are. It only grows.
    fn len(&self) -> usize {
        match self {
            Gone::About(e) => e.len(),
            Gone::All => usize::MAX,
        }
    }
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
    /// It was shown once. The proof took too much room, so it is gone, and
    /// the IDs of its statements are zero.
    ProofGone,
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
pub(crate) enum Word {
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
    pub(crate) fn and(self, other: Word) -> Word {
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
    /// A statement needed to tell is missing here: the predecessor of the
    /// first statement covering the cut-off.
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
pub(crate) enum Kept {
    /// It has contradicted itself, so nothing that it says counts.
    Silent,
    /// Something is missing here.
    Unknown,
    /// A boundary, by the IDs of its statements.
    Pair(Option<Hash>, Hash),
}

/// Everything there is about one cut-off ([`CommunityStore::boundaries`]),
/// each with the place of its signer in the order.
pub(crate) type Pairs = Vec<(usize, Kept)>;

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
    /// How many of those were worked out, ever.
    worked_out: usize,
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
        table.worked_out += 1;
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
            *self = CoverTable {
                worked_out: self.worked_out,
                ..CoverTable::default()
            };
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

/// What can't be told yet about the statements of one signer, because an
/// entry is missing.
#[derive(Clone, Debug, Default)]
struct Open {
    /// Comparisons of two statements: the entry that is missing for one log,
    /// the log, the later statement and the earlier one. None of these is
    /// ever let go of while both are here, or a fork could be hidden behind
    /// others.
    waits: BTreeSet<(EntryId, LogId, Hash, Hash)>,
    /// Lists that may not be lists of heads, by the entry that each waits
    /// for, and how far they were looked through.
    unsure: BTreeMap<EntryId, Vec<(Arc<LogHeads>, usize)>>,
}

/// The statements a store keeps (see the module docs).
#[derive(Clone, Debug, Default)]
pub(crate) struct Book {
    /// Every statement held, by ID.
    held: BTreeMap<Hash, HeadsStatement>,
    /// Those of them that list a membership entry which isn't here, and that
    /// one. Nobody can tell yet whether the device was one then, so they say
    /// nothing and prove nothing, as if they hadn't arrived. Only this
    /// device's own are durable, because a signer has to know what it signed.
    /// Whoever has the others will offer them again.
    aside: BTreeMap<Hash, EntryId>,
    /// This device, if it signs statements.
    me: Option<PublicKey>,
    /// Per chain, but for those: `seq` → IDs (two IDs at one `seq` is a fork).
    chains: BTreeMap<Chain, BTreeMap<u64, BTreeSet<Hash>>>,
    /// Statements in a boundary-candidate pair or in fork evidence.
    pinned: BTreeSet<Hash>,
    limits: StatementLimits,
    /// What each signer's statements take, at most. What goes is taken off
    /// only when it is counted anew ([`Book::count`]).
    used: BTreeMap<IdentityId, usize>,
    /// Whose may be less by now, because it grew since it was counted.
    grown: BTreeSet<IdentityId>,
    /// The statement that came last. It stays until the next one comes, even
    /// if it is an old one: it may be half of a proof.
    newest: Option<Hash>,
    /// Per chain, by `seq`: the statements that aren't pinned.
    loose: BTreeMap<Chain, BTreeSet<(u64, Hash)>>,
    /// The durable set as last reported: on which other statement each builds
    /// there, and how many bytes its list has.
    durable: BTreeMap<Hash, (Option<Hash>, usize)>,
    /// Forked chains.
    pub(crate) forks: BTreeMap<Chain, StatementFork>,
    /// Pairs of statements of one chain, the later one first, that nobody has
    /// compared yet: does it drop something that the earlier one listed?
    fresh: Vec<(Hash, Hash)>,
    /// Where that can't be told yet, by signer.
    open: BTreeMap<IdentityId, Open>,
    /// Statements that had such a comparison. If one goes, those before and
    /// after it are compared with each other in its place.
    doubted: BTreeSet<Hash>,
    /// What had to go. They could put something else in its place, so nobody
    /// takes their word on it again.
    forgotten: BTreeMap<IdentityId, Gone>,
    /// How many of those are written down.
    noted: BTreeMap<IdentityId, usize>,
    /// The highest number of a statement of each chain that was refused, or
    /// of which there were too many to set it aside. Until that one or a later
    /// one is here, the chain says "undecided" where it would say nothing.
    missed: BTreeMap<Chain, u64>,
    /// Which of those have to be written down.
    missed_new: BTreeSet<Chain>,
    /// Which forks are written down.
    forks_noted: BTreeSet<Chain>,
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
                && let Some(l) = self.loose.get_mut(chain)
            {
                l.remove(&(s.seq, *id));
            }
        }
    }

    fn unpin(&mut self, chain: &Chain, id: &Hash) {
        if let Some(s) = self.held.get(id)
            && self.pinned.remove(id)
        {
            self.loose.entry(*chain).or_default().insert((s.seq, *id));
        }
    }

    /// Notes that `signer` takes so many bytes more.
    fn takes(&mut self, signer: IdentityId, bytes: usize) {
        *self.used.entry(signer).or_default() += bytes;
        self.grown.insert(signer);
    }

    /// Whether nothing that `signer` says is taken any more.
    fn is_full(&self, signer: &IdentityId) -> bool {
        matches!(self.forgotten.get(signer), Some(Gone::All))
    }

    /// The statements of `signer` that are set aside, in order.
    fn aside_of(&self, signer: &IdentityId) -> Vec<&HeadsStatement> {
        let all = self.aside.keys().filter_map(|id| self.held.get(id));
        let mut all: Vec<_> = all.filter(|s| s.signer == *signer).collect();
        all.sort_by_key(|s| (s.device, s.seq, s.id()));
        all
    }

    /// Counts anew what `signer` takes, and clears away what belongs to
    /// statements that are gone.
    fn count(&mut self, signer: &IdentityId) -> usize {
        let (held, mut sum) = (&self.held, 0);
        if let Some(open) = self.open.get_mut(signer) {
            // (The journal may still hold a list whose statements are gone.)
            let all = self.chains.range(of_signer(signer));
            let all = all.flat_map(|(_, seqs)| seqs.values().flatten());
            let lists = all.filter_map(|id| held.get(id)).flat_map(|s| &s.logs);
            let several = lists.filter(|l| l.heads.len() > 1);
            let here: HashSet<*const LogHeads> = several.map(Arc::as_ptr).collect();
            open.waits
                .retain(|(_, _, b, a)| held.contains_key(b) && held.contains_key(a));
            open.unsure.retain(|_, of| {
                of.retain(|(l, _)| here.contains(&Arc::as_ptr(l)));
                !of.is_empty()
            });
            let unsure = open.unsure.values().map(Vec::len);
            sum += WAIT * open.waits.len() + UNSURE * unsure.sum::<usize>();
        }
        let mut add = |all: &mut dyn Iterator<Item = &HeadsStatement>| {
            let mut before: Option<&HeadsStatement> = None;
            for s in all {
                let disk = self.durable.get(&s.id()).map_or(0, |(_, n)| *n);
                sum += disk + room(s, before.filter(|b| b.device == s.device));
                before = Some(s);
            }
        };
        for (_, seqs) in self.chains.range(of_signer(signer)) {
            let ids = seqs.values().flatten();
            add(&mut ids.filter_map(|id| held.get(id)));
        }
        add(&mut self.aside_of(signer).into_iter());
        if let Some(Gone::About(e)) = self.forgotten.get(signer) {
            sum += GAP * e.len();
        }
        self.used.insert(*signer, sum);
        self.grown.remove(signer);
        sum
    }

    /// From now on nobody here knows what `signer` had said about `entries`.
    fn forget(&mut self, signer: &IdentityId, entries: BTreeSet<EntryId>) {
        if entries.is_empty() {
            return;
        }
        self.takes(*signer, GAP * entries.len());
        if let Gone::About(e) = self.forgotten.entry(*signer).or_default() {
            e.extend(entries);
        }
    }

    /// Notes that the statement `seq` of `chain` wasn't taken in.
    fn miss(&mut self, chain: Chain, seq: u64) {
        let last = self.missed.entry(chain).or_default();
        if seq > *last {
            *last = seq;
            self.missed_new.insert(chain);
            self.changes += 1;
        }
    }

    /// The chains of `signer` of which a later statement exists than there is
    /// here.
    fn behind(&self, signer: &IdentityId) -> impl Iterator<Item = &Chain> {
        let last = |c: &Chain| self.chains.get(c)?.keys().next_back().copied();
        let all = self.missed.range(of_signer(signer));
        all.filter(move |(c, seq)| last(c) < Some(**seq))
            .map(|(c, _)| c)
    }

    /// Lets go of all statements on `chain`.
    fn let_go(&mut self, chain: &Chain) {
        let ids = self.chains.remove(chain).unwrap_or_default();
        for id in ids.into_values().flatten() {
            self.held.remove(&id);
            self.pinned.remove(&id);
            self.doubted.remove(&id);
        }
        self.loose.remove(chain);
    }

    /// Lets go of what is set aside of `signer`'s, but for this device's own.
    fn let_go_aside(&mut self, signer: &IdentityId) {
        let mut all = self.aside_of(signer);
        all.retain(|s| Some(s.device) != self.me);
        let all: Vec<_> = all.iter().map(|s| (s.id(), s.chain(), s.seq)).collect();
        for (id, chain, seq) in all {
            self.aside.remove(&id);
            self.held.remove(&id);
            self.miss(chain, seq);
        }
    }

    /// Lets go of everything that `signer` had said, and takes nothing more.
    fn forget_all(&mut self, signer: &IdentityId) {
        let chains = self.chains.range(of_signer(signer)).map(|(c, _)| *c);
        for c in chains.collect::<Vec<_>>() {
            self.let_go(&c);
        }
        let aside: Vec<Hash> = self.aside_of(signer).iter().map(|s| s.id()).collect();
        for id in aside {
            self.aside.remove(&id);
            self.held.remove(&id);
        }
        self.forgotten.insert(*signer, Gone::All);
    }

    /// The chains of `signer` that can still decide something.
    fn open_chains(&self, signer: &IdentityId) -> Vec<Chain> {
        let all = self.chains.range(of_signer(signer)).map(|(c, _)| *c);
        all.filter(|c| !self.forks.contains_key(c)).collect()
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
        stay.retain(|id| self.held.contains_key(id));
        self.pinned.extend(stay);
        self.loose.remove(&chain);
    }

    /// Adds a statement that already passed the admission checks. Returns
    /// the lists of several heads in it that weren't there before, or `None`
    /// if it was already held, or its chain is known to be forked.
    /// [`Book::trim`] comes after that.
    fn insert(&mut self, mut s: HeadsStatement, community: &Hash) -> Option<Vec<Arc<LogHeads>>> {
        let id = s.id();
        let chain = s.chain();
        if self.held.contains_key(&id) {
            return None;
        }
        let seq = s.seq;
        if self.forks.contains_key(&chain) {
            if !self.is_built_on(&chain.0, &id) {
                return None;
            }
            self.takes(chain.0, room(&s, None));
            let seqs = self.chains.entry(chain).or_default();
            seqs.entry(seq).or_default().insert(id);
            self.held.insert(id, s);
            self.pinned.insert(id);
            return Some(Vec::new());
        }
        self.newest = Some(id);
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
            self.takes(chain.0, room(&s, None));
            self.held.insert(id, s);
            let (a, b) = if other < id { (other, id) } else { (id, other) };
            self.fork(chain, a, b, StatementForkKind::SameSeq);
            return Some(Vec::new());
        }
        // What is the same in one of its neighbours was looked at before.
        let mut news: Vec<Arc<LogHeads>> = Vec::new();
        let near = [&below, &above].map(|n| self.held.get(n.as_ref()?.first()?));
        for (n, other) in near.iter().enumerate() {
            if let Some(other) = other {
                s.share_with(other);
            }
            if n == 0 {
                news = new_rows(&s, *other).cloned().collect();
            }
        }
        let size = room(&s, near[0]);
        if let Some(above) = near[1] {
            news.retain(|l| above.heads_of(&l.log) != l.heads);
        }
        news.retain(|l| l.heads.len() > 1);
        self.takes(chain.0, size);
        for e in below.into_iter().flatten() {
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
        Some(news)
    }

    /// The statement `id`, if it has its place in its chain: one that is set
    /// aside says nothing yet.
    pub(crate) fn placed(&self, id: &Hash) -> Option<&HeadsStatement> {
        let s = self.held.get(id)?;
        let mut here = seqs_at(&self.chains, &s.chain(), s.seq);
        here.any(|i| i == id).then_some(s)
    }

    /// The statements of `device` with the number `n`, but for those that are
    /// set aside.
    pub(crate) fn numbered(&self, device: &PublicKey, n: u64) -> impl Iterator<Item = &Hash> {
        let of = self.chains.iter().filter(|(c, _)| c.1 == *device);
        of.filter_map(move |(_, seqs)| seqs.get(&n)).flatten()
    }

    /// Sets `s` aside until the membership entry `on` is here. Of each signer
    /// only the last [`WINDOW`] are, and no more than there is room for:
    /// whoever has the others will offer them again. (Not so what this device
    /// signed itself.)
    fn set_aside(&mut self, mut s: HeadsStatement, on: EntryId) {
        let (id, signer) = (s.id(), s.signer);
        let mine = |s: &HeadsStatement| Some(s.device) == self.me;
        let others = self.aside_of(&signer).into_iter();
        let mut same = others.filter(|o| o.device == s.device && o.seq < s.seq);
        if let Some(before) = same.next_back() {
            s.share_with(before);
        }
        self.held.insert(id, s);
        self.aside.insert(id, on);
        let mut all = self.aside_of(&signer);
        all.retain(|s| !mine(s));
        // (By number, whatever the device.)
        all.sort_by_key(|s| (s.seq, s.id()));
        let after = |n: usize| all.get(n + 1).map_or(0, |s| room(s, Some(all[n])));
        let mut taken = all.first().map_or(0, |s| room(s, None));
        taken += (0..all.len()).map(after).sum::<usize>();
        let mut gone = Vec::new();
        for (n, s) in all.iter().enumerate() {
            if all.len() - n <= WINDOW && taken <= self.limits.aside {
                break;
            }
            gone.push(s.id());
            taken -= room(s, None) + after(n);
            taken += all.get(n + 1).map_or(0, |s| room(s, None));
        }
        for id in gone {
            self.aside.remove(&id);
            if let Some(s) = self.held.remove(&id) {
                self.miss(s.chain(), s.seq);
            }
        }
        let size = self.held.get(&id).map_or(0, |s| room(s, None));
        self.takes(signer, size);
    }

    /// Drops unpinned statements of `chain` beyond the last `window`, but for
    /// its latest and the one that came last.
    fn trim(&mut self, chain: &Chain, window: usize) {
        let (Some(seqs), Some(loose)) = (self.chains.get_mut(chain), self.loose.get_mut(chain))
        else {
            return;
        };
        let latest = seqs.keys().next_back().copied();
        let is_latest = |l: &BTreeSet<(u64, Hash)>| l.last().is_some_and(|x| Some(x.0) == latest);
        while loose.len() > window + usize::from(is_latest(loose)) {
            let mut old = loose.iter().filter(|(seq, _)| Some(*seq) != latest);
            let Some(&(seq, id)) = old.find(|(_, id)| Some(*id) != self.newest) else {
                return;
            };
            loose.remove(&(seq, id));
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
        let mine = |id: &&Hash| {
            let s = self.held.get(id);
            self.me.is_some() && s.map(|s| s.device) == self.me
        };
        out.extend(self.aside.keys().filter(mine));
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
            if stands.is_some_and(|(base, _)| base.is_none_or(|b| !gone.contains(&b))) {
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
                let (d, signer) = (StatementDelta::new(s, base), s.signer);
                self.takes(signer, d.list_bytes());
                self.durable.insert(id, (d.base(), d.list_bytes()));
                changes.push(StatementChange::Keep(Box::new(d)));
            }
        }
        for (who, gone) in &self.forgotten {
            if self.noted.insert(*who, gone.len()) != Some(gone.len()) {
                let about = match gone {
                    Gone::About(e) => Some(e.clone()),
                    Gone::All => None,
                };
                changes.push(StatementChange::Forgotten(*who, about));
            }
        }
        for chain in self.forks.keys() {
            if self.forks_noted.insert(*chain) {
                changes.push(StatementChange::Forked(*chain));
            }
        }
        for chain in std::mem::take(&mut self.missed_new) {
            if let Some(seq) = self.missed.get(&chain) {
                changes.push(StatementChange::Missed(chain, *seq));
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
        if self.book().is_full(&s.signer) {
            return StatementAdded::Known;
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
        if self.lists_too_much(&s) {
            self.book_mut().miss(s.chain(), s.seq);
            self.book_mut().settle();
            return StatementAdded::TooLong;
        }
        let (id, signer) = (s.id(), s.signer);
        let added = self.take_statement(s);
        if added != StatementAdded::Kept {
            return added;
        }
        self.settle(&signer);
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
    fn take_statement(&mut self, s: HeadsStatement) -> StatementAdded {
        if let Some(on) = self.waits_for(&s) {
            self.book_mut().set_aside(s, on);
            return StatementAdded::Kept;
        }
        let heads = s.heads_of(&self.community());
        let set = self.membership().graph().closure_of_ids(heads);
        if !self.stood(&s.chain(), &set, heads) {
            return StatementAdded::NotSequencer;
        }
        if self.admit(s) {
            StatementAdded::Kept
        } else {
            StatementAdded::Known
        }
    }

    /// Whether `s` lists more that isn't here than an honest signer's would,
    /// or is longer than any may be. It isn't kept then, and neither may a
    /// caller. Everybody can make up logs, and with each statement on top of
    /// a long one everybody would hold another long list. What was taken once
    /// is never too much later: logs and entries only come in, and whoever was
    /// a server stays one here.
    pub fn lists_too_much(&self, s: &HeadsStatement) -> bool {
        if s.list_bytes() > self.book().limits.longest {
            return true;
        }
        let unknown = s.logs.iter().filter(|l| self.graph_of(&l.log).is_none());
        let unknown = unknown.count();
        // An entry counts as missing unless it is in *that* log: what is here
        // could be listed again under any number of made-up ones.
        let missing = || {
            let of = s.logs.iter().map(|l| (self.graph_of(&l.log), &l.heads));
            of.map(|(g, heads)| match g {
                Some(g) => heads.iter().filter(|h| g.idx(h).is_none()).count(),
                None => heads.len(),
            })
        };
        // Most are short, and need no look at each head.
        let many = s.logs.iter().map(|l| l.heads.len()).sum::<usize>() > UNKNOWN_HEADS
            && missing().sum::<usize>() > UNKNOWN_HEADS;
        (unknown > UNKNOWN_LOGS || many)
            && (unknown > 2 * self.content_logs().len() + UNKNOWN_LOGS_SERVER
                || !self.membership().was_server(&s.signer))
    }

    /// Whether nothing is taken any more of what `signer` states, because it
    /// was too much.
    pub fn takes_nothing_of(&self, signer: &IdentityId) -> bool {
        self.book().is_full(signer)
    }

    /// Says which device this is, if it signs statements. What it signed is
    /// kept, also while it can't be judged here.
    pub fn signs_with(&mut self, device: PublicKey) {
        self.book_mut().me = Some(device);
    }

    /// Other limits than the usual ones, for tests.
    #[doc(hidden)]
    pub fn limit_statements(&mut self, limits: StatementLimits) {
        self.book_mut().limits = limits;
    }

    /// How many bytes the statements of `signer` take, and how often it was
    /// worked out what the community was like once to judge any, for tests.
    #[doc(hidden)]
    pub fn statement_cost(&mut self, signer: &IdentityId) -> (usize, usize) {
        let bytes = self.book_mut().count(signer);
        (bytes, self.book().covers.table().worked_out)
    }

    /// Adds what [`StatementChange::Forgotten`] had said. That comes before
    /// [`CommunityStore::restore_statements`].
    pub fn restore_forgotten(&mut self, signer: IdentityId, about: Option<BTreeSet<EntryId>>) {
        let gone = about.map_or(Gone::All, Gone::About);
        let book = self.book_mut();
        book.noted.insert(signer, gone.len());
        book.forgotten.insert(signer, gone);
    }

    /// The number of the last statement of `chain` that wasn't taken in, for
    /// tests.
    #[doc(hidden)]
    pub fn missed_statement(&self, chain: &Chain) -> Option<u64> {
        self.book().missed.get(chain).copied()
    }

    /// Adds what [`StatementChange::Missed`] had said.
    pub fn restore_missed(&mut self, chain: Chain, seq: u64) {
        self.book_mut().missed.insert(chain, seq);
    }

    /// Adds what [`StatementChange::Forked`] had said. That comes after
    /// [`CommunityStore::restore_statements`], which finds the proof if it is
    /// still there.
    pub fn restore_forked(&mut self, chain: Chain) {
        let book = self.book_mut();
        book.forks_noted.insert(chain);
        let none = Hash::ZERO;
        book.fork(chain, none, none, StatementForkKind::ProofGone);
        book.changes += 1;
    }

    /// Adds everything that [`CommunityStore::take_statement_changes`] had
    /// said to keep, in any order. Of each only the community and the
    /// signature are checked, since the signer may have stopped being a
    /// sequencer since, and the limits. What can't be read any more is left
    /// out: sync fetches it again if it still matters. False if there was
    /// such a one.
    ///
    /// From then on changes are recorded, and what had to go here is the
    /// first of them. Otherwise the next start, with more room, would take
    /// what is left on the disk for all that the signer ever said.
    pub fn restore_statements(&mut self, mut kept: Vec<StatementDelta>) -> bool {
        self.enable_statement_journal();
        // A statement builds on an earlier one of its chain.
        kept.sort_by_key(StatementDelta::seq);
        let many = kept.len();
        // On how many each has yet to be, and those that are needed for that.
        let mut bases: BTreeMap<Hash, usize> = BTreeMap::new();
        for b in kept.iter().filter_map(StatementDelta::base) {
            *bases.entry(b).or_default() += 1;
        }
        let (mut bases_read, mut read) = (BTreeMap::<Hash, HeadsStatement>::new(), 0);
        for d in kept {
            let (id, base, size, signer) = (d.id(), d.base(), d.list_bytes(), d.signer());
            let book = self.book_mut();
            book.durable.insert(id, (base, size));
            book.takes(signer, size);
            let s = d.on(base.and_then(|b| bases_read.get(&b)));
            if let Some(b) = base
                && let Some(left) = bases.get_mut(&b)
            {
                *left -= 1;
                if *left == 0 {
                    bases_read.remove(&b);
                }
            }
            let Some(s) = s.filter(|s| s.community == self.community() && s.verify()) else {
                continue;
            };
            read += 1;
            if bases.get(&id).is_some_and(|left| *left > 0) {
                bases_read.insert(id, s.clone());
            }
            if self.book().is_full(&signer) {
                continue;
            }
            if self.lists_too_much(&s) {
                // It was taken once. Without it, somebody else would be asked.
                let lost = self.stated_first(&s);
                self.book_mut().forget(&signer, lost);
                read -= 1;
                continue;
            }
            if self.waits_for(&s).is_some() {
                // It had its place, before the end of the entries was lost.
                self.book_mut().miss(s.chain(), s.seq);
            }
            self.take_statement(s);
            self.keep_within(&signer);
        }
        self.book_mut().settle();
        read == many
    }

    /// The membership entries that `s` lists and that the one before it, as
    /// far as that is here, didn't.
    fn stated_first(&self, s: &HeadsStatement) -> BTreeSet<EntryId> {
        let (book, community) = (self.book(), self.community());
        let graph = self.membership().graph();
        let past = |s: &HeadsStatement| graph.closure_of_ids(s.heads_of(&community));
        let before = s.prev.and_then(|p| book.placed(&p));
        let had = before.map(past).unwrap_or_default();
        let new = past(s);
        let new = new.iter().filter(|&n| !had.contains(n));
        new.map(|n| graph.id(n)).collect()
    }

    /// False if it was here already, or its chain is known to be forked.
    fn admit(&mut self, s: HeadsStatement) -> bool {
        let community = self.community();
        let chain = s.chain();
        let Some(news) = self.book_mut().insert(s, &community) else {
            return false;
        };
        for l in news {
            self.look_at_heads(chain.0, l, 0);
        }
        self.run_statement_checks(None);
        self.book_mut().trim(&chain, WINDOW);
        self.run_statement_checks(None);
        self.book_mut().changes += 1;
        true
    }

    /// Whether `list`, of `signer`'s, is one of heads, from the `from`th on.
    /// If an entry is missing for that, it goes on when it arrives. Each log
    /// is judged by itself. A statement whose heads aren't heads is refused
    /// together with its chain, as two that contradict each other are:
    /// whoever hears of it before the entries and whoever hears of it after
    /// them come to the same.
    fn look_at_heads(&mut self, signer: IdentityId, list: Arc<LogHeads>, from: usize) {
        let mut rest = list.heads.iter().enumerate().skip(from);
        if let Some((n, missing)) = rest.find(|(_, h)| !self.contains(h)) {
            let (missing, book) = (*missing, self.book_mut());
            book.takes(signer, UNSURE);
            let open = book.open.entry(signer).or_default();
            open.unsure.entry(missing).or_default().push((list, n));
            return;
        }
        let apart = self.graph_of(&list.log).is_none_or(|g| {
            let nodes = list.heads.iter().filter_map(|h| g.idx(h));
            g.are_apart(&nodes.collect::<Vec<_>>())
        });
        if apart {
            return;
        }
        for chain in self.book().open_chains(&signer) {
            let book = self.book();
            let ids = book.chains.get(&chain).into_iter().flatten();
            let mut all = ids.flat_map(|(_, ids)| ids);
            let has = |s: &HeadsStatement| s.heads_of(&list.log) == list.heads;
            let bad = all.find(|id| book.held.get(id).is_some_and(has)).copied();
            if let Some(id) = bad {
                let kind = StatementForkKind::NotHeads { log: list.log };
                self.book_mut().fork(chain, id, id, kind);
            }
        }
    }

    /// Reports what changed about `signer`'s statements, once they are within
    /// their limits.
    fn settle(&mut self, signer: &IdentityId) {
        self.book_mut().settle();
        // What stays may be written anew then, and longer than before.
        while self.keep_within(signer) {
            self.book_mut().settle();
        }
    }

    /// Lets go of statements if those of `signer`, or of all who never were a
    /// server, take too much room ([`StatementLimits`]). True if any went.
    fn keep_within(&mut self, signer: &IdentityId) -> bool {
        let limits = self.book().limits;
        let used = |s: &Self, who: &IdentityId| s.book().used.get(who).copied().unwrap_or(0);
        // Only then it matters who it is.
        let mut most = limits.other;
        if used(self, signer) > most && self.membership().was_server(signer) {
            most = limits.server;
        }
        // Counting takes a while, so there is some room again afterwards.
        let near = |n: usize| n - n / 8;
        let mut any = false;
        if used(self, signer) > most && self.book_mut().count(signer) > near(most) {
            self.shrink(signer, most - most / 4, false);
            any = true;
        }
        if self.book().used.values().sum::<usize>() <= limits.others {
            return any;
        }
        let servers = self.membership().ever_servers();
        let others = |s: &Self| -> Vec<(usize, IdentityId)> {
            let all = s
                .book()
                .used
                .iter()
                .filter(|(who, _)| !servers.contains(who));
            all.map(|(who, n)| (*n, *who)).collect()
        };
        let sum = |all: &[(usize, IdentityId)]| all.iter().map(|(n, _)| *n).sum::<usize>();
        if sum(&others(self)) <= limits.others {
            return any;
        }
        for who in self.book().grown.clone() {
            self.book_mut().count(&who);
        }
        // Whoever has the most goes down first, but not below what their
        // devices said last: what they say next is worth nothing without it.
        // If that isn't enough, whoever has the most then loses all of it,
        // the owner last: somebody could make any number of admins, each with
        // a little less.
        let owner = self.membership().owner();
        let mut down: BTreeSet<IdentityId> = BTreeSet::new();
        while sum(&others(self)) > near(limits.others) {
            let mut all = others(self);
            all.retain(|(n, _)| *n > 0);
            let left = all.iter().filter(|(_, who)| !down.contains(who));
            if let Some((most, who)) = left.max().copied() {
                self.shrink(&who, most / 2, true);
                if self.book_mut().count(&who) > most / 2 {
                    down.insert(who);
                }
            } else if let Some((_, who)) = all.iter().max_by_key(|(n, who)| (*who != owner, *n)) {
                let book = self.book_mut();
                book.forget_all(who);
                book.count(who);
                book.changes += 1;
            } else {
                break;
            }
            any = true;
        }
        any
    }

    /// Lets go of what is needed least of `signer`'s, until it takes no more
    /// than `goal`. Whatever goes that could have decided something is
    /// forgotten for good. If that isn't enough, all of it goes, unless the
    /// `last` statement of each device is to stay.
    fn shrink(&mut self, signer: &IdentityId, goal: usize, last: bool) {
        // What is set aside says nothing yet.
        self.book_mut().let_go_aside(signer);
        // What waits for its other half. (If that comes, it is undecided:
        // the latest one stays, and covers what this one did.)
        for chain in self.book().open_chains(signer) {
            self.book_mut().trim(&chain, 0);
        }
        self.run_statement_checks(None);
        // What can decide something, in the order of `choose`. Sharing makes
        // it hard to say beforehand how much goes with it.
        let mut most = goal;
        while self.book_mut().count(signer) > goal && most > goal / 64 {
            let stays = self.choose(signer, most);
            let lost = self.stated_only_by(signer, &stays);
            let book = self.book_mut();
            book.forget(signer, lost);
            let before = book.held.len();
            for chain in book.open_chains(signer) {
                let ids = book.chains.get(&chain).into_iter().flatten();
                let ids: Vec<Hash> = ids.flat_map(|(_, ids)| ids).copied().collect();
                let go = ids.iter().filter(|id| !stays.contains(id));
                go.for_each(|id| book.unpin(&chain, id));
                book.trim(&chain, 0);
            }
            if book.held.len() == before {
                most -= most.div_ceil(4);
            }
            self.run_statement_checks(None);
        }
        // Devices that were taken away: what they do mustn't harm the others.
        let view = self.membership();
        let chains = self.book().chains.range(of_signer(signer)).map(|(c, _)| *c);
        let gone: Vec<Chain> = chains.filter(|c| view.device_gone(&c.0, &c.1)).collect();
        for chain in gone {
            if self.book_mut().count(signer) <= goal {
                return;
            }
            let (book, community) = (self.book(), self.community());
            let last = book.chains.get(&chain).and_then(|s| s.values().next_back());
            let last = last.into_iter().flatten().find_map(|id| book.held.get(id));
            let graph = self.membership().graph();
            let past = last.map(|s| graph.closure_of_ids(s.heads_of(&community)));
            let lost = past.iter().flat_map(BitSet::iter).map(|n| graph.id(n));
            let lost = lost.collect();
            let book = self.book_mut();
            book.forget(signer, lost);
            book.let_go(&chain);
        }
        if !last && self.book_mut().count(signer) > goal {
            self.book_mut().forget_all(signer);
            self.book_mut().count(signer);
        }
        self.book_mut().changes += 1;
    }

    /// The membership entries of which `signer`'s boundaries go if only
    /// `stays` are kept.
    fn stated_only_by(&self, signer: &IdentityId, stays: &BTreeSet<Hash>) -> BTreeSet<EntryId> {
        let (book, community) = (self.book(), self.community());
        let goes = |id: &Hash| book.pinned.contains(id) && !stays.contains(id);
        let mut out = BTreeSet::new();
        for chain in book.open_chains(signer) {
            let ids = book.chains.get(&chain).into_iter().flatten();
            for a in ids.flat_map(|(_, ids)| ids) {
                let Some(s) = book.held.get(a) else {
                    continue;
                };
                let before = s.prev.and_then(|p| book.placed(&p));
                let before = before.filter(|b| is_step(b, s, &community));
                // (A device's first one is a step by itself, also when the one
                // that it builds on went before it.)
                if (before.is_some() || s.seq == 1) && (goes(a) || s.prev.is_some_and(|p| goes(&p)))
                {
                    out.extend(self.stated_first(s));
                }
            }
        }
        out
    }

    /// Of all statements held of `signer`, those to keep, no longer than
    /// `most` together. All that can be a boundary, but for these steps, in
    /// this order, until it fits:
    ///
    /// 1. those in which no cut-off was stated: nothing ever asks for them;
    /// 2. those of a cut-off, the last first of whoever signed the most.
    ///    So nobody can push out somebody else's by making many.
    ///
    /// Each time the last of the longest chain first, so that one device uses
    /// up nothing that another needs, and before all others those of a device
    /// that was taken away.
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
        let mut of: BTreeMap<usize, BTreeMap<IdentityId, BTreeSet<(u64, usize)>>> = BTreeMap::new();
        let chains = book.open_chains(signer);
        let gone: Vec<bool> = chains
            .iter()
            .map(|c| view.device_gone(&c.0, &c.1))
            .collect();
        // What each takes, by the statement before it.
        let mut sizes: BTreeMap<Hash, usize> = BTreeMap::new();
        for (c, chain) in chains.iter().enumerate() {
            let mut last = None;
            let ids = book.chains.get(chain).into_iter().flatten();
            for s in ids
                .flat_map(|(_, ids)| ids)
                .filter_map(|id| book.held.get(id))
            {
                let disk = book.durable.get(&s.id()).map_or(0, |(_, n)| *n);
                sizes.insert(s.id(), disk + room(s, last));
                last = Some(s);
            }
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
                let of = of.entry(c).or_default();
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
        let size = |id: &Hash| sizes.get(id).copied().unwrap_or(0);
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
        let first = |c: &usize, long: &BTreeMap<usize, usize>| {
            let gone = gone.get(*c).copied().unwrap_or(false);
            (gone, long.get(c).copied().unwrap_or(0))
        };
        while long.values().sum::<usize>() > most {
            let left = plain.iter().filter(|(_, steps)| !steps.is_empty());
            let next = left.max_by_key(|(c, _)| first(c, &long)).map(|(c, _)| *c);
            let step = next.and_then(|c| plain.get_mut(&c)?.pop());
            let Some(s) = step.and_then(|n| steps.get(n)) else {
                break;
            };
            let_go(s, &mut long);
        }
        while long.values().sum::<usize>() > most {
            let left = of
                .iter_mut()
                .filter(|(_, by)| by.values().any(|s| !s.is_empty()));
            let next = left.max_by_key(|(c, _)| first(c, &long));
            let with_most = next.and_then(|(_, by)| by.iter_mut().max_by_key(|(_, s)| s.len()));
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
        let mut signers = BTreeSet::new();
        for s in &due {
            let book = self.book_mut();
            book.aside.remove(s);
            if let Some(s) = book.held.remove(s) {
                signers.insert(s.signer);
                self.take_statement(s);
            }
        }
        let open = self.book_mut().open.iter_mut();
        let waiting = open.filter_map(|(who, open)| Some((*who, open.unsure.remove(id)?)));
        for (signer, lists) in waiting.collect::<Vec<_>>() {
            for (list, from) in lists {
                // (Unless the statements with that list are gone.)
                if Arc::strong_count(&list) > 1 {
                    self.look_at_heads(signer, list, from);
                }
            }
        }
        self.run_statement_checks(Some(id));
        for signer in &signers {
            self.settle(signer);
        }
        if signers.is_empty() && self.book().forks.len() != before {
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
                    let book = self.book_mut();
                    book.takes(chain.0, WAIT * missing.len());
                    let waits = missing.into_iter().map(|(log, e)| (e, log, b, a));
                    book.open.entry(chain.0).or_default().waits.extend(waits);
                    book.doubted.extend([a, b]);
                }
            }
        }
        let Some(e) = arrived else {
            return;
        };
        let [no, all] = [Hash::ZERO, Hash([0xff; 32])];
        let range = (*e, no, no, no)..=(*e, all, all, all);
        let open = self.book().open.values();
        let due = open.flat_map(|o| o.waits.range(range.clone()));
        let due: Vec<_> = due.copied().collect();
        for open in self.book_mut().open.values_mut() {
            open.waits.retain(|w| w.0 != *e);
        }
        for (_, log, b, a) in due {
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
                    let open = self.book_mut().open.entry(chain.0).or_default();
                    open.waits.insert((missing, log, b, a));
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
        let graph = self.membership().graph();
        // (All the heads are here, or the statement would be set aside.)
        let covers = |s: &HeadsStatement| {
            let mut heads = s.heads_of(&community).iter().filter_map(|h| graph.idx(h));
            heads.any(|n| n == y || graph.before(y, n))
        };
        let Some(seqs) = book.chains.get(chain) else {
            return Boundary::None;
        };
        for ids in seqs.values() {
            // Two statements at one seq is a fork; forked chains are
            // skipped before this is called.
            let Some(a) = ids.iter().find_map(|id| book.held.get(id)) else {
                continue;
            };
            if !covers(a) {
                continue;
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
            return match covers(b) {
                false => Boundary::Pair(Some(b), a),
                true if a.seq == 1 => Boundary::None,
                // The lowest held statement covering `y` follows one that
                // also does: that one was trimmed or is missing.
                true => Boundary::Unknown,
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
    ///
    /// Nearly every statement lists the same membership heads as the one
    /// before, so what had to be worked out is remembered by those.
    fn stood(&self, chain: &Chain, set: &BitSet, heads: &[EntryId]) -> bool {
        let view = self.membership();
        let (graph, ids) = (view.graph(), view.identities());
        let (signer, device) = chain;
        let plain = ids.stood_in(graph, signer, device, set);
        plain.unwrap_or_else(|| {
            let key = match heads {
                [one] => *one,
                _ => pooch_crypto::hash_blake3(&heads.iter().flat_map(|h| h.0).collect::<Vec<_>>()),
            };
            let covers = &self.book().covers;
            covers.was((key, *chain), || ids.stood(graph, signer, device, set))
        })
    }

    /// Whether the device of `chain` had been taken away when membership
    /// entry `y` came, whose past with itself is `at_y`.
    fn gone_by(&self, chain: &Chain, y: usize, at_y: &BitSet) -> bool {
        let view = self.membership();
        let y = view.graph().id(y);
        view.identities().names(&chain.0, &chain.1, at_y) && !self.stood(chain, at_y, &[y])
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
    pub(crate) fn boundaries(&self, y: usize) -> Arc<Pairs> {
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
            // They said more than is kept, and nobody knows what.
            if book.is_full(signer) {
                pairs.push((n, Kept::Unknown));
                break;
            }
            // A device that had been taken away before has nothing to say,
            // and nothing that it does harms the others.
            let gone = |c: &Chain| self.gone_by(c, y, &at_y);
            let mut forked = book.forks.range(of_signer(signer)).map(|(c, _)| c);
            if forked.any(|c| !gone(c)) {
                pairs.push((n, Kept::Silent));
                continue;
            }
            let mut unknown = false;
            if matches!(book.forgotten.get(signer), Some(Gone::About(e)) if e.contains(&graph.id(y)))
            {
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
            // There was more of its word than was taken in here.
            let mut behind = book.behind(signer).filter(|c| !gone(c));
            if behind.any(|c| matches!(self.boundary(c, y), Boundary::None)) {
                pairs.push((n, Kept::Unknown));
                unknown = true;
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
        // (One that is set aside may never say anything.)
        let book = self.book();
        let last = |c: &Chain| book.chains.get(c)?.values().next_back()?.first();
        let last = others.filter_map(|c| book.held.get(last(&c)?));
        last.max_by_key(|s| (view.closure(s.heads_of(&community)).len(), s.id()))
    }

    /// What the statement after `last` names as its `step`: `last` if that
    /// one was the first to cover some cut-off, or else what `last` names.
    /// All of those are let go of after everything else, so the line of them
    /// doesn't break.
    pub fn step_after(&self, last: &HeadsStatement) -> Option<Hash> {
        let community = self.community();
        let heads = last.heads_of(&community);
        // The one before it may not be kept. Then the last one at which
        // somebody was put out does as well: it names that.
        let before = last.prev.and_then(|p| self.statement(&p));
        let before = before.or_else(|| self.statement(&last.step?));
        let before = before.map_or(&[][..], |b| b.heads_of(&community));
        if before == heads {
            return last.step;
        }
        let view = self.membership();
        let (old, new) = (view.closure(before), view.closure(heads));
        let first = |n: usize| new.contains(n) && !old.contains(n);
        let cut_offs = view.all_cut_offs();
        if cut_offs.iter().any(|(n, _)| first(*n)) {
            Some(last.id())
        } else {
            last.step
        }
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
