//! The in-memory entry store for one community.
//!
//! Receiving an entry runs validation (§5.3) in two layers:
//!
//! - **Structural, on insert** ([`CommunityStore::insert`]): step 1
//!   (canonical encoding, signature, algorithm IDs), step 2 (parents,
//!   `auth_heads` and the log's creating entry are present; otherwise
//!   [`InsertError::MissingDependencies`] lists what to fetch), and step 5
//!   (equivocation is detected and reported with a proof). These checks
//!   never change their answer, so failing entries are not stored.
//! - **Semantic, on demand** ([`CommunityStore::status`]): step 3 (device
//!   valid at the cited heads) and step 4 (permission at `auth_heads`, as
//!   resolved by `pooch-auth`). These answers *can* change as more entries
//!   arrive, so entries that pass step 1–2 are always stored and their
//!   status is recomputed from the current set. That is what makes every
//!   replica converge on the same answer.
//!
//! [`CommunityStore::receive`] does both and returns the current status.
//!
//! The membership view is worked out when somebody asks for it after new
//! membership entries came in (incremental resolution is later work).
//!
//! ## Sealed content (spike 4)
//!
//! A content entry may carry a sealed body (see
//! [`pooch_wire::envelope`]). The store can't read it, so its status is
//! decided from the readable header alone: device, membership and channel
//! access at `auth_heads`, and the thread it is in. The rules that need the
//! body (an edit is by the message's author, a delete is by the author or
//! a mod, a reaction or thread points at a message in its past, a task
//! assignee is a member) run when the log is folded for display with the
//! keys at hand ([`CommunityStore::channel_view_with`]). Every key holder
//! applies them to the same entries in the same order, so they agree.
//!
//! [`CommunityStore::require_sealed`] makes the store refuse plaintext
//! content entries; Pooch apps set it, the spike 1–2 tests don't.
//!
//! The **key log** (spike 4) holds MLS key packages, Commits, the
//! sequencer's order and history grants. Its entries cite membership heads
//! in `auth_heads` like content entries, and are checked with
//! [`pooch_auth::MembershipView::check_key_entry`].

use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, MutexGuard, OnceLock, PoisonError};

use pooch_auth::{ContentReason, ContentVerdict, MembershipView, Verdict};
use pooch_crypto::{AeadAlg, PublicKey};
use pooch_wire::body::{Body, Role};
use pooch_wire::dag::LogGraph;
use pooch_wire::envelope::{Sealed, key_log_id};
use pooch_wire::{CommunityId, EntryId, Hash, IdentityId, Kind, LogClass, LogId, SignedEntry};

use crate::anchor::{Book, Side};
use crate::equivocation::EquivocationProof;
use crate::error::{EntryStatus, InsertError, Invalid, LogRef, LogStatus};

/// The most heads of one log that a new entry cites. Content cites two
/// logs, and both together have to stay within [`pooch_wire::MAX_CITED`].
pub const CITED: usize = 100;
const _: () = assert!(2 * CITED <= pooch_wire::MAX_CITED);

/// One channel or thread log.
#[derive(Clone, Debug)]
pub(crate) struct ContentLog {
    pub(crate) log: LogRef,
    pub(crate) graph: LogGraph,
    /// Entries aligned with graph indices.
    pub(crate) entries: Vec<SignedEntry>,
}

/// The result of storing an entry.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Inserted {
    /// The entry ID.
    pub id: EntryId,
    /// The log it went into.
    pub log: LogRef,
    /// False if the entry was already stored.
    pub new: bool,
    /// Set if this entry reuses another entry's `(device, seq)`.
    pub equivocation: Option<EquivocationProof>,
}

/// The result of [`CommunityStore::receive`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Receipt {
    /// What was stored.
    pub inserted: Inserted,
    /// The entry's status given everything known now.
    pub status: EntryStatus,
}

/// All logs of one community.
#[derive(Clone, Debug)]
pub struct CommunityStore {
    community: CommunityId,
    /// Membership entries in arrival order (always topological).
    membership: Vec<SignedEntry>,
    /// Who may do what, worked out from `membership` when somebody asks
    /// ([`CommunityStore::membership`]).
    view: OnceLock<MembershipView>,
    /// The last one, from before the newest entries.
    earlier: Earlier,
    pub(crate) content: BTreeMap<LogId, ContentLog>,
    /// Which log each entry is in.
    location: HashMap<EntryId, LogRef>,
    /// `channel_create` entries seen (valid or not): IDs of channel logs.
    channels: HashSet<EntryId>,
    /// `thread_open` entries seen: thread log ID → channel log ID.
    threads: HashMap<EntryId, LogId>,
    seq_index: HashMap<(PublicKey, u64), EntryId>,
    /// The highest `seq` each device used.
    max_seq: HashMap<PublicKey, u64>,
    equivocations: Vec<EquivocationProof>,
    /// The key log's ID.
    keys: LogId,
    /// Refuse plaintext content entries.
    require_sealed: bool,
    /// Spike 8: heads statements kept for anchoring.
    book: Book,
    /// What [`CommunityStore::look_back`] found out.
    old_answers: OldAnswers,
    which: Which,
    /// What people have started and left (boxed: a store is moved about).
    pub(crate) tally: Box<crate::room::Tally>,
}

/// Whose entry (author, device and what it cites, hashed), in which log, and
/// whether it is a key package.
type OldQuestion = (Hash, LogId, bool);

