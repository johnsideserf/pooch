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
//!   `y` ([`pooch_auth::sequencers`]), each with all its devices together
//!   (`CommunityStore::word`). Every device has a chain, and a chain has at
//!   most one **boundary pair** for `y`: consecutive statements `B` then
//!   `A`, `B` not covering `y`, `A` covering it; when `A` starts its chain
//!   and names nothing, `B` is "nothing". `B` covers the entry →
//!   **before**; neither covers it → **after**; `A` covers both → a **tie**;
//!   a missing head → **undecided**. Of what the devices say, one "after"
//!   stands against everything else, then "undecided", then "before", then
//!   a tie. A tie, or no pair at all: try the next sequencer. Ties all the
//!   way down count as after; no pair at all is undecided. A statement that
//!   doesn't list a log covers nothing in it, so "after" is decided as soon
//!   as a pair without the entry exists, even before the entry arrives
//!   anywhere.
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
//! statement is admitted only if its signature verifies and its signer is
//! a sequencer, now or at the statement's own membership heads.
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

use std::collections::{BTreeMap, BTreeSet};

use pooch_crypto::PublicKey;
use pooch_wire::dag::{BitSet, CausalGraph};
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
/// Rollback checks waiting for entries, per chain.
const MAX_CHECKS: usize = 256;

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
pub(crate) enum Word {
    /// Nothing: the next one is asked.
    Nothing,
    /// It had both at once: the next one is asked too.
    Tie,
    /// This, and nobody else is asked.
    Is(Side),
}

/// A chain's boundary for one cut-off.
pub(crate) enum Boundary<'a> {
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

/// The statements a store keeps (see the module docs).
#[derive(Clone, Debug, Default)]
pub(crate) struct Book {
    /// Every statement held, by ID.
    held: BTreeMap<Hash, HeadsStatement>,
    /// Per chain: `seq` → IDs (two IDs at one `seq` is a fork).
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
    /// Rollback checks of each chain, as (earlier, later), and the entry
    /// that each waits for. `None`: it hasn't been looked at.
    checks: BTreeMap<Chain, BTreeMap<(Hash, Hash), Option<EntryId>>>,
    /// Statements of which it isn't known yet whether their heads are heads:
    /// the entry each waits for, the statement, and how far it was looked
    /// through (log, head).
    unsure: BTreeSet<(EntryId, Hash, usize, usize)>,
    /// Signers that have stated more than is kept, and how many membership
    /// entries there were when it was last decided what stays.
    cut: BTreeMap<IdentityId, usize>,
    /// Which statements stand ([`CommunityStore::stands`]), with so many
    /// membership entries.
    stands: (usize, BTreeMap<Hash, bool>),
    /// Changes to the durable set, when journaling.
    journal: Option<Vec<StatementChange>>,
    /// How many statements were taken in (see [`CommunityStore::standing`]).
    pub(crate) changes: u64,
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
    pub(crate) fn open_chains(&self, signer: &IdentityId) -> Vec<Chain> {
        let all = self.chains.range(of_signer(signer)).map(|(c, _)| *c);
        all.filter(|c| !self.forks.contains_key(c)).collect()
    }

    /// The [`length`] of all that `signer` has pinned.
    fn listed_by(&self, signer: &IdentityId) -> usize {
        let open = self.open_chains(signer).into_iter();
        open.filter_map(|c| self.listed.get(&c)).sum()
    }