/// Most answers remembered. Each cost somebody a good many points.
const MAX_OLD_ANSWERS: usize = 10_000;

#[derive(Default)]
struct OldAnswers(Mutex<HashMap<OldQuestion, Option<ContentReason>>>);

impl OldAnswers {
    fn table(&self) -> MutexGuard<'_, HashMap<OldQuestion, Option<ContentReason>>> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

impl Clone for OldAnswers {
    fn clone(&self) -> Self {
        OldAnswers::default()
    }
}

impl std::fmt::Debug for OldAnswers {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("OldAnswers")
    }
}

/// Which store this is, in this process: a copy may go on with other entries
/// than the one it was made from, so it is another.
#[derive(Debug)]
struct Which(u64);

impl Which {
    fn next() -> Which {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        Which(NEXT.fetch_add(1, Ordering::Relaxed))
    }
}

impl Clone for Which {
    fn clone(&self) -> Self {
        Which::next()
    }
}

/// A membership view that is out of date, to go on from.
#[derive(Default)]
struct Earlier(Mutex<Option<Box<MembershipView>>>);

impl Clone for Earlier {
    fn clone(&self) -> Self {
        Earlier::default()
    }
}

impl std::fmt::Debug for Earlier {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Earlier")
    }
}

/// How an entry's body is protected.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Protection {
    Plain,
    Sealed,
}

fn is_genesis(e: &SignedEntry) -> bool {
    let f = e.entry();
    f.kind == Kind::COMMUNITY_GENESIS
        && f.community.is_zero()
        && f.log.is_zero()
        && f.author.is_zero()
        && f.parents.is_empty()
        && f.auth_heads.is_empty()
}

impl CommunityStore {
    /// Starts a store from the encoded community genesis.
    pub fn new(genesis: &[u8]) -> Result<CommunityStore, InsertError> {
        let g = SignedEntry::decode(genesis)?;
        if protection(&g)? != Protection::Plain {
            return Err(InsertError::UnsupportedEncryption);
        }
        if !is_genesis(&g) {
            return Err(InsertError::NotGenesis);
        }
        let view = MembershipView::build(vec![g.clone()]).map_err(|_| InsertError::NotGenesis)?;
        let community = g.id();
        let mut store = CommunityStore {
            community,
            membership: vec![g.clone()],
            view: OnceLock::from(view),
            earlier: Earlier::default(),
            content: BTreeMap::new(),
            location: HashMap::new(),
            channels: HashSet::new(),
            threads: HashMap::new(),
            seq_index: HashMap::new(),
            max_seq: HashMap::new(),
            equivocations: Vec::new(),
            keys: key_log_id(&community),
            require_sealed: false,
            book: Book::default(),
            old_answers: OldAnswers::default(),
            which: Which::next(),
            tally: Default::default(),
        };
        store.index_seq(&g);
        store.location.insert(community, LogRef::Membership);
        Ok(store)
    }

    /// The community ID.
    pub fn community(&self) -> CommunityId {
        self.community
    }

    /// The key log's ID.
    pub fn key_log(&self) -> LogId {
        self.keys
    }

    /// From now on, refuse content entries whose body is not sealed. Set it
    /// before inserting anything but the genesis.
    pub fn require_sealed(&mut self) {
        self.require_sealed = true;
    }

    /// True if plaintext content entries are refused.
    pub fn requires_sealed(&self) -> bool {
        self.require_sealed
    }

    /// Key-log entries in display order.
    pub fn key_entries(&self) -> Vec<&SignedEntry> {
        let Some(order) = self.display_order(&self.keys) else {
            return Vec::new();
        };
        order.iter().filter_map(|id| self.get(id)).collect()
    }

    /// The channel (or DM) a content log belongs to: itself, or a thread's
    /// parent channel.
    pub fn channel_of(&self, log: &LogId) -> Option<LogId> {
        if self.channels.contains(log) {
            Some(*log)
        } else {
            self.threads.get(log).copied()
        }
    }

    /// Whether a deletion by `by`, citing `auth_heads`, may delete a message
    /// `of` someone in `log`. The one rule every layer uses (the entry
    /// store, the reader's view, the file index and sending):
    ///
    /// - anyone may delete their own message;
    /// - a moderator or above may delete anyone's in a **channel** or its
    ///   threads;
    /// - in a **DM** nobody may delete anyone else's, whatever their role
    ///   (spike 10).
    pub fn may_delete(
        &self,
        log: &LogId,
        by: &IdentityId,
        auth_heads: &[EntryId],
        of: &IdentityId,
    ) -> bool {
        if by == of {
            return true;
        }
        self.is_channel(log)
            && self.membership().state_shared(auth_heads).role(by) >= Some(Role::Mod)
    }

    /// True if `log` is a channel or a thread in one; false for a DM, a
    /// thread in a DM, and anything unknown.
    pub fn is_channel(&self, log: &LogId) -> bool {
        self.channel_of(log)
            .and_then(|c| self.get(&c))
            .is_some_and(|e| e.entry().kind == Kind::CHANNEL_CREATE)
    }

    /// The resolved membership log. Worked out again when somebody asks
    /// after new entries came in, not with each of them: a thousand at once,
    /// as on starting or joining, would otherwise take a thousand times as
    /// long. It depends on nothing but the entries, so when it is asked for
    /// changes nothing. What can't have changed is taken from the last one.
    pub fn membership(&self) -> &MembershipView {
        self.view.get_or_init(|| {
            let earlier = &mut *self
                .earlier
                .0
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            let view = match earlier.take() {
                Some(v) => {
                    let new = self.membership.iter().skip(v.entries().len());
                    v.with(new.cloned())
                }
                None => MembershipView::build(self.membership.clone()),
            };
            view.unwrap_or_else(|e| {
                // `check_membership_refs` looked at all that could be wrong.
                unreachable!("a stored membership log: {e}")
            })
        })
    }

    /// A stored entry.
    pub fn get(&self, id: &EntryId) -> Option<&SignedEntry> {
        match self.location.get(id)? {
            LogRef::Membership => {
                let view = self.membership();
                view.graph().idx(id).map(|i| &view.entries()[i])
            }
            LogRef::Channel(l) | LogRef::Thread { thread: l, .. } | LogRef::Keys(l) => {
                let log = self.content.get(l)?;
                log.graph.idx(id).map(|i| &log.entries[i])
            }
        }
    }

    /// True if the entry is stored.
    pub fn contains(&self, id: &EntryId) -> bool {
        self.location.contains_key(id)
    }

    /// Number of stored entries across all logs.
    pub fn len(&self) -> usize {
        self.location.len()
    }

    /// Always false: a store always holds its genesis. Present for API
    /// symmetry with [`CommunityStore::len`].
    pub fn is_empty(&self) -> bool {
        self.location.is_empty()
    }

    /// Equivocation proofs found so far.
    pub fn equivocations(&self) -> &[EquivocationProof] {
        &self.equivocations
    }

    /// Content log IDs, sorted.
    pub fn content_logs(&self) -> Vec<LogRef> {
        self.content.values().map(|l| l.log).collect()
    }

    /// Whether this build can process the community's logs: not once its
    /// owner has raised the level above what the build understands. A kind
    /// it doesn't know changes nothing by itself, whoever signed it (issue
    /// 39; the reasons are at [`pooch_wire::Kind`]).
    pub fn log_status(&self) -> LogStatus {
        match self.membership().level() {
            l if l > pooch_wire::LEVEL => LogStatus::NeedsUpdate(l),
            _ => LogStatus::Ok,
        }
    }

    /// What a new entry of `device` in `log` cites there: its heads. If
    /// somebody scattered so many that they don't fit, the [`CITED`] that
    /// came in last, but always the device's own, so that what it writes
    /// forms a line (the server takes only a few loose ends of a device),
    /// and whatever has `target` in its past, which an entry about another
    /// one must have.
    ///
    /// For content and key logs, where it only says what came before. What
    /// an entry cites of the **membership** log also says what its author
    /// knew, so there none may be left out: an app waits until the server
    /// has tied them together ([`CommunityStore::too_scattered`]).
    pub fn cite(&self, log: &LogId, device: &PublicKey, target: Option<&EntryId>) -> Vec<EntryId> {
        let mut heads = self.heads(log);
        let Some(graph) = self.graph_of(log).filter(|_| heads.len() > CITED) else {
            return heads;
        };
        let target = target.and_then(|t| graph.idx(t));
        let place = |h: &EntryId| graph.idx(h).unwrap_or(0);
        let leads_there =
            |h: &EntryId| target.is_some_and(|t| place(h) == t || graph.before(t, place(h)));
        let own = |h: &EntryId| self.get(h).is_some_and(|e| e.entry().device == *device);
        heads.sort_by_key(|h| (!own(h), std::cmp::Reverse(place(h))));
        if let Some(i) = heads.iter().position(leads_there) {
            let first = heads.remove(i);
            heads.insert(0, first);
        }
        heads.truncate(CITED);
        heads.sort();
        heads
    }

    /// Whether the membership log has more heads than an entry can cite
    /// beside others. Nothing is signed then: the server ties them together
    /// within a moment.
    pub fn too_scattered(&self) -> bool {
        self.membership().heads().len() > CITED
    }

    /// Heads of a log, sorted.
    pub fn heads(&self, log: &LogId) -> Vec<EntryId> {
        if *log == self.community {
            self.membership().heads()
        } else {
            self.content
                .get(log)
                .map(|l| l.graph.heads())
                .unwrap_or_default()
        }
    }

    /// Stores an entry after the structural checks (steps 1, 2 and 5).
    pub fn insert(&mut self, bytes: &[u8]) -> Result<Inserted, InsertError> {
        let e = SignedEntry::decode(bytes)?;
        self.insert_signed(e)
    }