    /// Records a fork (the first one found per chain) and pins its
    /// evidence. The rest of the chain counts for nothing from now on, so it
    /// goes.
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
        let evidence = [earlier, later];
        let seqs = self.chains.remove(&chain).unwrap_or_default();
        for (seq, mut ids) in seqs {
            ids.retain(|id| {
                let stays = evidence.contains(id);
                if !stays {
                    self.held.remove(id);
                    self.pinned.remove(id);
                }
                stays
            });
            if !ids.is_empty() {
                self.chains.entry(chain).or_default().insert(seq, ids);
            }
        }
        self.pinned.extend(evidence);
        self.listed.remove(&chain);
        self.loose.remove(&chain);
        self.checks.remove(&chain);
    }

    /// Adds a statement that already passed the admission checks. Returns
    /// false if it was already held, or its chain is known to be forked.
    /// [`Book::trim`] comes after that.
    fn insert(&mut self, mut s: HeadsStatement, community: &Hash) -> bool {
        let id = s.id();
        let chain = s.chain();
        if self.held.contains_key(&id) || self.forks.contains_key(&chain) {
            return false;
        }
        let seq = s.seq;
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
        let checks = self.checks.entry(chain).or_default();
        for e in below.into_iter().flatten() {
            if let Some(before) = self.held.get(&e) {
                s.share_with(before);
            }
            checks.insert((e, id), None);
        }
        for l in above.into_iter().flatten() {
            checks.insert((id, l), None);
        }
        while checks.len() > MAX_CHECKS {
            checks.pop_first();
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
            && let Some(b) = self.held.get(&p)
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

/// True if `node` is one of `heads` or in their causal past in `graph`.
/// `None` if a head is not stored anywhere (it could be a descendant).
fn covers_in(
    store: &CommunityStore,
    graph: Option<&CausalGraph>,
    heads: &[EntryId],
    node: usize,
) -> Option<bool> {
    let mut unknown = false;
    for h in heads {
        match graph.and_then(|g| g.idx(h).map(|i| (g, i))) {
            Some((g, i)) => {
                if i == node || g.past(i).contains(node) {
                    return Some(true);
                }
            }
            // A head stored in another log is not one of this log's: a
            // malformed statement, ignored. One not stored is unknown.
            None => unknown |= !store.contains(h),
        }
    }
    if unknown { None } else { Some(false) }
}

impl CommunityStore {
    /// Does statement `s` cover the entry at `node` of `log`? `None` if a
    /// head it lists for that log is not stored here yet.
    pub(crate) fn covers(&self, s: &HeadsStatement, log: &LogId, node: usize) -> Option<bool> {
        covers_in(self, self.graph_of(log), s.heads_of(log), node)
    }

    /// Is the signer of `s` a sequencer at the membership heads that `s`
    /// lists, by what is known today? Whoever holds the same entries says
    /// the same, whenever they got `s`.
    fn stands(&self, s: &HeadsStatement) -> bool {
        let heads = s.heads_of(&self.community());
        self.membership().sequencer_at(&s.signer, &s.device, heads)
    }

    /// [`CommunityStore::stands`] of every statement held, worked out once
    /// for each membership entry that arrives.
    fn standing_statements(&mut self) -> BTreeSet<Hash> {
        let entries = self.membership().graph().len();
        let (at, mut known) = std::mem::take(&mut self.book_mut().stands);
        if at != entries {
            known.clear();
        }
        let held = &self.book().held;
        known.retain(|id, _| held.contains_key(id));
        for (id, s) in held {
            known.entry(*id).or_insert_with(|| self.stands(s));
        }
        let standing = known.iter().filter(|(_, stands)| **stands);
        let standing = standing.map(|(id, _)| *id).collect();
        self.book_mut().stands = (entries, known);
        standing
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
        let view = self.membership();
        let now = view.sequencer_at(&s.signer, &s.device, &view.heads());
        if !now && !self.stands(&s) {
            return StatementAdded::NotSequencer;
        }
        let id = s.id();
        if !self.admit(s, &mut BTreeMap::new()) {
            return StatementAdded::Known;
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

    /// Whether `s` lists more logs that aren't here than an honest signer's
    /// would. It isn't kept then, and neither may a caller. Everybody can
    /// make up logs, and with each statement on top of a long one everybody
    /// would hold another long list.
    pub fn lists_too_much(&self, s: &HeadsStatement) -> bool {
        let community = self.community();
        let known = |l: &LogId| *l == community || self.content_log(l).is_some();
        let unknown = s.logs.iter().filter(|l| !known(&l.log)).count();
        unknown > UNKNOWN_LOGS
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
    /// out: sync fetches it again if it still matters.
    pub fn restore_statements(&mut self, mut kept: Vec<StatementDelta>) {
        // A statement builds on an earlier one of its chain.
        kept.sort_by_key(StatementDelta::seq);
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
                self.admit(s, &mut room);
            }
        }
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
        let book = self.book_mut();
        book.trim(&chain);
        book.changes += 1;
        if book.unsure.len() > 1_000 + 2 * book.held.len() {
            let held = &book.held;
            book.unsure.retain(|(_, id, ..)| held.contains_key(id));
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
        let standing = self.standing_statements();
        let stays = self.choose(signer, most, &standing);
        let book = self.book_mut();
        book.cut.insert(*signer, entries);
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

    /// Of all statements held of `signer`, those to keep, no longer than
    /// `most` together. All that can be a boundary, but for these steps, in
    /// this order, until it fits:
    ///
    /// 1. those that name membership entries which nobody here has, or that
    ///    don't stand ([`CommunityStore::stands`]);
    /// 2. those in which no cut-off was stated: nothing ever asks for them.
    ///    Of both the last of the longest chain first, so that one device
    ///    uses up nothing that another needs;
    /// 3. those of a cut-off, the last first of whoever signed the most.
    ///    So nobody can push out somebody else's by making many.
    ///
    /// Whoever holds the same statements and entries keeps the same.
    fn choose(
        &self,
        signer: &IdentityId,
        most: usize,
        standing: &BTreeSet<Hash>,
    ) -> BTreeSet<Hash> {
        struct Step {
            chain: usize,
            pair: Vec<Hash>,
            /// Who signed the cut-offs that it states first.
            by: BTreeSet<IdentityId>,
        }
        let (view, book, community) = (self.membership(), self.book(), self.community());
        let cut_offs = view.all_cut_offs();
        let mut steps: Vec<Step> = Vec::new();
        // By chain: steps to let go of first, and second.
        let mut plain: [BTreeMap<usize, Vec<usize>>; 2] = Default::default();
        let mut of: BTreeMap<IdentityId, BTreeSet<(u64, usize)>> = BTreeMap::new();
        for (c, chain) in book.open_chains(signer).iter().enumerate() {
            let mut open = cut_offs.clone();
            let ids = book.chains.get(chain).into_iter().flatten();
            for s in ids.filter_map(|(_, ids)| book.held.get(ids.first()?)) {
                let heads = s.heads_of(&community);
                let mut pair = vec![s.id()];
                let before = s.prev.and_then(|p| book.held.get(&p));
                let before = before.filter(|b| is_step(b, s, &community));
                if let Some(b) = before {
                    pair.push(b.id());
                } else if s.seq != 1 {
                    continue;
                }
                let stands = pair.iter().all(|id| standing.contains(id));
                let mut by = BTreeSet::new();
                if stands {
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
                }
                let n = steps.len();
                if by.is_empty() {
                    let known = stands && heads.iter().all(|h| self.contains(h));
                    plain[usize::from(known)].entry(c).or_default().push(n);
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
        for mut last in plain {
            while long.values().sum::<usize>() > most {
                let left = last.iter().filter(|(_, steps)| !steps.is_empty());
                let longest = left.max_by_key(|(c, _)| long.get(c)).map(|(c, _)| *c);
                let step = longest.and_then(|c| last.get_mut(&c)?.pop());
                let Some(s) = step.and_then(|n| steps.get(n)) else {
                    break;
                };
                let_go(s, &mut long);
            }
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
        let waiting = (*id, Hash::ZERO, 0, 0)..=(*id, Hash([0xff; 32]), usize::MAX, usize::MAX);
        let waiting: Vec<_> = self.book().unsure.range(waiting).copied().collect();
        for w in waiting {
            self.book_mut().unsure.remove(&w);
            self.look_at_heads(w.1, w.2, w.3);
        }
        self.run_statement_checks(Some(id));
        if self.book().forks.len() != before {
            self.book_mut().settle();
        }
    }

    /// Runs the rollback checks that nobody has looked at yet, and those
    /// that were waiting for `arrived`.
    fn run_statement_checks(&mut self, arrived: Option<&EntryId>) {
        let all = self.book().checks.iter();
        let all = all.flat_map(|(chain, c)| c.iter().map(move |(pair, on)| (*chain, *pair, on)));
        let due = all.filter(|(_, _, on)| on.is_none() || on.as_ref() == arrived);
        let due: Vec<(Chain, (Hash, Hash))> = due.map(|(c, pair, _)| (c, pair)).collect();
        for (chain, (a, b)) in due {
            let book = self.book();
            let (Some(earlier), Some(later)) = (book.held.get(&a), book.held.get(&b)) else {
                if let Some(c) = self.book_mut().checks.get_mut(&chain) {
                    c.remove(&(a, b));
                }
                continue;
            };
            let found = self.rollback(earlier, later);
            let book = self.book_mut();
            let Some(checks) = book.checks.get_mut(&chain) else {
                continue;
            };
            match found {
                Err(missing) => {
                    checks.insert((a, b), Some(missing));
                }
                Ok(None) => {
                    checks.remove(&(a, b));
                }
                Ok(Some((log, head))) => {
                    book.fork(chain, a, b, StatementForkKind::Rollback { log, head });
                }
            }
        }
    }

    /// Does `later` drop a head that `earlier` listed? Which one, if so. If
    /// that can't be told yet, an entry that is missing here for it: asking
    /// again is no use before that one arrives.
    pub fn rollback(
        &self,
        earlier: &HeadsStatement,
        later: &HeadsStatement,
    ) -> Result<Option<(LogId, EntryId)>, EntryId> {
        // Most logs still have the heads they had.
        let mut moved = Vec::new();
        for l in &earlier.logs {
            let now = later.heads_of(&l.log);
            if l.heads.iter().any(|h| now.binary_search(h).is_err()) {
                moved.push((l, now));
            }
        }
        let mut needed = moved.iter().flat_map(|(_, now)| now.iter());
        if let Some(missing) = needed.find(|h| !self.contains(h)) {
            return Err(*missing);
        }
        for (l, now) in moved {
            // Every head of `later` is here, so one that isn't is not in
            // their past either. The past is worked out once for the log:
            // both lists can be long.
            let graph = self.graph_of(&l.log);
            let past = graph.map(|g| (g, g.closure_of_ids(now)));
            let in_past = |h: &EntryId| {
                past.as_ref()
                    .is_some_and(|(g, past)| g.idx(h).is_some_and(|n| past.contains(n)))
            };
            let kept = |h: &EntryId| now.binary_search(h).is_ok() || in_past(h);
            if let Some(h) = l.heads.iter().find(|h| !kept(h)) {
                return Ok(Some((l.log, *h)));
            }
        }
        Ok(None)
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
            let Some(b) = book.held.get(&p) else {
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

    /// What `signer` says about the membership entry at node `y` and
    /// something else, all its devices together. `at_y` is the past of `y`,
    /// with `y`. `asked` is what one pair (`B`, `A`) that is the boundary of
    /// `y` says.
    ///
    /// - A signer of whom two statements contradict each other says nothing,
    ///   unless the device that signed them had been taken away before `y`.
    /// - One "after" of any device is the answer, whatever the others say.
    ///   So nothing that it states later makes a "before" of it.
    pub(crate) fn word<'a>(
        &'a self,
        signer: &IdentityId,
        y: usize,
        at_y: &BitSet,
        asked: impl Fn(Option<&'a HeadsStatement>, &'a HeadsStatement) -> Word,
    ) -> Word {
        let (view, book) = (self.membership(), self.book());
        let (graph, ids) = (view.graph(), view.identities());
        let community = self.community();
        let mut forked = book.forks.range(of_signer(signer)).map(|(c, _)| c);
        if forked.any(|c| !ids.device_gone(signer, &c.1, at_y)) {
            return Word::Nothing;
        }
        let mut out = Word::Nothing;
        for chain in book.open_chains(signer) {
            let said = match self.boundary(&chain, y) {
                Boundary::None => continue,
                Boundary::Unknown => Word::Is(Side::Undecided),
                Boundary::Pair(b, a) => {
                    let signed_at = graph.closure_of_ids(a.heads_of(&community));
                    if !ids.device_valid_in(signer, &chain.1, &signed_at) {
                        continue;
                    }
                    asked(b, a)
                }
            };
            out = match (out, said) {
                (_, Word::Is(Side::After)) => return said,
                (Word::Is(Side::Undecided), _) | (_, Word::Nothing) => out,
                (_, Word::Is(Side::Undecided)) => said,
                (Word::Is(Side::Before), _) => out,
                _ => said,
            };
        }
        out
    }

    /// Was the entry at `node` of `log` seen before or after the
    /// membership entry at node `y`? See the module docs.
    pub(crate) fn side(&self, y: usize, log: &LogId, node: usize) -> Side {
        let view = self.membership();
        let graph = view.graph();
        let mut at_y = graph.past(y).clone();
        at_y.insert(y);
        let order = pooch_auth::sequencers(view, &view.state_in(&at_y));
        let asked = |b: Option<&HeadsStatement>, a: &HeadsStatement| {
            let before = match b {
                Some(b) => self.covers(b, log, node),
                None => Some(false),
            };
            match (before, self.covers(a, log, node)) {
                (Some(true), _) => Word::Is(Side::Before),
                (Some(false), Some(false)) => Word::Is(Side::After),
                (Some(false), Some(true)) => Word::Tie,
                (None, _) | (Some(false), None) => Word::Is(Side::Undecided),
            }
        };
        let mut tie = false;
        for signer in order {
            match self.word(&signer, y, &at_y, asked) {
                Word::Nothing => {}
                Word::Tie => tie = true,
                Word::Is(side) => return side,
            }
        }
        if tie { Side::After } else { Side::Undecided }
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
    /// - Only those whose signer was a sequencer when it signed them, by the
    ///   membership heads that they list. Anything else was taken because its
    ///   signer was one at the time, and whoever comes later doesn't take it.
    /// - Of the pairs only those of which that is so for both.
    /// - Not those of forked chains: two replicas may hold different evidence
    ///   that a chain is forked, and neither takes more of it.
    pub fn open_statement_ids(&mut self) -> Vec<Hash> {
        let standing = self.standing_statements();
        let (book, community) = (self.book(), self.community());
        let mut ids = BTreeSet::new();
        for (chain, seqs) in &book.chains {
            if book.forks.contains_key(chain) {
                continue;
            }
            let all = seqs.values().flatten().filter(|id| standing.contains(id));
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
                let before = book.held.get(&p).filter(|b| {
                    let kept = standing.contains(&p) && book.pinned.contains(&p);
                    kept && is_step(b, s, &community)
                });
                if before.is_some() {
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
        book.chains
            .iter()
            .filter(|(chain, _)| chain.1 == *device)
            .filter_map(|(_, seqs)| seqs.iter().next_back())
            .flat_map(|(_, ids)| ids.iter())
            .filter_map(|id| book.held.get(id))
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

    /// What the statement after `last` names as its `step`: `last` if that
    /// one was the first to cover some cut-off, or else what `last` names.
    /// All of those are let go of after everything else, so the line of them
    /// doesn't break.
    pub fn step_after(&self, last: &HeadsStatement) -> Option<Hash> {
        let community = self.community();
        let heads = last.heads_of(&community);
        let before = last.prev.and_then(|p| self.statement(&p));
        let before = before.map_or(&[][..], |b| b.heads_of(&community));
        // If `prev` isn't kept, nothing had changed since.
        if last.prev.is_some() && (before.is_empty() || before == heads) {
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