    /// Like [`CommunityStore::insert`] for an already decoded entry.
    pub fn insert_signed(&mut self, e: SignedEntry) -> Result<Inserted, InsertError> {
        // A duplicate (including the genesis) is always fine.
        if let Some(log) = self.location.get(&e.id()) {
            return Ok(Inserted {
                id: e.id(),
                log: *log,
                new: false,
                equivocation: None,
            });
        }
        let prot = protection(&e)?;
        let fields = e.entry();
        if fields.community != self.community {
            return Err(InsertError::WrongCommunity);
        }
        if fields.kind == Kind::COMMUNITY_GENESIS {
            return Err(InsertError::GenesisNotAllowed);
        }
        let class = fields.kind.info().map(|i| i.log);
        let log = if fields.log == self.community {
            if matches!(class, Some(LogClass::Content | LogClass::Key)) {
                return Err(InsertError::WrongLogForKind(fields.kind));
            }
            if prot != Protection::Plain {
                return Err(InsertError::UnsupportedEncryption);
            }
            self.check_membership_refs(&e)?;
            LogRef::Membership
        } else if fields.log == self.keys {
            if matches!(class, Some(LogClass::Content | LogClass::Membership)) {
                return Err(InsertError::WrongLogForKind(fields.kind));
            }
            if prot != Protection::Plain {
                return Err(InsertError::UnsupportedEncryption);
            }
            self.check_key_refs(&e)?
        } else {
            if matches!(class, Some(LogClass::Membership | LogClass::Key)) {
                return Err(InsertError::WrongLogForKind(fields.kind));
            }
            if self.require_sealed && prot != Protection::Sealed {
                return Err(InsertError::UnsupportedEncryption);
            }
            self.check_content_refs(&e)?
        };

        // All checks passed. Prepare the new state first, so that nothing
        // changes if a step fails, then commit.
        let id = e.id();
        let kind = fields.kind;
        match log {
            LogRef::Membership => {
                self.membership.push(e.clone());
                if let Some(view) = self.view.take() {
                    self.earlier = Earlier(Mutex::new(Some(Box::new(view))));
                }
                if kind == Kind::CHANNEL_CREATE || kind == Kind::DM_OPEN {
                    self.channels.insert(id);
                }
            }
            LogRef::Channel(l) | LogRef::Thread { thread: l, .. } | LogRef::Keys(l) => {
                let is_channel = matches!(log, LogRef::Keys(_)) || self.was_created_as_one(&l);
                let content = self.content.entry(l).or_insert_with(|| ContentLog {
                    log,
                    graph: LogGraph::new(),
                    entries: Vec::new(),
                });
                let ends = content.graph.heads();
                content
                    .graph
                    .insert(id, &e.entry().parents)
                    .map_err(|m| InsertError::MissingDependencies(m.0))?;
                content.entries.push(e.clone());
                self.tally.add(content, &ends, &e, is_channel);
                if kind == Kind::THREAD_OPEN && !matches!(log, LogRef::Keys(_)) {
                    self.threads.insert(id, l);
                }
            }
        }
        self.location.insert(id, log);
        // Spike 8: a rollback check may have been waiting for this entry.
        self.entry_arrived(&id);
        let equivocation = self.index_seq(&e);
        Ok(Inserted {
            id,
            log,
            new: true,
            equivocation,
        })
    }

    /// Inserts and returns the entry's current status (steps 1–5).
    pub fn receive(&mut self, bytes: &[u8]) -> Result<Receipt, InsertError> {
        let inserted = self.insert(bytes)?;
        let status = self
            .status(&inserted.id)
            .unwrap_or(EntryStatus::Invalid(Invalid::BadBody));
        Ok(Receipt { inserted, status })
    }

    fn check_key_refs(&self, e: &SignedEntry) -> Result<LogRef, InsertError> {
        let f = e.entry();
        if f.auth_heads.is_empty() {
            return Err(InsertError::MissingAuthHeads);
        }
        let mut missing = Vec::new();
        for h in &f.auth_heads {
            match self.location.get(h) {
                Some(LogRef::Membership) => {}
                Some(_) => return Err(InsertError::ParentInOtherLog(*h)),
                None => missing.push(*h),
            }
        }
        for p in &f.parents {
            match self.location.get(p) {
                Some(LogRef::Keys(_)) => {}
                Some(_) => return Err(InsertError::ParentInOtherLog(*p)),
                None => missing.push(*p),
            }
        }
        if missing.is_empty() {
            Ok(LogRef::Keys(self.keys))
        } else {
            missing.sort();
            missing.dedup();
            Err(InsertError::MissingDependencies(missing))
        }
    }

    fn check_membership_refs(&self, e: &SignedEntry) -> Result<(), InsertError> {
        let f = e.entry();
        if !f.auth_heads.is_empty() {
            return Err(InsertError::UnexpectedAuthHeads);
        }
        if f.parents.is_empty() {
            return Err(InsertError::NoParents);
        }
        let mut missing = Vec::new();
        for p in &f.parents {
            match self.location.get(p) {
                Some(LogRef::Membership) => {}
                Some(_) => return Err(InsertError::ParentInOtherLog(*p)),
                None => missing.push(*p),
            }
        }
        if missing.is_empty() {
            Ok(())
        } else {
            Err(InsertError::MissingDependencies(missing))
        }
    }

    /// Whether this build knows the kind of the entry `id`, which an entry
    /// names as its log. `None` if it isn't here.
    fn kind_of_log(&self, id: &EntryId) -> Option<bool> {
        self.location.get(id)?;
        Some(self.get(id).is_none_or(|e| e.entry().kind.is_known()))
    }

    fn check_content_refs(&self, e: &SignedEntry) -> Result<LogRef, InsertError> {
        let f = e.entry();
        let log = if self.channels.contains(&f.log) {
            LogRef::Channel(f.log)
        } else if let Some(channel) = self.threads.get(&f.log) {
            LogRef::Thread {
                thread: f.log,
                channel: *channel,
            }
        } else if let Some(known) = self.kind_of_log(&f.log) {
            // Something else, for good: nothing to wait for. (Or a later
            // version's kind of log, which this one can't know.)
            return Err(if known {
                InsertError::NotALog(f.log)
            } else {
                InsertError::UnknownLog(f.log)
            });
        } else {
            // The channel_create or thread_open that makes this log.
            return Err(InsertError::MissingDependencies(vec![f.log]));
        };
        if f.auth_heads.is_empty() {
            return Err(InsertError::MissingAuthHeads);
        }
        let mut missing = Vec::new();
        for h in &f.auth_heads {
            match self.location.get(h) {
                Some(LogRef::Membership) => {}
                Some(_) => return Err(InsertError::ParentInOtherLog(*h)),
                None => missing.push(*h),
            }
        }
        for p in &f.parents {
            match self.location.get(p) {
                Some(l) if log_id(l, self.community) == f.log => {}
                Some(_) => return Err(InsertError::ParentInOtherLog(*p)),
                None => missing.push(*p),
            }
        }
        if missing.is_empty() {
            Ok(log)
        } else {
            missing.sort();
            missing.dedup();
            Err(InsertError::MissingDependencies(missing))
        }
    }

    /// The entry `device` signed with `seq`, if this store holds one (the
    /// first one seen, if the device equivocated).
    pub fn entry_by_seq(&self, device: &PublicKey, seq: u64) -> Option<EntryId> {
        self.seq_index.get(&(*device, seq)).copied()
    }

    /// The highest `seq` `device` used in any stored entry (0 if none).
    pub fn max_seq(&self, device: &PublicKey) -> u64 {
        self.max_seq.get(device).copied().unwrap_or(0)
    }

    /// True if `anc` is `desc` or one of its ancestors in their log.
    pub fn is_ancestor(&self, anc: &EntryId, desc: &EntryId) -> bool {
        if anc == desc {
            return true;
        }
        let (Some(a), Some(b)) = (self.location.get(anc), self.location.get(desc)) else {
            return false;
        };
        let (a, b) = (log_id(a, self.community), log_id(b, self.community));
        a == b
            && self.graph_of(&a).is_some_and(
                |g| matches!((g.idx(anc), g.idx(desc)), (Some(x), Some(y)) if g.before(x, y)),
            )
    }

    /// Records `(device, seq)`; returns a proof if another entry already
    /// used it.
    fn index_seq(&mut self, e: &SignedEntry) -> Option<EquivocationProof> {
        let key = (e.entry().device, e.entry().seq);
        let max = self.max_seq.entry(key.0).or_insert(0);
        *max = key.1.max(*max);
        match self.seq_index.get(&key) {
            None => {
                self.seq_index.insert(key, e.id());
                None
            }
            Some(other) if *other == e.id() => None,
            Some(other) => {
                let first = self.get(other)?.clone();
                let proof = EquivocationProof {
                    first,
                    second: e.clone(),
                };
                self.equivocations.push(proof.clone());
                Some(proof)
            }
        }
    }

    /// Why `e`, an entry for a content log or the key log, wasn't allowed
    /// even by what its author knew: the state at its `auth_heads`, judged
    /// by nothing but their past, as
    /// [`MembershipView::counted_when_signed`] does for the membership log.
    ///
    /// An honest app asks this before it stores what it signed, and cites
    /// all it knows. So a server can refuse the entry for good, and an
    /// honest one passes however late it comes and whatever happened
    /// meanwhile. `None` too for one that can't be stored for another
    /// reason, which storing it says.
    pub fn never_allowed(&self, e: &SignedEntry) -> Option<ContentReason> {
        self.look_back(e).0
    }

    /// [`CommunityStore::never_allowed`], and whether an old state of the
    /// community had to be worked out for it. That takes as long as opening
    /// the community, so whoever makes a server do it has to pay. The answer
    /// never changes, so it is remembered for all entries by the same device
    /// that cite the same.
    pub fn look_back(&self, e: &SignedEntry) -> (Option<ContentReason>, bool) {
        let f = e.entry();
        let channel = if f.log == self.key_log() {
            None
        } else {
            match self.channel_of(&f.log) {
                None => return (None, false),
                c => c,
            }
        };
        if f.auth_heads.is_empty() || !f.auth_heads.iter().all(|h| self.contains(h)) {
            return (None, false);
        }
        let author = e.author_identity();
        let joining = f.kind == Kind::KEY_PACKAGE;
        let why = |view: &MembershipView| {
            let (device, at) = (&f.device, &f.auth_heads);
            let verdict = match &channel {
                Some(c) => view.check_content(&author, device, at, c).verdict,
                None => view.check_key_entry(&author, device, at, joining),
            };
            match verdict {
                ContentVerdict::Invalid(why) => Some(why),
                _ => None,
            }
        };
        // Knowing everything is quicker, and nearly always enough. What
        // came later can only have made it look worse for an honest one.
        let Some(seen) = why(self.membership()) else {
            return (None, false);
        };
        let heads = f.auth_heads.iter().flat_map(|h| h.0);
        let key: Vec<u8> = author
            .0
            .into_iter()
            .chain(f.device.0)
            .chain(heads)
            .collect();
        let key = (pooch_crypto::hash_blake3(&key), f.log, joining);
        if let Some(known) = self.old_answers.table().get(&key) {
            return (*known, false);
        }
        let then = self.membership().as_of(&f.auth_heads);
        let answer = then.map_or(Some(seen), |v| why(&v));
        let mut table = self.old_answers.table();
        if table.len() >= MAX_OLD_ANSWERS {
            table.clear();
        }
        table.insert(key, answer);
        (answer, true)
    }

    /// How many old states had to be worked out for the answers of
    /// [`CommunityStore::look_back`] that are remembered (tests).
    #[doc(hidden)]
    pub fn old_states(&self) -> usize {
        self.old_answers.table().len()
    }

    /// The current status of a stored entry (steps 3 and 4, recomputed).
    pub fn status(&self, id: &EntryId) -> Option<EntryStatus> {
        let loc = *self.location.get(id)?;
        let log = log_id(&loc, self.community);
        if let LogStatus::NeedsUpdate(level) = self.log_status() {
            return Some(EntryStatus::Blocked(level));
        }
        Some(match loc {
            LogRef::Membership => match self.membership().verdict(id)? {
                Verdict::Valid => EntryStatus::Valid,
                Verdict::Contested => EntryStatus::Contested,
                Verdict::Invalid(r) => EntryStatus::Invalid(Invalid::Membership(r)),
                Verdict::IdentityInvalid(r) => EntryStatus::Invalid(Invalid::Identity(r)),
                Verdict::Ignored => EntryStatus::Ignored,
            },
            LogRef::Channel(channel) => self.content_status(id, log, channel, None),
            LogRef::Thread { thread, channel } => {
                self.content_status(id, log, channel, Some(thread))
            }
            LogRef::Keys(_) => self.key_status(id),
        })
    }

    /// Nothing but the membership log may decide here. What an engine keeps
    /// of the key log is read anew when that log grows
    /// ([`CommunityStore::grown`]), and not when a statement comes in: those
    /// decide about messages only ([`CommunityStore::standing`]).
    fn key_status(&self, id: &EntryId) -> EntryStatus {
        let Some(e) = self.get(id) else {
            return EntryStatus::Invalid(Invalid::BadBody);
        };
        let f = e.entry();
        if !f.kind.is_known() {
            return EntryStatus::Ignored;
        }
        if Body::decode(f.kind, &f.body).is_err() {
            return EntryStatus::Invalid(Invalid::BadBody);
        }
        let joining = f.kind == Kind::KEY_PACKAGE;
        match self.membership().check_key_entry(
            &e.author_identity(),
            &f.device,
            &f.auth_heads,
            joining,
        ) {
            ContentVerdict::Invalid(r) => EntryStatus::Invalid(Invalid::Content(r)),
            _ => EntryStatus::Valid,
        }
    }

    fn content_status(
        &self,
        id: &EntryId,
        log: LogId,
        channel: LogId,
        thread: Option<LogId>,
    ) -> EntryStatus {
        let Some(content) = self.content.get(&log) else {
            return EntryStatus::Invalid(Invalid::BadBody);
        };
        let Some(node) = content.graph.idx(id) else {
            return EntryStatus::Invalid(Invalid::BadBody);
        };
        let e = &content.entries[node];
        let f = e.entry();
        if !f.kind.is_known() {
            return EntryStatus::Ignored;
        }
        let sealed = f.alg.aead != AeadAlg::None;
        let body = if sealed {
            None
        } else {
            match Body::decode(f.kind, &f.body) {
                Ok(b) => Some(b),
                Err(_) => return EntryStatus::Invalid(Invalid::BadBody),
            }
        };
        if let Some(t) = thread {
            match self.status(&t) {
                Some(EntryStatus::Pending) => return EntryStatus::Pending,
                Some(s) if s.is_accepted() => {}
                _ => return EntryStatus::Invalid(Invalid::ThreadNotValid),
            }
        }
        let author = e.author_identity();
        let check = self
            .membership()
            .check_content(&author, &f.device, &f.auth_heads, &channel);
        let flag = match check.verdict {
            ContentVerdict::Invalid(r) => return EntryStatus::Invalid(Invalid::Content(r)),
            ContentVerdict::Flagged(flag) => Some(flag),
            ContentVerdict::Valid => None,
        };
        // Spike 8: was it first seen after its author was stopped, removed
        // or revoked?
        match self.anchored(e, &log, node) {
            Ok(()) => {}
            Err(None) => return EntryStatus::Pending,
            Err(Some(reason)) => return EntryStatus::Invalid(Invalid::SeenAfter(reason)),
        }
        // Spike 7: the loop limit needs only authors, so it holds for
        // sealed entries too (and on the server, which can't open them).
        if check.is_agent
            && self.agent_run(content, node, crate::AGENT_LOOP_LIMIT + 1) > crate::AGENT_LOOP_LIMIT
        {
            return EntryStatus::Invalid(Invalid::LoopLimit);
        }
        // A sealed body's own rules run at display time, with the keys.
        let Some(body) = body else {
            if f.kind == Kind::TASK_SET && thread.is_none() {
                return EntryStatus::Invalid(Invalid::NotAThread);
            }
            return match flag {
                Some(flag) => EntryStatus::Flagged(flag),
                None => EntryStatus::Valid,
            };
        };

        // A target must be in this entry's causal past, in this log, and
        // itself accepted. `Err(None)`: the target is pending (spike 8), so
        // this entry is too.
        let target = |t: &EntryId, want: Kind| -> Result<&SignedEntry, Option<Invalid>> {
            let tn = content.graph.idx(t).ok_or(Some(Invalid::BadTarget))?;
            let te = &content.entries[tn];
            if !content.graph.before(tn, node) || te.entry().kind != want {
                return Err(Some(Invalid::BadTarget));
            }
            match self.status(t) {
                Some(EntryStatus::Pending) => Err(None),
                Some(s) if s.is_accepted() => Ok(te),
                _ => Err(Some(Invalid::BadTarget)),
            }
        };
        let rule: Result<(), Option<Invalid>> = match &body {
            Body::Message(_) => Ok(()),
            Body::Edit(b) => target(&b.target, Kind::MESSAGE).and_then(|t| {
                if t.author_identity() == author {
                    Ok(())
                } else {
                    Err(Some(Invalid::NotAuthor))
                }
            }),
            Body::Delete(b) => target(&b.target, Kind::MESSAGE).and_then(|t| {
                if self.may_delete(&log, &author, &f.auth_heads, &t.author_identity()) {
                    Ok(())
                } else {
                    Err(Some(Invalid::NotAuthor))
                }
            }),
            Body::React(b) => target(&b.target, Kind::MESSAGE).map(|_| ()),
            Body::ThreadOpen(b) => target(&b.root, Kind::MESSAGE).map(|_| ()),
            Body::TaskSet(b) => {
                if thread.is_none() {
                    Err(Some(Invalid::NotAThread))
                } else if let Some(Some(who)) = &b.assignee {
                    let then = self.membership().state_at(&f.auth_heads);
                    if then.is_member(who) {
                        Ok(())
                    } else {
                        Err(Some(Invalid::AssigneeNotMember))
                    }
                } else {
                    Ok(())
                }
            }
            Body::ApprovalRequest(b) => {
                crate::approval::request_rule(b, check.is_agent).map_err(Some)
            }
            Body::ApprovalResponse(b) => target(&b.request, Kind::APPROVAL_REQUEST).and_then(|t| {
                match Body::decode(t.entry().kind, &t.entry().body) {
                    Ok(Body::ApprovalRequest(req)) => {
                        crate::approval::response_rule(&req, b, &author, check.role, f.ts)
                            .map_err(Some)
                    }
                    _ => Err(Some(Invalid::BadTarget)),
                }
            }),
            _ => Err(Some(Invalid::BadBody)),
        };
        match (rule, flag) {
            (Err(None), _) => EntryStatus::Pending,
            (Err(Some(why)), _) => EntryStatus::Invalid(why),
            (Ok(()), Some(flag)) => EntryStatus::Flagged(flag),
            (Ok(()), None) => EntryStatus::Valid,
        }
    }

    /// Spike 8: anchoring (see [`crate::anchor`]). `Ok` if the entry has
    /// no cut-offs, or the community saw it before all of them, or the
    /// author still stood at the state it saw it in; `Err(None)` if a
    /// cut-off is undecided (pending); `Err(Some(reason))` if the author
    /// was stopped, removed or revoked when the community first saw it.
    fn anchored(
        &self,
        e: &SignedEntry,
        log: &LogId,
        node: usize,
    ) -> Result<(), Option<pooch_auth::ContentReason>> {
        let f = e.entry();
        let author = e.author_identity();
        let view = self.membership();
        let graph = view.graph();
        let cuts = view.cut_offs_at(&author, &f.device, &f.auth_heads);
        if cuts.is_empty() {
            return Ok(());
        }
        let mut seen = graph.closure_of_ids(&f.auth_heads);
        let mut late = false;
        for &y in cuts.iter() {
            match self.side(y, log, node) {
                Side::Before => {}
                Side::Undecided => return Err(None),
                Side::After => {
                    late = true;
                    graph.past(y).add_to(&mut seen);
                    seen.insert(y);
                }
            }
        }
        if !late {
            return Ok(());
        }
        match view.standing_in(&author, &f.device, &seen) {
            Some(reason) => Err(Some(reason)),
            None => Ok(()),
        }
    }

    /// The statement book (spike 8).
    pub(crate) fn book(&self) -> &Book {
        &self.book
    }

    /// The statement book, mutably (spike 8).
    pub(crate) fn book_mut(&mut self) -> &mut Book {
        &mut self.book
    }

    /// The causal graph of a log (the membership log's for `community`).
    pub(crate) fn graph_of(&self, log: &LogId) -> Option<&LogGraph> {
        if *log == self.community {
            Some(self.membership().graph())
        } else {
            self.content.get(log).map(|c| &c.graph)
        }
    }

    /// The channel or thread log a content entry is in.
    pub(crate) fn content_log_of(&self, id: &EntryId) -> Option<LogId> {
        match self.location.get(id)? {
            LogRef::Channel(l) | LogRef::Thread { thread: l, .. } => Some(*l),
            LogRef::Membership | LogRef::Keys(_) => None,
        }
    }

    /// What a new entry of an agent's `device` in `log` cites there, or
    /// `None` if the agent has to wait for a person: with a full row of
    /// agents' entries ([`crate::AGENT_LOOP_LIMIT`]) before it, what it signs
    /// would count for nobody. A row is counted along the parents, the
    /// longest there is, so a person who wrote at the same time doesn't end
    /// it.
    ///
    /// So it leaves out full rows of others, or one agent that never stops
    /// would silence all the rest. But never what it wrote itself, or what
    /// it writes about ([`CommunityStore::cite`]).
    pub fn cite_as_agent(
        &self,
        log: &LogId,
        device: &PublicKey,
        target: Option<&EntryId>,
    ) -> Option<Vec<EntryId>> {
        let mut cited = self.cite(log, device, target);
        let Some(content) = self.content.get(log).filter(|_| !cited.is_empty()) else {
            return Some(cited);
        };
        let graph = &content.graph;
        let own = |h: &EntryId| self.get(h).is_some_and(|e| e.entry().device == *device);
        let full = |h: &EntryId| {
            let run = |n| self.agent_run(content, n, crate::AGENT_LOOP_LIMIT);
            graph.idx(h).map_or(0, run) >= crate::AGENT_LOOP_LIMIT
        };
        if cited.iter().any(|h| own(h) && full(h)) {
            return None;
        }
        cited.retain(|h| !full(h));
        let there = |t: usize| {
            let mut nodes = cited.iter().filter_map(|h| graph.idx(h));
            nodes.any(|n| n == t || graph.before(t, n))
        };
        let has_target = target.and_then(|t| graph.idx(t)).is_none_or(there);
        (!cited.is_empty() && has_target).then_some(cited)
    }

    /// How many entries by agents a new one of an agent's `device` in `log`
    /// would follow in a row ([`CommunityStore::cite_as_agent`]).
    pub fn agents_in_a_row(&self, log: &LogId, device: &PublicKey) -> usize {
        let Some(cited) = self.cite_as_agent(log, device, None) else {
            return crate::AGENT_LOOP_LIMIT;
        };
        let Some(content) = self.content.get(log) else {
            return 0;
        };
        let runs = cited.iter().filter_map(|h| content.graph.idx(h));
        runs.map(|n| self.agent_run(content, n, crate::AGENT_LOOP_LIMIT))
            .max()
            .unwrap_or(0)
    }

    /// How many agent entries in a row end at `node` in its log, following
    /// parents (the longest such run through any parent), counting at most
    /// `budget`. A person's entry ends a run. (Step by step, each entry
    /// once per step: there can be millions of ways through a few hundred.)
    fn agent_run(&self, content: &ContentLog, node: usize, budget: usize) -> usize {
        let view = self.membership();
        let mut here = HashSet::from([node]);
        for run in 0..budget {
            here.retain(|n| {
                let author = content.entries[*n].author_identity();
                let agent = view.identities().agent_of(view.graph(), &author);
                agent.is_some()
            });
            if here.is_empty() {
                return run;
            }
            here = here
                .iter()
                .flat_map(|n| content.graph.parents(*n))
                .collect();
        }
        budget
    }

    /// Deterministic display order of a log (§5.3): topological, ties by
    /// `ts`, then entry ID. Includes every stored entry; callers filter by
    /// status. `ts` affects display only.
    pub fn display_order(&self, log: &LogId) -> Option<Vec<EntryId>> {
        let graph = self.graph_of(log)?;
        let entries = if *log == self.community {
            self.membership().entries()
        } else {
            self.entries_in(log)
        };
        Some(
            graph
                .topo_order_by(|i| (entries[i].entry().ts, graph.id(i)))
                .into_iter()
                .map(|i| graph.id(i))
                .collect(),
        )
    }

    /// Every stored entry of a channel or thread, whatever its status, in
    /// the order they were stored: new ones are only ever added at the end
    /// (spike 11).
    pub fn entries_in(&self, log: &LogId) -> &[SignedEntry] {
        self.content.get(log).map_or(&[], |c| c.entries.as_slice())
    }

    /// How far the two logs that decide about groups have grown: which store
    /// this is, and how many entries its membership log and its key log
    /// have. Entries are only ever added, so if all three are the same,
    /// both logs are, and with them the status of every entry of the key
    /// log. If only the last is higher, entries were added at the end of
    /// [`CommunityStore::entries_in`]. (Two stores can have as many entries
    /// and not the same ones.)
    pub fn grown(&self) -> (u64, usize, usize) {
        let keys = self.entries_in(&self.keys).len();
        (self.which.0, self.membership.len(), keys)
    }

    /// Changes whenever the status of an entry already stored may have: a
    /// new membership entry, a new heads statement, or a server found to
    /// have contradicted itself (spike 11). Compare for equality only.
    pub fn standing(&self) -> (usize, u64) {
        let forks = self.book.forks.len() as u64;
        (self.membership.len(), self.book.changes + forks)
    }

    /// Entries of `log` 1, 2, 4, 8, … places back in the order they were
    /// stored (which lists parents first), newest first: a few points a
    /// peer that lacks our newest entries may recognise (spike 10).
    pub fn samples_back(&self, log: &LogId) -> Vec<EntryId> {
        let entries = if *log == self.community {
            self.membership.as_slice()
        } else {
            match self.content.get(log) {
                Some(c) => c.entries.as_slice(),
                None => return Vec::new(),
            }
        };
        std::iter::successors(Some(1usize), |n| n.checked_mul(2))
            .map_while(|n| entries.len().checked_sub(n))
            .map(|i| entries[i].id())
            .collect()
    }

    pub(crate) fn content_log(&self, log: &LogId) -> Option<&ContentLog> {
        self.content.get(log)
    }
}

pub(crate) fn log_id(l: &LogRef, community: CommunityId) -> LogId {
    l.id(community)
}

/// Classifies an entry's body protection, refusing combinations that make
/// no sense (step 1).
fn protection(e: &SignedEntry) -> Result<Protection, InsertError> {
    let f = e.entry();
    match (f.alg.aead, f.epoch) {
        (AeadAlg::None, None) => Ok(Protection::Plain),
        (AeadAlg::XChaCha20Poly1305, Some(_)) => {
            Sealed::decode(&f.body).map_err(|_| InsertError::UnsupportedEncryption)?;
            Ok(Protection::Sealed)
        }
        _ => Err(InsertError::UnsupportedEncryption),
    }
}
