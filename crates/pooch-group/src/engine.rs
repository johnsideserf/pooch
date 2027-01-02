//! The group engine: one per device per community. Sans-IO: it reads the
//! store, and returns key-log bodies for the caller to sign and insert.
//!
//! Each [`Engine::step`]:
//!
//! 1. publishes this device's key package if the key log lacks it, and a
//!    new one every four weeks;
//! 2. opens history grants addressed to this device;
//! 3. for every group, **follows** the chain (see [`crate::chain`]):
//!    applies ordered Commits it can check, joins from a Welcome that names
//!    its key package, rolls back to a snapshot if a better-ranked Commit
//!    appears for a slot it already passed (a lost fork), and marks
//!    Commits that fail checks as invalid;
//! 4. as a **sequencer**, orders the best valid Commit proposed at a
//!    group's head slot, after waiting `index × delay` so a
//!    higher-priority sequencer that is online goes first; a server also
//!    orders what it follows and no server before it has ordered, so that
//!    it stays (see [`Engine::confirm`]);
//! 5. as a **committer**, proposes a Commit when the group's MLS leaves
//!    differ from what the membership log says (or the epoch is a week
//!    old), after waiting `index × delay`;
//! 6. as a server (a [`HistoryPolicy`] is set), grants period keys to
//!    leaves that joined: the period current when they were added, to
//!    everyone, and older ones under the history setting. Under "from
//!    join", never a key to something the person was shut out of when it
//!    was sent (a channel restricted without them, then opened again);
//! 7. deletes losing-branch secrets and snapshots older than 72 hours,
//!    except for one snapshot per group while the first server hasn't
//!    ordered the Commit after it, and those from before later Commits of
//!    this device's (see [`Engine::expire`]); and after 72 hours too what
//!    it had prepared for own Commits on a branch that it left (see
//!    [`Engine::set_aside`]).
//!
//! Outside `step`, [`Engine::reposts_due`] lists this device's entries
//! sealed on a losing branch, for the caller to seal again.
//!
//! Checks on a Commit, against the membership state at the Commit
//! entry's `auth_heads` (so the answer never changes later): it parses as
//! a `PublicMessage` Commit for the group and epoch; openmls accepts it
//! (signatures, tree, confirmation tag); the MLS sender is the entry's own
//! identity and device, one that has a say in the group and has seen as
//! much as the Commit before; it contains only Add and Remove proposals;
//! every added leaf is wanted in the group and every removed leaf is not;
//! the committer's new leaf keeps its credential and key.

use std::collections::{BTreeMap, BTreeSet};

use openmls::prelude::{
    LeafNodeIndex, MlsGroup, ProcessedMessageContent, Proposal, ProtocolMessage, Sender,
    StagedCommit,
};
use openmls_libcrux_crypto::CryptoProvider;
use pooch_auth::{CommunityState, MembershipView, Past, Readers, Then};
use pooch_crypto::{AeadAlg, AlgIds, PublicKey, SigningKey, hash_blake3};
use pooch_log::{CommunityStore, LogStatus, Opened};
use pooch_wire::body::{Blob, Body, GroupRef, HistoryGrant, KeyPackageBody, MlsCommit, MlsOrder};
use pooch_wire::dag::BitSet;
use pooch_wire::envelope::{SealHeader, file_refs};
use pooch_wire::file::FileRefs;
use pooch_wire::{CommunityId, Entry, EntryId, Hash, IdentityId, LogId, SignedEntry};

use crate::blob::{MOST_BYTES, MlsBytes};
use crate::chain::{CommitRec, KeyLog, KpRec, Slot};
use crate::clock::Clock;
use crate::history::{HistoryPolicy, decode_keys, encode_keys, grant_aad, grant_info};
use crate::ids::{GroupKind, group_of};
use crate::kept::{Kept, difference};
use crate::mls::Package;
use crate::period::{WEEK_MS, key_id, open_body, period_key, seal_body, sealed_of, week_of};
use crate::provider::Prov;
use crate::roster::{GroupSpec, Leaf, committers, desired, sequencers};
use crate::storage::{MlsStorage, StoreMap};
use crate::{GroupError, blob, mls};

/// How long losing-branch secrets and rollback snapshots are kept
/// (protocol-outline §7.4: 72 hours).
pub const FORK_WINDOW_MS: u64 = 72 * 3_600_000;

/// How long the secrets of a lost branch are kept at most while there are
/// messages of this device's that it couldn't seal again yet.
const REPOST_WINDOW_MS: u64 = 28 * 24 * 3_600_000;

/// How many old states of the community are worked out in one step for
/// Commits that nobody has ordered yet, for those that this device can't
/// check because it isn't in the group, and for ordered ones that turn out
/// to be wrong.
const NEW_LOOKS: usize = 8;

/// How many ordered Commits in one group and step may turn out to be wrong,
/// each of which costs a copy of the group's state, and how many a server
/// orders after the fact ([`Engine::confirm`]).
const AT_ONCE: usize = 64;

/// See [`Engine::nothing_missing`].
const WHOLE_AFTER_MS: u64 = 10_000;

/// The largest Welcome that [`Engine::welcome_for`] looks at. (The server
/// sends no larger one in its answer to somebody who joins.)
const WELCOME_AT_ONCE: usize = 16 * 1024;

/// How long an app waits before it tries again to let somebody in to a group
/// that has no room for one more. (Each try can take seconds.)
const NO_ROOM_MS: u64 = 3_600_000;

/// How old the last copy of a group is before another Commit makes a new
/// one. So the way back to some slots ends up to an hour before
/// [`FORK_WINDOW_MS`] is over.
const COPY_EVERY_MS: u64 = 3_600_000;

/// Most copies of a group that are kept for longer than
/// [`FORK_WINDOW_MS`]: half a year alone.
const OLD_COPIES: usize = 26;

/// Most own Commits per group for which the state is set aside (see
/// [`Engine::set_aside`]).
const ASIDE: usize = 4;

/// Default wait per priority step before a sequencer or committer acts.
pub const DEFAULT_DELAY_MS: u64 = 5_000;

/// Engine settings.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Config {
    /// Wait per priority step (sequencers and committers).
    pub delay_ms: u64,
    /// Set on a server: grant history to joiners under this policy.
    pub history: Option<HistoryPolicy>,
    /// How many entries may be judged again to say what somebody coming
    /// back was shut out of ([`pooch_auth::MOST_JUDGED`]).
    pub most_judged: usize,
    /// For how long steps are left out while nothing is new
    /// ([`Engine::step`]).
    pub rest_ms: u64,
    /// Compare what is kept of the key log with the log itself at every
    /// step, and panic if it isn't the same (tests; a debug build always
    /// does).
    pub compare: bool,
    /// The most that a Commit of this device's may have together with its
    /// Welcome. (Less than [`MOST_BYTES`] only in tests: what others may
    /// make isn't a setting.)
    pub most_bytes: usize,
}

impl Default for Config {
    fn default() -> Self {
        Config {
            delay_ms: DEFAULT_DELAY_MS,
            history: None,
            most_judged: pooch_auth::MOST_JUDGED,
            rest_ms: 1_000,
            compare: false,
            most_bytes: MOST_BYTES,
        }
    }
}

/// Why a message can't be sealed now. Callers queue it and retry after
/// the next [`Engine::step`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Blocked {
    /// The log is not a known channel, thread or DM.
    UnknownLog,
    /// This device is not (yet) a leaf of the log's group.
    NotInGroup,
    /// The group has ordered Commits this device hasn't applied.
    NotCurrent,
    /// This device has lost its keys for the group ([`Engine::lost`]).
    KeysLost,
    /// The group's current epoch still has a leaf the membership log says
    /// is gone (§7.4: don't encrypt to it; wait for the removal Commit).
    PendingRemoval,
    /// The log says this device may not read the group any more.
    NotAllowed,
    /// The community is at a level that this build doesn't
    /// understand. What isn't sent waits for the update.
    NeedsUpdate,
    /// This is an agent, and agents have written as often in a row as they
    /// may: the next would count for nobody until a person has written.
    AgentsInARow,
}

impl std::fmt::Display for Blocked {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Blocked::UnknownLog => "not a channel, thread or DM",
            Blocked::NotInGroup => "not in this channel's encryption group yet",
            Blocked::NotCurrent => "catching up on this channel's key changes",
            Blocked::KeysLost => "this device has lost its keys for this channel",
            Blocked::PendingRemoval => "waiting for a removal to take effect",
            Blocked::NotAllowed => "no longer allowed to read this channel",
            Blocked::NeedsUpdate => "this community needs a newer version of Pooch",
            Blocked::AgentsInARow => "waiting for a person to write first",
        })
    }
}

/// One of this device's entries to seal again on the winning branch.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Repost {
    /// The channel or thread log.
    pub log: LogId,
    /// The body, as first sealed.
    pub body: Body,
    /// The message's first entry: the stable ID readers dedupe on.
    pub origin: EntryId,
}

/// One of this device's key packages.
#[derive(Clone, Debug)]
pub(crate) struct MyKp {
    pub(crate) bytes: Vec<u8>,
    pub(crate) private: Vec<u8>,
    pub(crate) kp_ref: Vec<u8>,
    /// When it was made (ms).
    pub(crate) made: u64,
    /// When this device first knew that the server has it (ms); 0: not yet.
    pub(crate) out: u64,
}

/// A storage snapshot taken before applying a chain Commit.
#[derive(Clone, Debug)]
pub(crate) struct Snap {
    pub(crate) map: StoreMap,
    pub(crate) taken_at: u64,
    /// Our pending Commit at that point (openmls keeps it in `map`): after
    /// a rollback we can still merge it if another copy of the same Commit
    /// is the one the chain picks.
    pub(crate) pending: Option<Pending>,
    /// Already on disk (snapshots never change once taken).
    pub(crate) saved: bool,
}

/// This device's state in one group.
pub(crate) struct Local {
    pub(crate) kind: GroupKind,
    pub(crate) storage: MlsStorage,
    pub(crate) group: MlsGroup,
    /// Chain Commits this state has passed (index = starting epoch).
    pub(crate) applied: Vec<EntryId>,
    /// The first index with a state of ours before it (joined or created).
    pub(crate) joined_at: usize,
    /// `index → state before applied[index]`.
    pub(crate) snapshots: BTreeMap<usize, Snap>,
    /// Our proposed Commit at the current epoch, not yet ordered (kept
    /// whole, so it can be published again if its entries were lost).
    pub(crate) pending: Option<Pending>,
}

/// A Commit this device proposed and holds as openmls's pending Commit.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Pending {
    pub(crate) epoch: u64,
    pub(crate) prev: Option<EntryId>,
    pub(crate) commit: Vec<u8>,
    pub(crate) welcome: Option<Vec<u8>>,
}

impl Pending {
    fn bodies(&self, g: GroupRef) -> Vec<Body> {
        blob::commit_bodies(
            g,
            self.epoch,
            self.prev,
            &self.commit,
            self.welcome.as_deref(),
        )
    }
}

impl Local {
    fn pending_is(&self, store: &CommunityStore, commit: Option<&MlsBytes>) -> bool {
        match (&self.pending, commit) {
            (Some(p), Some(c)) => c.is(store, &p.commit),
            (None, None) => true,
            _ => false,
        }
    }

    /// The state as it is now.
    fn copy(&self, now: u64) -> Snap {
        Snap {
            map: self.storage.snapshot(),
            taken_at: now,
            pending: self.pending.clone(),
            saved: false,
        }
    }
}

/// A period secret (one per group epoch per branch).
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct SecretRec {
    pub(crate) group: GroupRef,
    pub(crate) epoch: u64,
    /// The chain Commit that began this epoch.
    pub(crate) branch: EntryId,
    pub(crate) secret: [u8; 32],
    pub(crate) created_at: u64,
    /// Set when the branch lost a fork; deleted 72 h later.
    pub(crate) orphaned_at: Option<u64>,
}

/// Shows who the engine is and its groups' epochs, never key material.
impl std::fmt::Debug for Engine {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Engine")
            .field("community", &self.community)
            .field("me", &self.me)
            .field("device", &self.device)
            .field("groups", &self.groups.len())
            .finish_non_exhaustive()
    }
}

/// The group engine for one device in one community.
pub struct Engine {
    pub(crate) community: CommunityId,
    pub(crate) me: IdentityId,
    pub(crate) device: PublicKey,
    pub(crate) cfg: Config,
    pub(crate) crypto: CryptoProvider,
    pub(crate) kp_store: MlsStorage,
    pub(crate) kps: Vec<MyKp>,
    pub(crate) groups: BTreeMap<GroupRef, Local>,
    /// The state before each Commit of this device's that it had to leave
    /// or give up, by group and hash of the Commit (see
    /// [`Engine::set_aside`]).
    pub(crate) aside: BTreeMap<(GroupRef, Hash), Snap>,
    pub(crate) secrets: Vec<SecretRec>,
    pub(crate) history: BTreeMap<[u8; 16], [u8; 32]>,
    pub(crate) invalid: BTreeSet<EntryId>,
    pub(crate) done_grants: BTreeSet<EntryId>,
    // Session state, not persisted.
    pub(crate) heads: BTreeMap<GroupRef, Vec<EntryId>>,
    pub(crate) first_seen: BTreeMap<Slot, u64>,
    pub(crate) need_since: BTreeMap<GroupRef, u64>,
    /// Since when the log here lacks nothing (this run).
    pub(crate) whole_since: Option<u64>,
    pub(crate) ordered: BTreeSet<(EntryId, Option<IdentityId>)>,
    pub(crate) kp_emitted: bool,
    /// See [`Engine::lost`].
    lost: BTreeSet<GroupKind>,
    /// Whether this device was out of the group in the state that a Commit
    /// was made for, for those after it was let in to one that it has lost.
    out_by: BTreeMap<EntryId, bool>,
    /// Leaves already granted (or with nothing to grant) this session,
    /// per add: the Commit that added the leaf, so a re-add gets a new
    /// grant (spike 7).
    pub(crate) no_grant: BTreeSet<(GroupRef, PublicKey, Option<EntryId>)>,
    pub(crate) refused: BTreeSet<EntryId>,
    /// Commits that let us into a group, each with the later one that took
    /// us out again.
    left: BTreeMap<EntryId, EntryId>,
    /// What every group should look like at the heads a Commit cites. Never
    /// goes stale (see [`Engine::spec_at`]).
    pub(crate) specs_at: BTreeMap<Vec<EntryId>, BTreeMap<GroupKind, GroupSpec>>,
    pub(crate) dirty: bool,
    /// How often the keys this device can open messages with have changed
    /// (spike 11). Not persisted.
    keys_changed: u64,
    /// What the published key packages say, as far as it was asked for
    /// (`None`: no good). A server looks at them for every leaf of every
    /// channel at every step, and checking one takes two signatures.
    packages: BTreeMap<EntryId, Option<Package>>,
    /// How often it has checked a published key package. Not persisted.
    checked: u64,
    /// Whom the Welcomes of Commits on its chains are for (names of key
    /// packages), for the same reason.
    welcomes: BTreeMap<EntryId, Vec<Hash>>,
    /// How often it has opened one. Not persisted.
    opened: u64,
    /// How often it has put a Commit together to look at it. Not persisted.
    put_together: u64,
    /// Groups that nobody more could be let in to without a Commit that is
    /// too large, and when that was tried. Not persisted.
    no_room: BTreeMap<GroupRef, u64>,
    /// How often it has worked out an old state of the community. Not
    /// persisted.
    worked_out: u64,
    /// What [`Engine::looks_right`] said of each Commit.
    pub(crate) looks: BTreeMap<EntryId, bool>,
    /// How many old states were worked out in this step ([`NEW_LOOKS`]).
    new_looks: usize,
    /// The key log as far as it was read.
    pub(crate) kept: Kept,
    /// Set when a step found nothing to do ([`Engine::step`]).
    pub(crate) resting: Option<Rest>,
    left_out: bool,
    /// How many steps there were that weren't left out. Not persisted.
    steps_run: u64,
    /// The group with which the next step starts: the first that came after
    /// there were enough new ones ([`NEW_LOOKS`]).
    turn: Option<GroupRef>,
    /// Private keys were deleted since [`Engine::take_forgot_key`].
    pub(crate) forgot_key: bool,
    /// How much time has passed, whatever the computer's clock says: what is
    /// kept for a while is dated by this.
    pub(crate) clock: Clock,
    /// The same as it is saved: not at every step, only with something that
    /// is dated by it, and once an hour.
    pub(crate) clock_saved: Clock,
    /// What is on disk, for incremental saves (see `persist`).
    pub(crate) disk: crate::persist::DiskState,
}

/// What a step that found nothing to do had looked at.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Rest {
    /// The logs ([`CommunityStore::grown`]).
    grown: (u64, usize, usize),
    /// Whether the log here lacked nothing ([`Engine::nothing_missing`]).
    whole: bool,
    /// What the clock said.
    since: u64,
}

/// Where local state stands against the chain walked so far.
#[derive(Debug)]
enum Pos {
    Absent,
    At,
    Ahead(EntryId),
    Behind,
}

/// Outcome of checking a Commit.
enum Check {
    Valid(Box<StagedCommit>),
    Own,
    /// This device's own, and what was prepared for it is gone. It can't be
    /// applied here, and may be right for everybody else.
    Lost,
    Invalid,
}

/// What became of a Commit that was to be applied.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Applied {
    Yes,
    /// See [`Check::Lost`].
    Lost,
    Invalid,
}

/// Whether a Commit on `group` only adds devices that `spec` wants and only
/// removes devices that it doesn't.
fn fits(
    community: &CommunityId,
    group: &MlsGroup,
    staged: &StagedCommit,
    spec: &GroupSpec,
) -> bool {
    // Only Add and Remove proposals.
    let all = staged.queued_proposals().count();
    let adds = staged.add_proposals().count();
    let removes = staged.remove_proposals().count();
    if all != adds + removes
        || staged
            .queued_proposals()
            .any(|p| !matches!(p.proposal(), Proposal::Add(_) | Proposal::Remove(_)))
    {
        return false;
    }
    for a in staged.add_proposals() {
        let ln = a.add_proposal().key_package().leaf_node();
        match mls::leaf_of(community, ln.credential(), ln.signature_key().as_slice()) {
            Some(leaf) if spec.leaves.contains(&leaf) => {}
            _ => return false,
        }
    }
    for r in staged.remove_proposals() {
        let idx: LeafNodeIndex = r.remove_proposal().removed();
        let leaf = group
            .member_at(idx)
            .and_then(|m| mls::leaf_of(community, &m.credential, &m.signature_key));
        if leaf.is_some_and(|lf| spec.leaves.contains(&lf)) {
            return false;
        }
    }
    true
}

/// Whether the author of `rec` cites at least as much of the membership log
/// as the Commit before it does. An honest app always does: it can't have
/// that one without what it cites. Otherwise somebody could go back to a
/// state of long ago and put out everybody who came since.
fn keeps_up(view: &MembershipView, log: &KeyLog, rec: &CommitRec) -> bool {
    let Some(prev) = rec.prev else {
        return true;
    };
    let Some(prev) = log.commits.get(&prev) else {
        return false;
    };
    let seen = view.closure(&rec.auth_heads);
    let mut node = prev.auth_heads.iter().map(|h| view.graph().idx(h));
    node.all(|n| n.is_some_and(|n| seen.contains(n)))
}

/// Whether key-log entry `later` has `earlier` among its causal ancestors
/// (walking `parents` through the store).
fn descends(store: &CommunityStore, later: EntryId, earlier: EntryId) -> bool {
    let mut seen: BTreeSet<EntryId> = BTreeSet::new();
    let mut todo = vec![later];
    while let Some(id) = todo.pop() {
        if id == earlier {
            return true;
        }
        if !seen.insert(id) {
            continue;
        }
        if let Some(e) = store.get(&id) {
            todo.extend(e.entry().parents.iter().copied());
        }
    }
    false
}

/// The copy to go back to if another Commit wins: the last one from before
/// the first Commit of `l`'s chain that the first server hasn't ordered.
/// `None` if it has ordered them all: it orders one per slot, and nobody's
/// order counts for more.
fn way_back(by_server: &BTreeMap<EntryId, usize>, l: &Local) -> Option<usize> {
    let from = *l.snapshots.keys().next()?;
    let open = |i: &usize| by_server.get(&l.applied[*i]) != Some(&0);
    let first = (from..l.applied.len()).find(open)?;
    l.snapshots.range(..=first).next_back().map(|(i, _)| *i)
}

fn crypto() -> Result<CryptoProvider, GroupError> {
    CryptoProvider::new().map_err(|_| GroupError::Crypto)
}

impl Engine {
    /// A new engine for `key` (this device) as `me` in `community`.
    pub fn new(
        community: CommunityId,
        me: IdentityId,
        key: &SigningKey,
        cfg: Config,
    ) -> Result<Engine, GroupError> {
        Engine::new_empty(community, me, key.public(), cfg)
    }

    pub(crate) fn new_empty(
        community: CommunityId,
        me: IdentityId,
        device: PublicKey,
        cfg: Config,
    ) -> Result<Engine, GroupError> {
        Ok(Engine {
            community,
            me,
            device,
            cfg,
            crypto: crypto()?,
            kp_store: MlsStorage::new(),
            kps: Vec::new(),
            groups: BTreeMap::new(),
            aside: BTreeMap::new(),
            secrets: Vec::new(),
            history: BTreeMap::new(),
            invalid: BTreeSet::new(),
            done_grants: BTreeSet::new(),
            heads: BTreeMap::new(),
            first_seen: BTreeMap::new(),
            need_since: BTreeMap::new(),
            whole_since: None,
            ordered: BTreeSet::new(),
            kp_emitted: false,
            lost: BTreeSet::new(),
            out_by: BTreeMap::new(),
            no_grant: BTreeSet::new(),
            refused: BTreeSet::new(),
            left: BTreeMap::new(),
            specs_at: BTreeMap::new(),
            dirty: true,
            keys_changed: 0,
            packages: BTreeMap::new(),
            checked: 0,
            welcomes: BTreeMap::new(),
            opened: 0,
            put_together: 0,
            no_room: BTreeMap::new(),
            worked_out: 0,
            looks: BTreeMap::new(),
            new_looks: 0,
            kept: Kept::default(),
            resting: None,
            left_out: false,
            steps_run: 0,
            turn: None,
            forgot_key: false,
            clock: Clock::default(),
            clock_saved: Clock::default(),
            disk: crate::persist::DiskState::default(),
        })
    }

    /// The community.
    pub fn community(&self) -> CommunityId {
        self.community
    }

    /// This engine's identity.
    pub fn identity(&self) -> IdentityId {
        self.me
    }

    /// Changes the settings (e.g. a server's history policy).
    pub fn set_config(&mut self, cfg: Config) {
        self.cfg = cfg;
        self.resting = None;
    }

    /// True if state changed since the last [`Engine::take_dirty`]: the
    /// caller should persist it.
    pub fn take_dirty(&mut self) -> bool {
        std::mem::take(&mut self.dirty)
    }

    /// This device's key package body, making one if there is none yet.
    pub fn key_package(&mut self, key: &SigningKey) -> Result<Body, GroupError> {
        let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH);
        let now = now.map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(0));
        self.key_package_at(key, now)
    }

    fn key_package_at(&mut self, key: &SigningKey, now: u64) -> Result<Body, GroupError> {
        if self.kps.is_empty() {
            self.new_key_package(key, now)?;
        }
        self.kp_emitted = true;
        self.resting = None;
        let bytes = self.kps.last().map(|k| k.bytes.clone()).unwrap_or_default();
        Ok(Body::KeyPackage(KeyPackageBody { key_package: bytes }))
    }

    /// Makes one that hasn't been published yet.
    fn new_key_package(&mut self, key: &SigningKey, now: u64) -> Result<(), GroupError> {
        let (c, me) = (&self.community, &self.me);
        let (bytes, private) = mls::new_key_package(&self.crypto, &self.kp_store, key, c, me, now)?;
        let kp_ref = mls::kp_ref(&self.crypto, &bytes)
            .ok_or_else(|| GroupError::Mls("own key package".into()))?;
        self.kps.push(MyKp {
            bytes,
            private,
            kp_ref,
            made: now,
            out: 0,
        });
        self.kp_emitted = false;
        self.dirty = true;
        Ok(())
    }

    /// How many key packages this device still has the private keys of.
    pub fn key_packages_kept(&self) -> usize {
        self.kps.len()
    }

    /// Makes the next key package in good time: others can't add this device
    /// to anything with one that has expired.
    ///
    /// An expired one goes four weeks later, if the server has had a later
    /// one for a week, and never because of its age alone: this device may
    /// have been away for months, and what was made for it with the old one
    /// is still in the log. For the same reason a device without a
    /// connection makes no more than one.
    fn renew_key_package(
        &mut self,
        store: &CommunityStore,
        servers: &[IdentityId],
        log: &KeyLog,
        key: &SigningKey,
        now: u64,
    ) {
        if let Some(newest) = self.kps.last_mut()
            && newest.out == 0
        {
            let mine = log.kps.get(&self.device).into_iter().flatten();
            let there = mine.filter(|r| r.bytes == newest.bytes).any(|r| {
                // Only a server's: the apps of the owner and of admins sign
                // statements of their own while they have no connection.
                let heads = store
                    .statements()
                    .filter(|s| servers.contains(&s.signer))
                    .flat_map(|s| s.heads_of(&store.key_log()));
                // What it orders comes after what it has. (After a fork in
                // its statements nobody takes those any more.)
                let orders = log.orders.values().flatten();
                let orders = orders.filter(|o| servers.contains(&o.author));
                let mut later = heads.chain(orders.map(|o| &o.id));
                later.any(|h| store.is_ancestor(&r.entry, h))
            });
            if there {
                newest.out = now;
                self.dirty = true;
            }
        }
        let Some(newest) = self.kps.last() else {
            return;
        };
        let old = now >= newest.made.saturating_add(mls::PACKAGE_NEW_MS);
        // The clock was wrong when it was made: for everybody else it isn't
        // good yet.
        let early = newest.made > now.saturating_add(WEEK_MS);
        if newest.out > 0 && (old || early) && self.new_key_package(key, now).is_err() {
            return;
        }
        let mut i = 0;
        while i < self.kps.len() {
            if self.key_package_over(i, now) {
                let gone = self.kps.remove(i);
                mls::forget_key_package(&self.crypto, &self.kp_store, &gone.bytes);
                self.dirty = true;
                self.forgot_key = true;
            } else {
                i += 1;
            }
        }
    }

    /// Whether the private keys of `self.kps[i]` can go (see
    /// [`Engine::renew_key_package`]). Never those of the newest.
    fn key_package_over(&self, i: usize, now: u64) -> bool {
        let (kp, later) = (&self.kps[i], &self.kps[i + 1..]);
        let replaced = later
            .iter()
            .any(|l| l.out > 0 && now >= l.out.saturating_add(mls::PACKAGE_KEPT_MS));
        // One from a time when the clock was ahead is as old as the first
        // that was made after the clock was right again.
        let mut made = std::iter::once(kp).chain(later).map(|k| k.made);
        let made = made.find(|made| *made <= now);
        let lasts = mls::PACKAGE_LASTS_MS + mls::PACKAGE_LATE_MS;
        replaced && made.is_some_and(|made| now >= made.saturating_add(lasts))
    }

    /// True if private keys were deleted since the last call: what the file
    /// still holds of them has to go too.
    pub fn take_forgot_key(&mut self) -> bool {
        std::mem::take(&mut self.forgot_key)
    }

    /// Checks the device's published key packages, each one only once.
    fn look_at_packages(&mut self, log: &KeyLog, device: &PublicKey) {
        for r in log.kps.get(device).into_iter().flatten() {
            if !self.packages.contains_key(&r.entry) {
                self.checked += 1;
                let p = Package::read(&self.crypto, &self.community, &r.bytes);
                self.packages.insert(r.entry, p);
            }
        }
    }

    /// Remembers no more key packages and Commits than the log has.
    fn forget_what_is_gone(&mut self, log: &KeyLog) {
        if self.packages.len() > log.kps.values().map(Vec::len).sum() {
            let there: BTreeSet<EntryId> = log.kps.values().flatten().map(|r| r.entry).collect();
            self.packages.retain(|id, _| there.contains(id));
        }
        if self.looks.len() > log.commits.len() {
            self.looks.retain(|id, _| log.commits.contains_key(id));
        }
        if self.welcomes.len() > log.commits.len() {
            self.welcomes.retain(|id, _| log.commits.contains_key(id));
        }
    }

    /// The newest key package that `leaf` can be added with now. Not simply
    /// the newest: if the device's clock is ahead, that one isn't valid yet.
    /// (After [`Engine::look_at_packages`].)
    fn usable_package<'a>(&self, log: &'a KeyLog, leaf: &Leaf, now: u64) -> Option<&'a KpRec> {
        log.kps.get(&leaf.device)?.iter().rev().find(|r| {
            let p = self.packages.get(&r.entry).and_then(Option::as_ref);
            r.identity == leaf.identity
                && p.is_some_and(|p| p.leaf == Some(*leaf) && p.valid_at(now))
        })
    }

    /// The newest proposed Welcome in the key log for the key package
    /// `key_package` (TLS bytes), if any: what a server hands a joiner at
    /// once, before sync. Only one that fits into that answer (16 KiB); the
    /// others come with the key log.
    pub fn welcome_for(&self, store: &CommunityStore, key_package: &[u8]) -> Option<Vec<u8>> {
        let r = mls::kp_ref(&self.crypto, key_package)?;
        let log = KeyLog::read(store);
        store
            .key_entries()
            .iter()
            .rev()
            .filter_map(|e| log.commits.get(&e.id()))
            .filter_map(|c| c.welcome.as_ref())
            .filter(|w| w.size() <= WELCOME_AT_ONCE)
            .filter_map(|w| w.read(store))
            .find(|w| mls::welcome_targets(w).iter().any(|t| t.0[..] == r[..]))
    }

    /// Checks that `welcome` (from the server at join) carries secrets for
    /// one of this device's key packages.
    pub fn welcome_is_for_me(&self, welcome: &[u8]) -> bool {
        self.names_me(&mls::welcome_targets(welcome))
    }

    fn names_me(&self, targets: &[Hash]) -> bool {
        let mine = |t: &Hash| self.kps.iter().any(|k| k.kp_ref[..] == t.0[..]);
        targets.iter().any(mine)
    }

    /// Whom the Welcome of `rec` is for. Each is opened once: large ones
    /// have many MB, and this is asked at every step.
    fn welcomed(&mut self, store: &CommunityStore, rec: &CommitRec) -> &[Hash] {
        self.welcomes.entry(rec.id).or_insert_with(|| {
            let Some(w) = &rec.welcome else {
                return Vec::new();
            };
            self.opened += 1;
            w.read(store)
                .map_or_else(Vec::new, |w| mls::welcome_targets(&w))
        })
    }

    /// Puts the Commit of `rec` together and reads its frame. (Each MB counts
    /// as a look: a hundred junk ones with 16 MB each have to wait for their
    /// turns too.)
    fn parse(&mut self, store: &CommunityStore, rec: &CommitRec) -> Option<ProtocolMessage> {
        self.put_together += 1;
        self.new_looks += rec.commit.size() >> 20;
        let bytes = rec.commit.read(store)?;
        mls::parse_commit(&bytes, &rec.group, rec.epoch).ok()
    }

    /// Runs one round. Returns key-log bodies to sign (with
    /// [`key_entry`]) and insert, in order. Call again after inserting
    /// them, and whenever new entries arrive or time passes.
    ///
    /// An app calls this 20 times a second, and nearly always nothing is
    /// new. So once a step has changed nothing and had nothing to say, those
    /// after it are left out until there is a new entry in the membership
    /// log or the key log, or [`Config::rest_ms`] are over. A step that is
    /// taken looks at everything, so it can't go by something out of date:
    /// whatever else it depends on (waits that run out, statements,
    /// messages) is only seen that much later.
    pub fn step(&mut self, store: &CommunityStore, key: &SigningKey, now: u64) -> Vec<Body> {
        let rest = Rest {
            grown: store.grown(),
            whole: self.whole_since.is_some(),
            since: now,
        };
        if let Some(r) = self.resting
            && (r.grown, r.whole) == (rest.grown, rest.whole)
            && now.abs_diff(r.since) < self.cfg.rest_ms
        {
            self.left_out = true;
            return Vec::new();
        }
        self.left_out = false;
        self.resting = None;
        let before = std::mem::take(&mut self.dirty);
        let mut kept = std::mem::take(&mut self.kept);
        let out = self.full_step(store, &mut kept, key, now);
        self.kept = kept;
        // (Whatever it has looked at it has written down. So if it isn't
        // through, something has changed.)
        if out.is_empty() && !self.dirty {
            self.resting = Some(rest);
        }
        self.dirty |= before;
        out
    }

    /// True if the last [`Engine::step`] was left out: nothing has changed
    /// since the one before, so there is nothing to save either.
    pub fn was_left_out(&self) -> bool {
        self.left_out
    }

    /// A step that isn't left out.
    fn full_step(
        &mut self,
        store: &CommunityStore,
        kept: &mut Kept,
        key: &SigningKey,
        now: u64,
    ) -> Vec<Body> {
        let mut out = Vec::new();
        // What it signs has to cite every head of the membership log.
        if store.too_scattered() || store.log_status() != LogStatus::Ok {
            return out;
        }
        let view = store.membership();
        // Nothing to do until this device is valid in the log we hold.
        if !view
            .identities()
            .device_valid_at(view.graph(), &self.me, &self.device, &view.heads())
        {
            return out;
        }
        self.steps_run += 1;
        let state = view.state();
        let specs = desired(view, &state);
        let seqs = sequencers(view, &state);
        let applied = self.groups.values().flat_map(|l| &l.applied);
        let log = kept.read(store, &seqs, applied);
        if self.cfg.compare || cfg!(debug_assertions) {
            let applied = self.groups.values().flat_map(|l| &l.applied);
            let right = KeyLog::read_for(store, &seqs, &applied.copied().collect());
            let wrong = difference(log, &right);
            assert!(
                wrong.is_none(),
                "the kept key log is out of date: {wrong:?}"
            );
        }

        self.renew_key_package(store, &state.servers, log, key, now);
        self.forget_what_is_gone(log);
        self.tell_clock(now);
        let at = self.clock.count();
        self.new_looks = 0;
        let there = log.kps.get(&self.device).map_or(&[][..], |v| &v[..]);
        let newest = self.kps.last().map(|k| &k.bytes);
        let ours = there.iter().find(|r| Some(&r.bytes) == newest);
        // A later one whose private key is gone: whoever lets this device in
        // would take that.
        let later = ours.is_some_and(|o| {
            there.iter().any(|r| {
                !self.kps.iter().any(|k| k.bytes == r.bytes)
                    && store.is_ancestor(&o.entry, &r.entry)
            })
        });
        if (ours.is_none() || later)
            && !self.kp_emitted
            && (!later || self.new_key_package(key, now).is_ok())
            && let Ok(b) = self.key_package_at(key, now)
        {
            out.push(b);
        }
        self.open_grants(store, log);

        // The Commits that servers have ordered, each with the place on the
        // list of the first of them.
        let servers = seqs.iter().take_while(|s| state.servers.contains(s));
        let servers: Vec<IdentityId> = servers.copied().collect();
        let mut by_server: BTreeMap<EntryId, usize> = BTreeMap::new();
        for o in log.orders.values().flatten() {
            if let Some(p) = servers.iter().position(|s| *s == o.author) {
                let best = by_server.entry(o.commit).or_insert(p);
                *best = p.min(*best);
            }
        }
        let my_place = servers.iter().position(|s| *s == self.me);
        let whole = self
            .whole_since
            .is_some_and(|since| my_place.is_some() || at >= since.saturating_add(WHOLE_AFTER_MS));
        let mut kinds: BTreeSet<GroupKind> = specs.keys().copied().collect();
        kinds.extend(self.groups.values().map(|l| l.kind));
        // Junk in one group must not hold up the others: whoever came too
        // late for a new look goes first in the next step, one after the
        // other.
        let mut kinds: Vec<(GroupKind, GroupRef)> = kinds
            .into_iter()
            .map(|k| (k, k.group_ref(&self.community)))
            .collect();
        let turn = self.turn.take();
        let first = kinds.iter().position(|(_, g)| Some(*g) == turn);
        kinds.rotate_left(first.unwrap_or(0));
        for (i, (kind, g)) in kinds.into_iter().enumerate() {
            let spec = specs.get(&kind).cloned().unwrap_or_default();
            let through = self.follow(store, log, &by_server, whole, &seqs, kind, g, at);
            // (The first has had its turn.)
            if self.new_looks >= NEW_LOOKS && i > 0 {
                self.turn.get_or_insert(g);
            }
            if !through {
                continue;
            }
            match self.has_lost(store, log, &spec, kind, &g) {
                Some(true) => {
                    self.lost.insert(kind);
                }
                Some(false) => {
                    self.lost.remove(&kind);
                }
                // (Not everything was looked at: there is another step.)
                None => self.dirty = true,
            }
            if let Some(place) = my_place {
                out.extend(self.confirm(store, log, &by_server, place, kind, g));
            }
            if let Some(b) = self.sequence(store, log, &seqs, kind, g, at) {
                out.push(b);
            }
            if let Some(b) = self.maybe_commit(store, &state, log, whole, &spec, kind, g, key, now)
            {
                out.extend(b);
            }
            out.extend(self.grants(store, view, &state, log, &spec, kind, g, now));
        }
        self.expire(store, &state, &by_server, self.clock.sure());
        if self.dirty {
            self.clock_saved = self.clock.clone();
        }
        out
    }

    /// Whether the log here lacks nothing, to be said before each
    /// [`Engine::step`]. A Commit that this device followed and that isn't
    /// in it is given up then: it was made without a connection, or right
    /// before a crash, and then lost, and nobody else has it.
    ///
    /// - A member's app: it has all that the server has stated on *this*
    ///   connection. The first ten seconds don't count, since the statement
    ///   may be from before the server got the Commit.
    /// - A server: it has all that it ever stated itself. Nothing leaves it
    ///   before it is saved.
    pub fn nothing_missing(&mut self, yes: bool, now: u64) {
        self.tell_clock(now);
        if yes {
            self.whole_since.get_or_insert(self.clock.count());
        } else {
            self.whole_since = None;
        }
    }

    // ------------------------------------------------------------------
    // Following the chain
    // ------------------------------------------------------------------

    fn position(&self, g: &GroupRef, chain: &[EntryId]) -> Pos {
        let Some(l) = self.groups.get(g) else {
            return Pos::Absent;
        };
        if l.applied.len() > chain.len() {
            if l.applied[..chain.len()] == *chain {
                return Pos::Ahead(l.applied[chain.len()]);
            }
            return Pos::Behind;
        }
        if l.applied == chain && l.group.is_active() {
            Pos::At
        } else if l.applied.is_empty() {
            // Made here, but somebody else's first Commit counts.
            Pos::Absent
        } else if !l.group.is_active() && chain.starts_with(&l.applied) {
            // Put out, and what is here is only the way back.
            Pos::Absent
        } else {
            Pos::Behind
        }
    }

    /// Works out a group's chain and applies what is new in it. `false` if
    /// it isn't through yet: nothing may be ordered or proposed until then.
    #[allow(clippy::too_many_arguments)]
    fn follow(
        &mut self,
        store: &CommunityStore,
        log: &KeyLog,
        by_server: &BTreeMap<EntryId, usize>,
        whole: bool,
        seqs: &[IdentityId],
        kind: GroupKind,
        g: GroupRef,
        now: u64,
    ) -> bool {
        let mut chain: Vec<EntryId> = Vec::new();
        let mut wrong = 0;
        loop {
            let e = chain.len();
            let slot = (g, e as u64, chain.last().copied());
            let ranked: Vec<EntryId> = log
                .ranked(&slot, seqs)
                .into_iter()
                .map(|(_, c)| c)
                .filter(|c| !self.invalid.contains(c))
                .collect();
            // We applied a Commit here and this store shows nothing at the
            // slot (sync still rebuilding it): wait rather than roll back
            // on missing data. If another Commit is ranked there and ours
            // isn't, roll back to it below; the snapshot keeps our pending
            // Commit, so ours can still merge if it turns up ranked higher.
            //
            // If this store has all that a server has and the Commit isn't
            // in it, nobody has it any more
            // ([`Engine::nothing_missing`]).
            if ranked.is_empty() {
                if whole
                    && let Pos::Ahead(next) = self.position(&g, &chain)
                    && !log.commits.contains_key(&next)
                    && self.groups[&g].snapshots.range(..=e).next().is_some()
                {
                    self.rollback(log, &g, e, now);
                }
                break;
            }
            let mut picked = None;
            for c in ranked {
                // In a direct message the server can't check a Commit, nor
                // can any other device that isn't in the group. But some it
                // can tell are wrong, and everybody in the group refuses
                // those: if it followed one that an admin ordered, it would
                // never order the real one, and whoever has just made the
                // first would throw it away. The same anywhere for a Commit
                // whose author doesn't count today: it may never have been
                // allowed. (A server has looked before it orders.) Who has
                // made a group and hasn't applied anything there is
                // outside too: another first Commit may have won.
                if let Some(rec) = log.commits.get(&c)
                    && (matches!(kind, GroupKind::Dm(_)) || !rec.counts)
                    && !by_server.contains_key(&c)
                    && self
                        .groups
                        .get(&g)
                        .is_none_or(|l| l.applied.is_empty() || !l.group.is_active())
                {
                    let new = !self.looks.contains_key(&c);
                    match self.looks_right(store, log, rec, kind) {
                        Some(true) => {}
                        Some(false) => {
                            // (Only new ones: those that are known don't
                            // hold it up.)
                            wrong += usize::from(new);
                            if wrong >= AT_ONCE {
                                return false;
                            }
                            continue;
                        }
                        None => return false,
                    }
                }
                if let Pos::Ahead(next) = self.position(&g, &chain) {
                    if next == c {
                        picked = Some(c);
                        break;
                    }
                    if !self.rollback(log, &g, e, now) {
                        picked = Some(c);
                        break;
                    }
                }
                if let Some(rec) = log.commits.get(&c)
                    && self.take_up(store, log, rec, kind, now).is_none()
                {
                    return false;
                }
                // A group's first Commit can only be checked by its
                // creator (who holds it as pending). A competing creator
                // whose Commit lost goes into the other group if it can.
                if e == 0
                    && let Some(l) = self.groups.get(&g)
                    && l.applied.is_empty()
                    && !l.pending_is(store, log.commits.get(&c).map(|r| &r.commit))
                {
                    self.try_join(store, log, kind, &g, &chain, c, now);
                    picked = Some(c);
                    break;
                }
                let before = self.worked_out;
                match self.position(&g, &chain) {
                    Pos::At => match self.apply(store, log, &g, c, now) {
                        Ok(Applied::Yes) => {
                            picked = Some(c);
                            break;
                        }
                        // It was ordered, and everybody else has gone on.
                        Ok(Applied::Lost) => {
                            let rec = log.commits.get(&c);
                            match rec.map(|r| self.looks_right(store, log, r, kind)) {
                                None | Some(None) => return false,
                                Some(Some(false)) => {
                                    self.invalid.insert(c);
                                    self.dirty = true;
                                }
                                Some(Some(true)) => {
                                    self.groups.remove(&g);
                                    self.forgot_key = true;
                                    self.dirty = true;
                                    picked = Some(c);
                                    break;
                                }
                            }
                        }
                        Ok(Applied::Invalid) => {
                            self.invalid.insert(c);
                            self.dirty = true;
                            // An admin can order thousands of these. The
                            // rest has its turn in the next step: what is
                            // wrong is remembered.
                            self.new_looks += usize::from(self.worked_out > before);
                            wrong += 1;
                            if self.new_looks >= NEW_LOOKS || wrong >= AT_ONCE {
                                return false;
                            }
                        }
                        Err(_) => {
                            self.heads.insert(g, chain);
                            return true;
                        }
                    },
                    Pos::Absent => {
                        self.try_join(store, log, kind, &g, &chain, c, now);
                        picked = Some(c);
                        break;
                    }
                    Pos::Behind | Pos::Ahead(_) => {
                        picked = Some(c);
                        break;
                    }
                }
            }
            match picked {
                Some(c) => chain.push(c),
                None => break,
            }
        }
        // Still ahead means our next applied Commit isn't visible here
        // yet; `sendable` refuses until the chain catches up.
        // What was saved for reading and is on the chain isn't a lost branch's
        // ([`Engine::rescue`]).
        for s in &mut self.secrets {
            if s.group == g && s.orphaned_at.is_some() && chain.contains(&s.branch) {
                s.orphaned_at = None;
                self.dirty = true;
            }
        }
        self.heads.insert(g, chain);
        true
    }

    fn is_mine(&self, log: &KeyLog, c: &EntryId) -> bool {
        let rec = log.commits.get(c);
        rec.is_some_and(|r| (r.author, r.device) == (self.me, self.device))
    }

    /// Whether this device should be in a group, and was let in, and has no
    /// keys for it ([`Engine::lost`]). `None`: not known yet.
    fn has_lost(
        &mut self,
        store: &CommunityStore,
        log: &KeyLog,
        spec: &GroupSpec,
        kind: GroupKind,
        g: &GroupRef,
    ) -> Option<bool> {
        let me = Leaf {
            identity: self.me,
            device: self.device,
        };
        if !spec.leaves.contains(&me) || self.member_of(g).is_some() {
            return Some(false);
        }
        let chain = self.heads.get(g).cloned().unwrap_or_default();
        let mine = log.kps.get(&self.device).into_iter().flatten();
        let mine: Vec<Vec<u8>> = mine
            .filter_map(|r| mls::kp_ref(&self.crypto, &r.bytes))
            .collect();
        let mut came = None;
        for (i, c) in chain.iter().enumerate().rev() {
            let Some(rec) = log.commits.get(c) else {
                continue;
            };
            let mut welcome = self.welcomed(store, rec).iter();
            let let_in = welcome.any(|t| mine.iter().any(|m| m[..] == t.0));
            if let_in || self.is_mine(log, c) {
                came = Some(i);
                break;
            }
        }
        let Some(came) = came else {
            return Some(false);
        };
        // Put out since, and nobody has let it in again yet.
        for c in &chain[came + 1..] {
            let out = match (self.out_by.get(c), log.commits.get(c)) {
                (Some(out), _) => *out,
                (None, None) => false,
                (None, Some(_)) if self.new_looks >= NEW_LOOKS => return None,
                (None, Some(rec)) => {
                    let before = self.worked_out;
                    let then = self.spec_at(store.membership(), &rec.auth_heads, kind);
                    self.new_looks += usize::from(self.worked_out > before);
                    let out = !then.leaves.contains(&me);
                    self.out_by.insert(*c, out);
                    out
                }
            };
            if out {
                return Some(false);
            }
        }
        Some(true)
    }

    /// Rolls a group back to the state before `applied[to]`, or drops it if
    /// there is no copy to start from. If the nearest copy is an earlier
    /// one, the Commits in between are applied again (at the next step).
    ///
    /// openmls can't do that with this device's own Commits, except for the
    /// first, which the copy has as pending. Then nothing happens (`false`):
    /// the device can't take part for now, but it keeps the copy, and goes
    /// back to it if a Commit wins that is early enough. A server that went
    /// on by itself meanwhile has one.
    fn rollback(&mut self, log: &KeyLog, g: &GroupRef, to: usize, now: u64) -> bool {
        let Some(l) = self.groups.get_mut(g) else {
            return true;
        };
        let copy = l.snapshots.range(..=to).next_back();
        if let Some((from, _)) = copy {
            let own = |c: &EntryId| {
                let rec = log.commits.get(c);
                rec.is_none_or(|r| r.device == self.device)
            };
            if l.applied.iter().take(to).skip(*from + 1).any(own) {
                return false;
            }
        }
        let copy = copy.map(|(from, s)| (*from, s.clone()));
        // All that leaves the chain: what is applied again counts again.
        let gone = copy.as_ref().map_or(to, |(from, _)| *from);
        let orphan: Vec<EntryId> = l.applied[gone.min(l.applied.len())..].to_vec();
        // (What is prepared for the slot it goes back to is in the copy.)
        let after = copy.as_ref().map_or(0, |(from, _)| *from + 1);
        let later = l.snapshots.range(after..).map(|(_, s)| s);
        let later = later.filter(|s| s.pending.is_some());
        let mut prepared: Vec<Snap> = later.cloned().collect();
        prepared.push(l.copy(now));
        let restored = copy.and_then(|(from, s)| {
            let storage = MlsStorage::restored(s.map);
            let gid = openmls::prelude::GroupId::from_slice(&g.0);
            MlsGroup::load(&storage, &gid)
                .ok()
                .flatten()
                .map(|group| (from, storage, group, s.pending))
        });
        match restored {
            Some((from, storage, mut group, pending)) => {
                if pending.is_none() {
                    let _ = group.clear_pending_commit(&storage);
                }
                l.storage = storage;
                l.group = group;
                l.applied.truncate(from);
                l.joined_at = l.joined_at.min(from);
                l.pending = pending;
                l.snapshots.retain(|i, _| *i < from);
            }
            None => {
                self.groups.remove(g);
            }
        }
        self.orphan(g, &orphan, now);
        self.set_aside(g, prepared, now);
        self.dirty = true;
        // The copies that are gone hold keys. (And all channels may go back
        // in one step, which makes a lot to save: the file is written anew
        // in pieces.)
        self.forgot_key = true;
        true
    }

    /// Keeps, of these states of a group, those with a Commit of this
    /// device's that isn't its pending one any more: the device goes back
    /// past it, or takes it for wrong. The Commit is published, so it may
    /// still win: another takes an earlier slot only until the first
    /// server's order for the old one is here. openmls can apply a device's
    /// own Commit only with the state that it prepared for it, and nobody
    /// adds a device whose leaf is still in the group.
    ///
    /// Kept for [`FORK_WINDOW_MS`] from now on, and no more than [`ASIDE`]
    /// per group. If there are more, the oldest go first, and of those from
    /// the same moment the ones for the latest slots: the way back leads
    /// past the earlier ones.
    fn set_aside(&mut self, g: &GroupRef, states: Vec<Snap>, now: u64) {
        for s in states {
            let Some(p) = &s.pending else { continue };
            let key = (*g, hash_blake3(&p.commit));
            let s = Snap {
                taken_at: now,
                saved: false,
                ..s
            };
            self.aside.insert(key, s);
        }
        let epoch = |s: &Snap| s.pending.as_ref().map(|p| p.epoch);
        loop {
            let here = self.aside.iter().filter(|((of, _), _)| of == g);
            if here.clone().count() <= ASIDE {
                return;
            }
            let first = here.min_by_key(|(_, s)| (s.taken_at, std::cmp::Reverse(epoch(s))));
            let Some(k) = first.map(|(k, _)| *k) else {
                return;
            };
            self.aside.remove(&k);
            self.forgot_key = true;
        }
    }

    /// If `rec` is a Commit of this device's for the slot that the group is
    /// at, and what was prepared for it is set aside, the group goes on
    /// with that: it is the same state, with `rec` as the pending Commit.
    /// Whether it does; `None`: not yet (see [`Engine::looks_right`]).
    fn take_up(
        &mut self,
        store: &CommunityStore,
        log: &KeyLog,
        rec: &CommitRec,
        kind: GroupKind,
        now: u64,
    ) -> Option<bool> {
        let Some(key) = self.aside_for(store, rec) else {
            return Some(false);
        };
        let g = rec.group;
        let l = self.groups.get(&g);
        if !l.is_some_and(|l| {
            (l.applied.len() as u64, l.applied.last()) == (rec.epoch, rec.prev.as_ref())
        }) {
            return Some(false);
        }
        // Signed again in a way that is wrong for everybody, it must not
        // bring back what the device would then wait for.
        if !self.looks_right(store, log, rec, kind)? {
            return Some(false);
        }
        let Some(s) = self.aside.remove(&key) else {
            return Some(false);
        };
        self.dirty = true;
        self.forgot_key = true;
        let storage = MlsStorage::restored(s.map);
        let gid = openmls::prelude::GroupId::from_slice(&g.0);
        let Ok(Some(group)) = MlsGroup::load(&storage, &gid) else {
            return Some(false);
        };
        let Some(l) = self.groups.get_mut(&g) else {
            return Some(false);
        };
        let other = l.copy(now);
        l.storage = storage;
        l.group = group;
        l.pending = s.pending;
        self.set_aside(&g, vec![other], now);
        Some(true)
    }

    /// What was prepared for `rec`, if it is set aside, and for just that
    /// slot. The same bytes may be there under somebody else's name, which
    /// is wrong for everybody (see [`Engine::check`]). And whoever has the
    /// device's key can sign them again as if they came after another
    /// Commit: they don't say which. The state is from another branch then.
    fn aside_for(&self, store: &CommunityStore, rec: &CommitRec) -> Option<(GroupRef, Hash)> {
        if (rec.author, rec.device) != (self.me, self.device) {
            return None;
        }
        let made_for = |s: &Snap| {
            s.pending.as_ref().is_some_and(|p| {
                (p.epoch, p.prev) == (rec.epoch, rec.prev) && rec.commit.is(store, &p.commit)
            })
        };
        let mut here = self.aside.iter().filter(|((g, _), _)| *g == rec.group);
        here.find(|(_, s)| made_for(s)).map(|(k, _)| *k)
    }

    fn orphan(&mut self, g: &GroupRef, branches: &[EntryId], now: u64) {
        for s in &mut self.secrets {
            if s.group == *g && branches.contains(&s.branch) && s.orphaned_at.is_none() {
                s.orphaned_at = Some(now);
            }
        }
    }

    fn record_secret(&mut self, g: &GroupRef, branch: EntryId, now: u64) {
        let Some(l) = self.groups.get(g) else { return };
        if !l.group.is_active() {
            return;
        }
        let epoch = l.group.epoch().as_u64();
        let Ok(secret) = mls::period_secret(&l.group, &self.crypto, g) else {
            return;
        };
        if let Some(s) = self
            .secrets
            .iter_mut()
            .find(|s| s.group == *g && s.epoch == epoch && s.branch == branch)
        {
            s.orphaned_at = None;
        } else {
            self.keys_changed += 1;
            self.secrets.push(SecretRec {
                group: *g,
                epoch,
                branch,
                secret,
                created_at: now,
                orphaned_at: None,
            });
        }
    }

    /// What `kind` should look like to someone who holds only `heads` of the
    /// membership log and what they build on: what a Commit citing them is
    /// judged by.
    ///
    /// Devices check a Commit at different times and remember the answer,
    /// so it must not depend on what else they hold. Up to spike 9 it did
    /// (a ban that arrived later could void an entry among `heads`), and
    /// two devices could follow different chains for good. A Commit that
    /// was right when it was made and isn't any more is put right by the
    /// next one; until then nobody seals to an unwanted leaf.
    fn spec_at(&mut self, view: &MembershipView, heads: &[EntryId], kind: GroupKind) -> GroupSpec {
        if let Some(s) = self.specs_at.get(heads) {
            return s.get(&kind).cloned().unwrap_or_default();
        }
        self.worked_out += 1;
        let Ok(then) = view.as_of(heads) else {
            return GroupSpec::default();
        };
        let specs = desired(&then, &then.state());
        let spec = specs.get(&kind).cloned().unwrap_or_default();
        // A handful at a time are asked about.
        if self.specs_at.len() >= 32 {
            self.specs_at.clear();
        }
        self.specs_at.insert(heads.to_vec(), specs);
        spec
    }

    /// Checks `c` against the local state at its slot. Never changes the
    /// state: it is restored from a snapshot afterwards.
    fn check(
        &mut self,
        store: &CommunityStore,
        log: &KeyLog,
        rec: &CommitRec,
        g: &GroupRef,
    ) -> Check {
        let community = self.community;
        if !keeps_up(store.membership(), log, rec) {
            return Check::Invalid;
        }
        let want = Leaf {
            identity: rec.author,
            device: rec.device,
        };
        let me = Leaf {
            identity: self.me,
            device: self.device,
        };
        let Some(l) = self.groups.get(g) else {
            return Check::Invalid;
        };
        let (kind, epoch) = (l.kind, l.group.epoch().as_u64());
        // (The same bytes under somebody else's name are wrong for everybody
        // else.)
        if want == me && l.pending_is(store, Some(&rec.commit)) {
            let spec = self.spec_at(store.membership(), &rec.auth_heads, kind);
            return match spec.leaves.contains(&want) {
                true => Check::Own,
                false => Check::Invalid,
            };
        }
        // First what costs little: anybody in a channel can write thousands
        // of these, each citing another state of the community.
        if rec.epoch != epoch || rec.group != *g {
            return Check::Invalid;
        }
        let Some(pm) = self.parse(store, rec) else {
            return Check::Invalid;
        };
        let Some(l) = self.groups.get_mut(g) else {
            return Check::Invalid;
        };
        let prov = Prov {
            crypto: &self.crypto,
            storage: &l.storage,
        };
        let processed = match mls::process(&mut l.group, &prov, pm) {
            Ok(p) => p,
            // (Somebody else can publish the same bytes as theirs.)
            Err(GroupError::NotPrepared) if want == me => return Check::Lost,
            Err(_) => return Check::Invalid,
        };
        let Sender::Member(idx) = processed.sender().clone() else {
            return Check::Invalid;
        };
        let sender = l
            .group
            .member_at(idx)
            .and_then(|m| mls::leaf_of(&community, &m.credential, &m.signature_key));
        if sender != Some(want) {
            return Check::Invalid;
        }
        let ProcessedMessageContent::StagedCommitMessage(staged) = processed.into_content() else {
            return Check::Invalid;
        };
        if let Some(ln) = staged.update_path_leaf_node()
            && mls::leaf_of(&community, ln.credential(), ln.signature_key().as_slice())
                != Some(want)
        {
            return Check::Invalid;
        }
        // Membership at the Commit's auth_heads. (That the author has a say
        // is also what whoever isn't in the group and can't check the rest
        // goes by.)
        let spec = self.spec_at(store.membership(), &rec.auth_heads, kind);
        let Some(l) = self.groups.get(g) else {
            return Check::Invalid;
        };
        if !spec.leaves.contains(&want) || !fits(&community, &l.group, &staged, &spec) {
            return Check::Invalid;
        }
        Check::Valid(staged)
    }

    /// Applies chain Commit `c` at the current epoch. If it can't be
    /// applied, the state is unchanged.
    fn apply(
        &mut self,
        store: &CommunityStore,
        log: &KeyLog,
        g: &GroupRef,
        c: EntryId,
        now: u64,
    ) -> Result<Applied, GroupError> {
        let Some(rec) = log.commits.get(&c) else {
            return Ok(Applied::Invalid);
        };
        let (map, e, pending) = {
            let Some(l) = self.groups.get(g) else {
                return Ok(Applied::Invalid);
            };
            (l.storage.snapshot(), l.applied.len(), l.pending.clone())
        };
        let checked = self.check(store, log, rec, g);
        let Some(l) = self.groups.get_mut(g) else {
            return Ok(Applied::Invalid);
        };
        let prov = Prov {
            crypto: &self.crypto,
            storage: &l.storage,
        };
        let lost = matches!(checked, Check::Lost);
        let merged = match checked {
            Check::Invalid | Check::Lost => false,
            Check::Own => l.group.merge_pending_commit(&prov).is_ok(),
            Check::Valid(staged) => {
                let _ = l.group.clear_pending_commit(&l.storage);
                l.group.merge_staged_commit(&prov, *staged).is_ok()
            }
        };
        if !merged {
            // Undo whatever processing touched.
            let storage = MlsStorage::restored(map);
            let gid = openmls::prelude::GroupId::from_slice(&g.0);
            if let Ok(Some(group)) = MlsGroup::load(&storage, &gid) {
                l.storage = storage;
                l.group = group;
            }
            return Ok(if lost {
                Applied::Lost
            } else {
                Applied::Invalid
            });
        }
        // Whoever catches up applies many at once. The copy from before the
        // first of them is enough: going back, the ones between are applied
        // again (see [`Engine::rollback`]). That can't be done with a Commit
        // of this device's, so there is always one from before those. And
        // not with what came before this device was let in (again).
        let covered = pending.is_none()
            && l.snapshots
                .range(l.joined_at.min(e)..e)
                .next_back()
                .is_some_and(|(_, s)| now < s.taken_at.saturating_add(COPY_EVERY_MS));
        if e >= l.joined_at && !covered {
            l.snapshots.insert(
                e,
                Snap {
                    map,
                    taken_at: now,
                    pending,
                    saved: false,
                },
            );
        }
        l.applied.push(c);
        l.pending = None;
        let active = l.group.is_active();
        self.dirty = true;
        if active {
            self.record_secret(g, c, now);
        } else {
            // Removed: keep earlier secrets (history), and don't join it
            // again while this Commit stands. The copies stay for the usual
            // time: this Commit may lose, and where it does, nobody adds a
            // device that never left.
            if let Some(joined) = l.joined_at.checked_sub(1).and_then(|i| l.applied.get(i)) {
                self.left.insert(*joined, c);
            }
        }
        Ok(Applied::Yes)
    }

    #[allow(clippy::too_many_arguments)]
    fn try_join(
        &mut self,
        store: &CommunityStore,
        log: &KeyLog,
        kind: GroupKind,
        g: &GroupRef,
        chain: &[EntryId],
        c: EntryId,
        now: u64,
    ) {
        if self.refused.contains(&c) {
            return;
        }
        // Someone put out would otherwise join and leave again at every
        // step, for good (spike 10).
        if let Some(out) = self.left.get(&c)
            && self.heads.get(g).is_some_and(|chain| chain.contains(out))
        {
            return;
        }
        let Some(rec) = log.commits.get(&c) else {
            return;
        };
        let Some(at) = &rec.welcome else { return };
        let for_whom = self.welcomed(store, rec).to_vec();
        if !self.names_me(&for_whom) {
            return;
        }
        let Some(welcome) = at.read(store) else {
            return;
        };
        let storage = MlsStorage::restored(self.kp_store.snapshot());
        let prov = Prov {
            crypto: &self.crypto,
            storage: &storage,
        };
        let Ok(group) = mls::join(&prov, &welcome) else {
            self.refused.insert(c);
            return;
        };
        storage.forget_key_packages();
        // Every leaf must be one the log wants (at the Commit's heads).
        let spec = self.spec_at(store.membership(), &rec.auth_heads, kind);
        let ok = group.epoch().as_u64() == chain.len() as u64 + 1
            && mls::members(&self.community, &group)
                .iter()
                .all(|(_, l)| l.is_some_and(|l| spec.leaves.contains(&l)));
        if !ok {
            self.refused.insert(c);
            return;
        }
        let mut applied = chain.to_vec();
        applied.push(c);
        let joined_at = applied.len();
        // Let in again: the way back is still the one from before. The same
        // for a group made here: its first Commit lost to this one, but may
        // win after all, and nobody else can let its maker in there.
        let snapshots = match self.groups.remove(g) {
            None => BTreeMap::new(),
            Some(l) if l.applied.is_empty() => {
                let made = Snap {
                    map: l.storage.snapshot(),
                    taken_at: now,
                    pending: l.pending,
                    saved: false,
                };
                BTreeMap::from([(0, made)])
            }
            Some(l) => l.snapshots,
        };
        self.groups.insert(
            *g,
            Local {
                kind,
                storage,
                group,
                applied,
                joined_at,
                snapshots,
                pending: None,
            },
        );
        self.record_secret(g, c, now);
        self.dirty = true;
    }

    // ------------------------------------------------------------------
    // Sequencing
    // ------------------------------------------------------------------

    fn sequence(
        &mut self,
        store: &CommunityStore,
        log: &KeyLog,
        seqs: &[IdentityId],
        kind: GroupKind,
        g: GroupRef,
        now: u64,
    ) -> Option<Body> {
        let i = seqs.iter().position(|s| *s == self.me)?;
        let chain = self.heads.get(&g).cloned().unwrap_or_default();
        let slot = (g, chain.len() as u64, chain.last().copied());
        let cands: Vec<EntryId> = log
            .candidates(&slot)
            .iter()
            .filter(|c| !self.invalid.contains(*c))
            .copied()
            .collect();
        if cands.is_empty() {
            self.first_seen.remove(&slot);
            return None;
        }
        let first = *self.first_seen.entry(slot).or_insert(now);
        if now < first.saturating_add(self.cfg.delay_ms.saturating_mul(i as u64)) {
            return None;
        }
        let member = match self.position(&g, &chain) {
            Pos::At => !chain.is_empty(),
            Pos::Absent => false,
            // Applied, but its order counts no longer (by an admin who
            // isn't one any more): order it again, or everybody who follows
            // it is stuck here. (An order for one that is known to be wrong
            // is none.)
            Pos::Ahead(next)
                if cands.contains(&next)
                    && log
                        .ranked(&slot, seqs)
                        .iter()
                        .all(|(_, c)| self.invalid.contains(c))
                    && !self.ordered.iter().any(|(c, _)| cands.contains(c)) =>
            {
                self.ordered.insert((next, None));
                return log.commits.get(&next).map(order);
            }
            // Mid-rollback or catching up: order nothing until settled.
            Pos::Ahead(_) | Pos::Behind => return None,
        };
        if member {
            // One Commit per slot: the lowest valid one. Our own earlier
            // order in the log counts too (it survives a restart).
            let all = log.candidates(&slot).iter();
            let mut there = all.flat_map(|c| log.orders_for(c));
            if self.ordered.iter().any(|(c, _)| cands.contains(c))
                || there.any(|o| o.author == self.me)
            {
                return None;
            }
            for c in cands {
                // The rest has its turn in the next step: what is wrong is
                // remembered.
                if self.new_looks >= NEW_LOOKS {
                    return None;
                }
                let rec = log.commits.get(&c)?;
                self.take_up(store, log, rec, kind, now)?;
                let before = self.worked_out;
                let checked = self.check(store, log, rec, &g);
                self.new_looks += usize::from(self.worked_out > before);
                match checked {
                    // Nobody knows if it is right. Another server may order
                    // it, so it isn't remembered as wrong.
                    Check::Lost => self.reload(&g),
                    Check::Invalid => {
                        self.invalid.insert(c);
                        self.dirty = true;
                        // Undo anything processing touched.
                        self.reload(&g);
                    }
                    _ => {
                        self.reload(&g);
                        self.ordered.insert((c, None));
                        return Some(order(rec));
                    }
                }
            }
            None
        } else {
            // Can't check MLS validity: one per committer, after
            // structural checks.
            for c in cands {
                let rec = log.commits.get(&c)?;
                if self.ordered.contains(&(c, Some(rec.author)))
                    || self
                        .ordered
                        .iter()
                        .any(|(o, a)| *a == Some(rec.author) && log.candidates(&slot).contains(o))
                {
                    continue;
                }
                if self.looks_right(store, log, rec, kind) != Some(true) {
                    continue;
                }
                self.ordered.insert((c, Some(rec.author)));
                return Some(order(rec));
            }
            None
        }
    }

    /// A server's orders for the Commits it follows that neither it nor a
    /// server before it on the list has ordered: an admin's app did, while
    /// that server wasn't there. What a server took first stands from then
    /// on. An admin's order alone doesn't last: somebody of a higher rank
    /// may come with another, or the same admin with one that has a lower
    /// ID, when nobody has a copy to go back to any more, and it counts for
    /// nothing once they aren't an admin.
    ///
    /// Worked out from the log each time, so that a crash loses nothing. The
    /// Commit went through the same checks as one that a server orders at
    /// the head. There is one order per slot: two of one sequencer would
    /// leave the choice to the IDs.
    fn confirm(
        &mut self,
        store: &CommunityStore,
        log: &KeyLog,
        by_server: &BTreeMap<EntryId, usize>,
        place: usize,
        kind: GroupKind,
        g: GroupRef,
    ) -> Vec<Body> {
        let chain = self.heads.get(&g).cloned().unwrap_or_default();
        let member = match self.position(&g, &chain) {
            Pos::At => true,
            // A DM: a server isn't in it, and follows by the orders only.
            Pos::Absent => false,
            Pos::Ahead(_) | Pos::Behind => return Vec::new(),
        };
        let mut out = Vec::new();
        for c in &chain {
            if by_server.get(c).is_some_and(|p| *p <= place) {
                continue;
            }
            let Some(rec) = log.commits.get(c) else {
                continue;
            };
            let slot = log.candidates(&(rec.group, rec.epoch, rec.prev));
            let mut there = slot.iter().flat_map(|c| log.orders_for(c));
            if there.any(|o| o.author == self.me)
                || self.ordered.iter().any(|(o, _)| slot.contains(o))
                || !(member || self.looks_right(store, log, rec, kind) == Some(true))
            {
                continue;
            }
            self.ordered.insert((*c, (!member).then_some(rec.author)));
            out.push(order(rec));
            if out.len() >= AT_ONCE {
                break;
            }
        }
        out
    }

    /// What a sequencer outside the group can check of a Commit. The answer
    /// depends only on the Commit and its past, so it is remembered, on the
    /// disk too: anybody can write a hundred for a direct message of others,
    /// each citing another state of the community, and working out one of
    /// those takes about as long as opening the community. `None`: not yet,
    /// there were enough new ones in this step.
    fn looks_right(
        &mut self,
        store: &CommunityStore,
        log: &KeyLog,
        rec: &CommitRec,
        kind: GroupKind,
    ) -> Option<bool> {
        if let Some(known) = self.looks.get(&rec.id) {
            return Some(*known);
        }
        if self.new_looks >= NEW_LOOKS {
            return None;
        }
        let mut right = keeps_up(store.membership(), log, rec) && self.parse(store, rec).is_some();
        if right {
            self.new_looks += 1;
            let leaf = Leaf {
                identity: rec.author,
                device: rec.device,
            };
            let spec = self.spec_at(store.membership(), &rec.auth_heads, kind);
            right = spec.leaves.contains(&leaf);
        }
        self.looks.insert(rec.id, right);
        self.dirty = true;
        Some(right)
    }

    /// Reloads a group from its storage (after a check that may have
    /// touched in-memory state).
    fn reload(&mut self, g: &GroupRef) {
        let Some(l) = self.groups.get_mut(g) else {
            return;
        };
        let gid = openmls::prelude::GroupId::from_slice(&g.0);
        if let Ok(Some(group)) = MlsGroup::load(&l.storage, &gid) {
            l.group = group;
        }
    }

    // ------------------------------------------------------------------
    // Committing
    // ------------------------------------------------------------------

    #[allow(clippy::too_many_arguments)]
    fn maybe_commit(
        &mut self,
        store: &CommunityStore,
        state: &CommunityState,
        log: &KeyLog,
        whole: bool,
        spec: &GroupSpec,
        kind: GroupKind,
        g: GroupRef,
        key: &SigningKey,
        now: u64,
    ) -> Option<Vec<Body>> {
        // (`now` is for key packages: others judge them by their clocks.)
        let at = self.clock.count();
        let me = Leaf {
            identity: self.me,
            device: self.device,
        };
        if !spec.leaves.contains(&me) {
            self.need_since.remove(&g);
            return None;
        }
        let chain = self.heads.get(&g).cloned().unwrap_or_default();
        let creating = match self.position(&g, &chain) {
            Pos::At => self.groups.get(&g).is_some_and(|l| l.applied.is_empty()),
            Pos::Absent if chain.is_empty() => true,
            _ => return None,
        };
        let slot = (g, chain.len() as u64, chain.last().copied());
        if let Some(l) = self.groups.get_mut(&g)
            && let Some(p) = &l.pending
        {
            if (p.epoch, p.prev) == (slot.1, slot.2) {
                // Our Commit waits to be ordered. If its entry is gone
                // (the store was lost before it synced out), publish it
                // again: the same Commit, so whichever copy is ordered
                // merges. But not if what it was made for is gone as well,
                // a ban, say: the entry would cite a log without it, and
                // everybody else would refuse it.
                let published = log.candidates(&slot).iter().any(|c| {
                    log.commits
                        .get(c)
                        .is_some_and(|r| r.author == self.me && r.commit.is(store, &p.commit))
                });
                if published {
                    return None;
                }
                let staged = l.group.pending_commit();
                let right = staged.is_some_and(|s| fits(&self.community, &l.group, s, spec));
                if right {
                    return Some(p.bodies(g));
                }
                // Unless the server has it, and it is only this log that
                // lacks it yet: whoever throws it away then is left outside.
                if !whole {
                    return None;
                }
            }
            // Made for a slot the chain has left, or for another state of
            // the membership log: it can't be ordered now. (Unless somebody
            // other than the server has it, and what it was made for.)
            let given_up = l.copy(at);
            let _ = l.group.clear_pending_commit(&l.storage);
            l.pending = None;
            self.set_aside(&g, vec![given_up], at);
            self.dirty = true;
        }
        // Published before, given up since, and now it may be ordered after
        // all: no second one for the slot.
        if self.groups.get(&g).is_some_and(|l| l.pending.is_none()) {
            for c in log.candidates(&slot) {
                if let Some(rec) = log.commits.get(c)
                    && self.take_up(store, log, rec, kind, at) != Some(false)
                {
                    return None;
                }
            }
        }
        // Current leaves.
        let current: Vec<(LeafNodeIndex, Option<Leaf>)> = match self.groups.get(&g) {
            Some(l) => mls::members(&self.community, &l.group),
            None => vec![(LeafNodeIndex::new(0), Some(me))],
        };
        let have: BTreeSet<Leaf> = current.iter().filter_map(|(_, l)| *l).collect();
        let mut adds = Vec::new();
        for leaf in spec.leaves.iter().filter(|l| !have.contains(l)) {
            self.look_at_packages(log, &leaf.device);
            let Some(kp) = self.usable_package(log, leaf, now) else {
                continue;
            };
            self.checked += 1;
            if let Ok(parsed) = mls::parse_key_package(&self.crypto, &kp.bytes, now) {
                adds.push(parsed);
            }
        }
        let removes: Vec<LeafNodeIndex> = current
            .iter()
            .filter(|(_, l)| !l.is_some_and(|l| spec.leaves.contains(&l)))
            .map(|(i, _)| *i)
            .collect();
        let tried = self.no_room.get(&g);
        if removes.is_empty() && tried.is_some_and(|t| at.saturating_sub(*t) < NO_ROOM_MS) {
            adds.clear();
        }
        let stale = !creating
            && self
                .secrets
                .iter()
                .filter(|s| s.group == g && Some(s.branch) == chain.last().copied())
                .all(|s| at.saturating_sub(s.created_at) >= WEEK_MS);
        if adds.is_empty() && removes.is_empty() && !stale {
            self.need_since.remove(&g);
            return None;
        }
        if creating && adds.is_empty() {
            return None;
        }
        // Someone else's Commit for this slot may still be ordered. (Not one
        // that can be seen to be wrong: nobody orders that, ever.)
        for c in log.candidates(&slot) {
            let Some(rec) = log.commits.get(c) else {
                continue;
            };
            if rec.author != self.me
                && !self.invalid.contains(c)
                && self.looks_right(store, log, rec, kind) != Some(false)
            {
                return None;
            }
        }
        let order = committers(store.membership(), state, spec);
        let j = order.iter().position(|id| *id == self.me)?;
        let since = *self.need_since.entry(g).or_insert(at);
        if at < since.saturating_add(self.cfg.delay_ms.saturating_mul(j as u64)) {
            return None;
        }
        if creating && !self.groups.contains_key(&g) {
            let storage = MlsStorage::new();
            let prov = Prov {
                crypto: &self.crypto,
                storage: &storage,
            };
            let group = mls::create_group(&prov, key, &self.community, &self.me, &g).ok()?;
            self.groups.insert(
                g,
                Local {
                    kind,
                    storage,
                    group,
                    applied: Vec::new(),
                    joined_at: 0,
                    snapshots: BTreeMap::new(),
                    pending: None,
                },
            );
        }
        let l = self.groups.get_mut(&g)?;
        let prov = Prov {
            crypto: &self.crypto,
            storage: &l.storage,
        };
        // One that is too large would be none (and published again at every
        // step). Then it lets in fewer, and the rest comes with the next
        // ones; removals go first.
        let (commit, welcome) = loop {
            let made = mls::commit(&mut l.group, &prov, key, adds.clone(), removes.clone());
            let (commit, welcome) = made.ok()?;
            if commit.len() + welcome.as_ref().map_or(0, Vec::len) <= self.cfg.most_bytes {
                break (commit, welcome);
            }
            if adds.is_empty() || (adds.len() == 1 && removes.is_empty()) {
                let _ = l.group.clear_pending_commit(&l.storage);
                self.dirty = true;
                self.no_room.insert(g, at);
                return None;
            }
            adds.truncate(adds.len() / 2);
        };
        let p = Pending {
            epoch: slot.1,
            prev: slot.2,
            commit,
            welcome,
        };
        let bodies = p.bodies(g);
        l.pending = Some(p);
        self.dirty = true;
        Some(bodies)
    }

    // ------------------------------------------------------------------
    // History grants
    // ------------------------------------------------------------------

    #[allow(clippy::too_many_arguments)]
    fn grants(
        &mut self,
        store: &CommunityStore,
        view: &MembershipView,
        state: &CommunityState,
        log: &KeyLog,
        spec: &GroupSpec,
        kind: GroupKind,
        g: GroupRef,
        now: u64,
    ) -> Vec<Body> {
        let Some(policy) = self.cfg.history else {
            return Vec::new();
        };
        if matches!(kind, GroupKind::Dm(_)) {
            return Vec::new();
        }
        let chain = self.heads.get(&g).cloned().unwrap_or_default();
        if !matches!(self.position(&g, &chain), Pos::At) || chain.is_empty() {
            return Vec::new();
        }
        let Some(l) = self.groups.get(&g) else {
            return Vec::new();
        };
        let leaves: Vec<Leaf> = mls::members(&self.community, &l.group)
            .into_iter()
            .filter_map(|(_, l)| l)
            // Somebody banned may still be in the group for a moment.
            .filter(|l| l.device != self.device && spec.leaves.contains(l))
            .collect();
        let mut out = Vec::new();
        let adds = self.adds(store, log, &g);
        // (Once for the group, not for each leaf: a large community has as
        // many grants as leaves.)
        let mut given: BTreeMap<PublicKey, Vec<EntryId>> = BTreeMap::new();
        for gr in log.grants.values().filter(|gr| gr.group == g) {
            if state.servers.contains(&gr.author) {
                given.entry(gr.device).or_default().push(gr.id);
            }
        }
        for leaf in leaves {
            self.look_at_packages(log, &leaf.device);
            let added_by = self.added_by(log, &adds, &leaf);
            let added = added_by.map(|r| r.id);
            if self.no_grant.contains(&(g, leaf.device, added)) {
                continue;
            }
            // Granted already by a server, after the Commit on this chain
            // that added the leaf? (A grant made on a losing branch of a
            // split brain doesn't count: it holds that branch's keys.)
            let mut given = given.get(&leaf.device).into_iter().flatten();
            if given.any(|gr| added.is_none_or(|c| descends(store, *gr, c))) {
                continue;
            }
            let Some(kp) = self.usable_package(log, &leaf, now) else {
                continue;
            };
            // Every joiner gets the period that was current when it was
            // added; older periods only under the history setting.
            let mut keys = self.current_period_keys(added_by, kind, &g, now);
            if spec.history.contains(&leaf.identity) {
                for k in self.history_keys(store, view, state, kind, &leaf, policy, now) {
                    if !keys.contains(&k) {
                        keys.push(k);
                    }
                }
            }
            if policy == HistoryPolicy::FromJoin {
                let hidden = self.shut_out_keys(store, view, state, kind, &leaf.identity);
                keys.retain(|k| !hidden.contains(k));
            }
            if keys.is_empty() {
                self.no_grant.insert((g, leaf.device, added));
                continue;
            }
            let Ok(parsed) = mls::parse_key_package(&self.crypto, &kp.bytes, now) else {
                continue;
            };
            self.checked += 1;
            let info = grant_info(&self.community, &g, &leaf.device);
            let Ok((kem_output, ciphertext)) = mls::hpke_seal(
                &self.crypto,
                &parsed,
                &info,
                &grant_aad(&kp.entry),
                &encode_keys(&keys),
            ) else {
                continue;
            };
            self.no_grant.insert((g, leaf.device, added));
            out.push(Body::HistoryGrant(HistoryGrant {
                group: g,
                device: leaf.device,
                key_package: kp.entry,
                kem_output,
                ciphertext,
            }));
        }
        out
    }

    /// The **current-period** grant (decided 21 Dec 2026): the
    /// channel's key for this week in the epoch just before the Commit
    /// that added `leaf`. Adds don't hold senders back, so a member who
    /// hasn't synced that Commit yet still seals to the epoch before it;
    /// with this key the new leaf reads those messages too. It also opens
    /// whatever was sent in that epoch earlier this week: that is the
    /// whole of what "current period" gives a joiner without history.
    fn current_period_keys(
        &self,
        added: Option<&CommitRec>,
        kind: GroupKind,
        g: &GroupRef,
        now: u64,
    ) -> Vec<[u8; 32]> {
        let GroupKind::Channel(channel) = kind else {
            return Vec::new();
        };
        let Some(rec) = added else {
            return Vec::new();
        };
        let Some(branch) = rec.prev else {
            // Added when the group was made: there was no epoch before.
            return Vec::new();
        };
        self.secrets
            .iter()
            .filter(|s| s.group == *g && s.epoch == rec.epoch && s.branch == branch)
            .map(|s| period_key(&s.secret, &channel, week_of(now)))
            .collect()
    }

    /// The Commit on this device's chain for `g` whose Welcome added
    /// `leaf` (names one of its key packages). (After
    /// [`Engine::look_at_packages`].)
    fn added_by<'a>(
        &self,
        log: &KeyLog,
        adds: &[&'a CommitRec],
        leaf: &Leaf,
    ) -> Option<&'a CommitRec> {
        let refs: Vec<&[u8]> = log
            .kps
            .get(&leaf.device)
            .into_iter()
            .flatten()
            .filter_map(|r| self.packages.get(&r.entry)?.as_ref())
            .map(|p| &p.kp_ref[..])
            .collect();
        // The latest such Commit: a leaf removed (a channel restricted)
        // and added again (opened again, spike 7) reuses its last-resort
        // key package, and the grant it needs is for the latest add.
        adds.iter().rev().copied().find(|rec| {
            let targets = self.welcomes.get(&rec.id).into_iter().flatten();
            targets.into_iter().any(|t| refs.contains(&&t.0[..]))
        })
    }

    /// The Commits on this device's chain for `g` that added somebody, in
    /// order. What their Welcomes say is then in `welcomes`.
    fn adds<'a>(
        &mut self,
        store: &CommunityStore,
        log: &'a KeyLog,
        g: &GroupRef,
    ) -> Vec<&'a CommitRec> {
        let chain = self.heads.get(g).into_iter().flatten();
        let adds: Vec<&CommitRec> = chain
            .filter_map(|c| log.commits.get(c))
            .filter(|rec| rec.welcome.is_some())
            .collect();
        for rec in &adds {
            self.welcomed(store, rec);
        }
        adds
    }

    /// The period keys of existing entries in the group's logs that
    /// `leaf` may have under `policy`.
    #[allow(clippy::too_many_arguments)]
    fn history_keys(
        &self,
        store: &CommunityStore,
        view: &MembershipView,
        state: &CommunityState,
        kind: GroupKind,
        leaf: &Leaf,
        policy: HistoryPolicy,
        now: u64,
    ) -> Vec<[u8; 32]> {
        let joined = joined_node(view, &leaf.identity);
        let cutoff = match policy {
            HistoryPolicy::LastDays(n) => {
                Some(week_of(now.saturating_sub(u64::from(n) * 86_400_000)))
            }
            _ => None,
        };
        let mut keys: Vec<[u8; 32]> = Vec::new();
        for l in store.content_logs() {
            let log = l.id(store.community());
            if group_of(store, state, &log) != Some(kind) {
                continue;
            }
            for id in store.display_order(&log).unwrap_or_default() {
                let Some(e) = store.get(&id) else { continue };
                if !store.status(&id).is_some_and(|s| s.is_accepted()) {
                    continue;
                }
                let f = e.entry();
                let allowed = match policy {
                    HistoryPolicy::Everything => true,
                    HistoryPolicy::FromJoin => match joined {
                        None => true,
                        Some(n) => view.closure(&f.auth_heads).contains(n),
                    },
                    HistoryPolicy::LastDays(_) => cutoff.is_some_and(|c| week_of(f.ts) >= c),
                };
                if !allowed {
                    continue;
                }
                if let Some(k) = self.key_for(store, e)
                    && !keys.contains(&k)
                {
                    keys.push(k);
                }
            }
        }
        keys
    }

    /// Under "from join", the period keys that would open something
    /// `identity` was shut out of when it was sent: an entry in this
    /// channel written while the channel was restricted without them,
    /// though they were a member. (A channel restricted, then opened
    /// again: they come back like someone joining it now, keeping only
    /// what they already had.) The same goes for what was written while
    /// they were removed from the community, if they came back (spike 10),
    /// however they came back: a ban that counts for nothing any more did
    /// keep them out while it counted. So this goes by what was known when
    /// an entry was written as well as by what is known now.
    /// A key opens its whole period, so one such entry withholds the key,
    /// the current-period key included.
    fn shut_out_keys(
        &self,
        store: &CommunityStore,
        view: &MembershipView,
        state: &CommunityState,
        kind: GroupKind,
        identity: &IdentityId,
    ) -> Vec<[u8; 32]> {
        let GroupKind::Channel(channel) = kind else {
            return Vec::new();
        };
        // An agent is read by whoever runs it, so it was shut out whenever
        // they were, also before there was that agent.
        let runs_it = view.identities().agent_of(view.graph(), identity);
        let who: Vec<IdentityId> = [*identity].into_iter().chain(runs_it).collect();
        // `was_in`: whether that one of them had been let in by then. (Not
        // in yet, like a newcomer, or put out?)
        let shut_out = |then: &CommunityState, was_in: &dyn Fn(usize) -> bool| {
            let mut all = who.iter().enumerate();
            let put_out = all.any(|(n, who)| !then.is_member(who) && was_in(n));
            let left_out = matches!(
                then.readers(&channel),
                Some(Readers::Restricted(list)) if !list.contains(identity)
            );
            put_out || (left_out && then.is_member(identity))
        };
        let mut keys: Vec<[u8; 32]> = Vec::new();
        let adds: Vec<Vec<usize>> = who.iter().map(|w| adds_of(view, w)).collect();
        let entries: Vec<&SignedEntry> = store
            .content_logs()
            .iter()
            .map(|l| l.id(store.community()))
            .filter(|log| group_of(store, state, log) == Some(kind))
            .flat_map(|log| store.display_order(&log).unwrap_or_default())
            .filter_map(|id| store.get(&id))
            .collect();
        // Without one of these nobody can have been shut out, whatever was
        // known, nor before anybody had let them in. (So nothing has to be
        // judged again for a newcomer: what others did can't cost them keys.)
        let could = puts_out(view, &who, &channel);
        let came = lets_in(view, &who);
        let can_be_out = |past: &BitSet| {
            could.iter().any(|n| past.contains(*n))
                && (who.contains(&view.owner()) || came.iter().any(|n| past.contains(*n)))
        };
        let heads: BTreeSet<&[EntryId]> =
            entries.iter().map(|e| &e.entry().auth_heads[..]).collect();
        let mut points: Vec<_> = heads
            .into_iter()
            .map(|heads| (view.closure(heads), heads))
            .filter(|(past, _)| can_be_out(past))
            .map(|(past, heads)| (past.len(), heads))
            .collect();
        // From small to large, or what was known then takes long to say:
        // somebody can cite old points in any order.
        points.sort_unstable();
        let mut known = Then::new(view, self.cfg.most_judged);
        let mut hidden: BTreeSet<&[EntryId]> = BTreeSet::new();
        for (_, heads) in points {
            let was_in = |n: usize| {
                let past = view.closure(heads);
                adds[n].iter().any(|a| past.contains(*a))
            };
            let out = shut_out(&view.state_at(heads), &was_in)
                || match known.otherwise(heads) {
                    Past::AsNow => false,
                    Past::Other(then) => {
                        shut_out(&then.state(), &|n| !adds_of(then, &who[n]).is_empty())
                    }
                    // Rather a key too few than one too many.
                    Past::TooMuch => true,
                };
            if out {
                hidden.insert(heads);
            }
        }
        for e in entries {
            if hidden.contains(&e.entry().auth_heads[..])
                && let Some(k) = self.key_for(store, e)
                && !keys.contains(&k)
            {
                keys.push(k);
            }
        }
        keys
    }

    fn open_grants(&mut self, store: &CommunityStore, log: &KeyLog) {
        let mine: Vec<_> = log
            .grants
            .values()
            .filter(|g| g.device == self.device && !self.done_grants.contains(&g.id))
            .cloned()
            .collect();
        for gr in mine {
            self.done_grants.insert(gr.id);
            self.dirty = true;
            let Some(kp) = log
                .kps
                .get(&self.device)
                .and_then(|v| v.iter().find(|r| r.entry == gr.key_package))
            else {
                continue;
            };
            let Some(my) = self.kps.iter().find(|k| k.bytes == kp.bytes) else {
                continue;
            };
            let sealed = store.get(&gr.id).map(SignedEntry::entry);
            let sealed = sealed.and_then(|e| Body::decode(e.kind, &e.body).ok());
            let Some(Body::HistoryGrant(sealed)) = sealed else {
                continue;
            };
            let info = grant_info(&self.community, &gr.group, &self.device);
            let Ok(plain) = mls::hpke_open(
                &self.crypto,
                &my.private,
                &info,
                &grant_aad(&gr.key_package),
                &sealed.kem_output,
                &sealed.ciphertext,
            ) else {
                continue;
            };
            if let Ok(keys) = decode_keys(&plain) {
                self.keys_changed += 1;
                for k in keys {
                    self.history.insert(key_id(&k), k);
                }
            }
        }
    }

    /// The computer's clock says `now`. If it had leapt ahead for a moment,
    /// what was dated meanwhile gets the time from before: otherwise it
    /// would stay that much longer, what is set aside from now on would be
    /// the oldest, and the first to go, and what waits a few seconds would
    /// wait that long.
    fn tell_clock(&mut self, now: u64) {
        self.clock.tell(now);
        if self.clock.outdates(&self.clock_saved) {
            self.clock_saved = self.clock.clone();
        }
        let at = self.clock.count();
        let copies = self.groups.values_mut().flat_map(|l| &mut l.snapshots);
        let copies = copies.map(|(_, s)| s).chain(self.aside.values_mut());
        for s in copies.filter(|s| s.taken_at > at) {
            // (Just before, so that what this step sets aside is newer.)
            s.taken_at = at.saturating_sub(1);
            s.saved = false;
            self.dirty = true;
        }
        for s in &mut self.secrets {
            if s.created_at > at || s.orphaned_at.is_some_and(|t| t > at) {
                s.created_at = s.created_at.min(at);
                s.orphaned_at = s.orphaned_at.map(|t| t.min(at));
                self.dirty = true;
            }
        }
        let waiting = self.first_seen.values_mut();
        let waiting = waiting.chain(self.need_since.values_mut());
        for since in waiting.chain(&mut self.whole_since) {
            *since = at.min(*since);
        }
    }

    /// Deletes what was only kept for a fork, after 72 hours.
    ///
    /// One copy per group may stay longer: the one from before the first
    /// Commit on this device's chain that the first server hasn't ordered,
    /// and with it those from before each later Commit of its own.
    /// Another may still win there. Without a connection the apps of the
    /// owner and of admins order Commits of their own, week after week. If
    /// the server has others for the same slots, they win, and the way back
    /// is that copy. (Joining anew isn't: the Welcome is for a key package
    /// that may be gone long since, and nobody adds a device whose leaf is
    /// still there.)
    ///
    /// And the secrets of a lost branch stay while there is something of
    /// this device's to seal again with them, though not for ever.
    fn expire(
        &mut self,
        store: &CommunityStore,
        state: &CommunityState,
        by_server: &BTreeMap<EntryId, usize>,
        now: u64,
    ) {
        let over = |s: &SecretRec, ms: u64| {
            let since = s.orphaned_at;
            since.is_some_and(|t| now >= t.saturating_add(ms))
        };
        let before = self.secrets.len();
        if self.secrets.iter().any(|s| over(s, FORK_WINDOW_MS)) {
            let due: BTreeSet<GroupRef> = self
                .reposts_due(store)
                .iter()
                .filter_map(|r| group_of(store, state, &r.log))
                .map(|k| k.group_ref(&self.community))
                .collect();
            self.secrets.retain(|s| {
                let keep = due.contains(&s.group) && !over(s, REPOST_WINDOW_MS);
                keep || !over(s, FORK_WINDOW_MS)
            });
        }
        let mut changed = before != self.secrets.len();
        self.keys_changed += u64::from(changed);
        let old = |s: &Snap| now >= s.taken_at.saturating_add(FORK_WINDOW_MS);
        let n = self.aside.len();
        self.aside.retain(|_, s| !old(s));
        changed |= n != self.aside.len();
        for l in self.groups.values_mut() {
            if !l.snapshots.values().any(old) {
                continue;
            }
            let stay = way_back(by_server, l);
            // From there on, those from before each Commit of its own too:
            // openmls can't apply one again, except from just such a copy.
            // So the device can go back to any slot.
            let own = |i: usize, s: &Snap| stay.is_some_and(|f| i > f) && s.pending.is_some();
            let n = l.snapshots.len();
            l.snapshots
                .retain(|i, s| !old(s) || Some(*i) == stay || own(*i, s));
            // One a week, each as large as the group: not for ever. The
            // first is the way back if the server went on by itself, the
            // newest if it took all but the last of what was made here.
            let mut kept: Vec<usize> = l
                .snapshots
                .iter()
                .filter(|(_, s)| old(s))
                .map(|(i, _)| *i)
                .collect();
            while kept.len() > OLD_COPIES {
                l.snapshots.remove(&kept.remove(OLD_COPIES / 2));
            }
            changed |= n != l.snapshots.len();
        }
        // Somebody who was put out needs no more than the way back.
        self.groups
            .retain(|_, l| l.group.is_active() || !l.snapshots.is_empty());
        if changed {
            self.dirty = true;
            self.forgot_key = true;
        }
    }

    // ------------------------------------------------------------------
    // Sealing and opening
    // ------------------------------------------------------------------

    /// Whether this device may seal a message to `log` now (§7.4: never to
    /// an epoch that still holds a removed leaf).
    pub fn sendable(
        &self,
        store: &CommunityStore,
        log: &LogId,
    ) -> Result<(GroupRef, u64), Blocked> {
        self.sendable_about(store, log, None)
    }

    /// [`Engine::sendable`] for `body`: an agent may have to wait for a
    /// person because of what it writes about.
    pub fn sendable_body(
        &self,
        store: &CommunityStore,
        log: &LogId,
        body: &Body,
    ) -> Result<(GroupRef, u64), Blocked> {
        self.sendable_about(store, log, target_of(body))
    }

    fn sendable_about(
        &self,
        store: &CommunityStore,
        log: &LogId,
        target: Option<&EntryId>,
    ) -> Result<(GroupRef, u64), Blocked> {
        let view = store.membership();
        let state = view.state();
        let kind = group_of(store, &state, log).ok_or(Blocked::UnknownLog)?;
        let g = kind.group_ref(&self.community);
        let spec = desired(view, &state).remove(&kind).unwrap_or_default();
        let me = Leaf {
            identity: self.me,
            device: self.device,
        };
        if !spec.leaves.contains(&me) {
            return Err(Blocked::NotAllowed);
        }
        if store.log_status() != LogStatus::Ok {
            return Err(Blocked::NeedsUpdate);
        }
        let l = self.member_of(&g).ok_or(match self.lost.contains(&kind) {
            true => Blocked::KeysLost,
            false => Blocked::NotInGroup,
        })?;
        let chain = self.heads.get(&g).ok_or(Blocked::NotCurrent)?;
        if l.applied != *chain || l.applied.is_empty() || store.too_scattered() {
            return Err(Blocked::NotCurrent);
        }
        let clean = mls::members(&self.community, &l.group)
            .iter()
            .all(|(_, lf)| lf.is_some_and(|lf| spec.leaves.contains(&lf)));
        if !clean {
            return Err(Blocked::PendingRemoval);
        }
        if self.is_agent(view) && store.cite_as_agent(log, &self.device, target).is_none() {
            return Err(Blocked::AgentsInARow);
        }
        Ok((g, l.group.epoch().as_u64()))
    }

    fn is_agent(&self, view: &MembershipView) -> bool {
        let agent = view.identities().agent_of(view.graph(), &self.me);
        agent.is_some()
    }

    /// A sealed content entry in `log`, or why not now.
    #[allow(clippy::too_many_arguments)]
    pub fn seal_entry(
        &self,
        store: &CommunityStore,
        key: &SigningKey,
        author: IdentityId,
        seq: u64,
        log: LogId,
        body: &Body,
        ts: u64,
    ) -> Result<SignedEntry, Blocked> {
        self.seal(store, key, author, seq, log, body, None, ts)
    }

    /// A re-post (see [`Engine::reposts_due`]) sealed on the current
    /// branch, or why not now.
    pub fn seal_repost(
        &self,
        store: &CommunityStore,
        key: &SigningKey,
        seq: u64,
        r: &Repost,
        ts: u64,
    ) -> Result<SignedEntry, Blocked> {
        self.seal(store, key, self.me, seq, r.log, &r.body, Some(r.origin), ts)
    }

    #[allow(clippy::too_many_arguments)]
    fn seal(
        &self,
        store: &CommunityStore,
        key: &SigningKey,
        author: IdentityId,
        seq: u64,
        log: LogId,
        body: &Body,
        origin: Option<EntryId>,
        ts: u64,
    ) -> Result<SignedEntry, Blocked> {
        let (g, epoch) = self.sendable_body(store, &log, body)?;
        let parents = if self.is_agent(store.membership()) {
            store
                .cite_as_agent(&log, &key.public(), target_of(body))
                .ok_or(Blocked::AgentsInARow)?
        } else {
            store.cite(&log, &key.public(), target_of(body))
        };
        let branch = self
            .heads
            .get(&g)
            .and_then(|c| c.last())
            .copied()
            .ok_or(Blocked::NotCurrent)?;
        let secret = self
            .secrets
            .iter()
            .find(|s| s.group == g && s.epoch == epoch && s.branch == branch)
            .ok_or(Blocked::NotCurrent)?;
        let channel = store.channel_of(&log).ok_or(Blocked::UnknownLog)?;
        let k = period_key(&secret.secret, &channel, week_of(ts));
        let c = store.community();
        let h = SealHeader {
            community: c,
            log,
            kind: body.kind(),
            author,
            device: key.public(),
            seq,
            epoch,
        };
        // Spike 9: a deletion of a message with files names that message in
        // the clear, so the server can delete the files.
        let deletes = match body {
            Body::Delete(d) => store
                .get(&d.target)
                .and_then(|t| match file_refs(t.entry()) {
                    Some(FileRefs::Uses { first, .. }) => Some(first.unwrap_or(d.target)),
                    _ => None,
                }),
            _ => None,
        };
        let sealed = seal_body(&k, &h, body, origin, deletes).map_err(|_| Blocked::NotCurrent)?;
        Ok(Entry {
            community: c,
            log,
            kind: body.kind(),
            author,
            seq,
            parents,
            auth_heads: store.heads(&c),
            ts,
            alg: AlgIds {
                aead: AeadAlg::XChaCha20Poly1305,
                ..AlgIds::default()
            },
            epoch: Some(epoch),
            body: sealed,
            ..Entry::default()
        }
        .sign(key))
    }

    /// The period key for a sealed entry, if this device has it.
    pub fn key_for(&self, store: &CommunityStore, e: &SignedEntry) -> Option<[u8; 32]> {
        self.key_source(store, e).map(|(k, _)| k)
    }

    /// The period key for a sealed entry and whether it is live (from a
    /// grant or a secret on the current branch) rather than only from a
    /// losing branch's secret.
    fn key_source(&self, store: &CommunityStore, e: &SignedEntry) -> Option<([u8; 32], bool)> {
        let (h, s) = sealed_of(e)?;
        if let Some(k) = self.history.get(&s.key_id) {
            return Some((*k, true));
        }
        let channel = store.channel_of(&h.log)?;
        let week = week_of(e.entry().ts);
        self.secrets
            .iter()
            .filter(|r| r.epoch == h.epoch)
            .map(|r| {
                (
                    period_key(&r.secret, &channel, week),
                    r.orphaned_at.is_none(),
                )
            })
            .filter(|(k, _)| key_id(k) == s.key_id)
            // The same Commit may have been published twice, and one of the
            // two entries lost: the secret is there for both, and it counts.
            .max_by_key(|(_, live)| *live)
    }

    /// Opens a sealed entry's body, if this device has the key.
    pub fn open(&self, store: &CommunityStore, e: &SignedEntry) -> Option<Opened> {
        let (h, s) = sealed_of(e)?;
        let k = self.key_for(store, e)?;
        open_body(&k, &h, &s)
    }

    /// This device's entries that were sealed on the losing side of a
    /// split brain and not yet sealed again on the current branch, in
    /// display order (decided 21 Dec 2026). The caller seals each
    /// with [`Engine::seal_repost`] once the log is sendable; a re-post
    /// carries the message's first entry as its `origin`, so readers show
    /// it once (`pooch_log::views`). Only this device re-posts its own
    /// entries, while it still holds the losing branch's secret (72 h).
    pub fn reposts_due(&self, store: &CommunityStore) -> Vec<Repost> {
        let lost: BTreeSet<GroupRef> = self
            .secrets
            .iter()
            .filter(|s| s.orphaned_at.is_some())
            .map(|s| s.group)
            .collect();
        if lost.is_empty() {
            return Vec::new();
        }
        let state = store.membership().state();
        let c = store.community();
        let mut due: Vec<Repost> = Vec::new();
        let mut covered: BTreeSet<EntryId> = BTreeSet::new();
        for l in store.content_logs() {
            let log = l.id(c);
            if !group_of(store, &state, &log).is_some_and(|k| lost.contains(&k.group_ref(&c))) {
                continue;
            }
            for id in store.display_order(&log).unwrap_or_default() {
                let Some(e) = store.get(&id) else { continue };
                let f = e.entry();
                if f.author != self.me
                    || f.device != self.device
                    || !store.status(&id).is_some_and(|s| s.is_accepted())
                {
                    continue;
                }
                let Some((h, s)) = sealed_of(e) else { continue };
                let Some((k, live)) = self.key_source(store, e) else {
                    continue;
                };
                let Some(o) = open_body(&k, &h, &s) else {
                    continue;
                };
                let origin = o.origin.unwrap_or(id);
                if live {
                    covered.insert(origin);
                } else if !due.iter().any(|r| r.origin == origin) {
                    due.push(Repost {
                        log,
                        body: o.body,
                        origin,
                    });
                }
            }
        }
        due.retain(|r| !covered.contains(&r.origin));
        due
    }

    /// Adversarial test hook: a Commit from this device removing `remove`
    /// from the group, whatever the membership log says, claiming
    /// `epoch` (default: the current one). The local group is left as it
    /// was. A real client never does this; the scenario tests use it to
    /// show honest members refuse such a Commit.
    #[doc(hidden)]
    pub fn adversarial_commit(
        &mut self,
        kind: GroupKind,
        key: &SigningKey,
        remove: &[Leaf],
        epoch: Option<u64>,
        prev: Option<Option<EntryId>>,
    ) -> Option<Body> {
        let g = kind.group_ref(&self.community);
        let chain = self.heads.get(&g).cloned().unwrap_or_default();
        let l = self.groups.get_mut(&g)?;
        let idx: Vec<LeafNodeIndex> = mls::members(&self.community, &l.group)
            .into_iter()
            .filter(|(_, lf)| lf.is_some_and(|lf| remove.contains(&lf)))
            .map(|(i, _)| i)
            .collect();
        let prov = Prov {
            crypto: &self.crypto,
            storage: &l.storage,
        };
        let (commit, _) = mls::commit(&mut l.group, &prov, key, Vec::new(), idx).ok()?;
        let _ = l.group.clear_pending_commit(&l.storage);
        let current = l.group.epoch().as_u64();
        Some(Body::MlsCommit(MlsCommit {
            group: g,
            epoch: epoch.unwrap_or(current),
            prev: prev.unwrap_or(chain.last().copied()),
            commit: Blob::Inline(commit),
            welcome: None,
        }))
    }

    /// A one-line account of a group's head slot, for failure messages
    /// and `pooch doctor`.
    pub fn describe(&self, store: &CommunityStore, kind: GroupKind) -> String {
        let g = kind.group_ref(&self.community);
        let log = KeyLog::read(store);
        let chain = self.heads.get(&g).cloned().unwrap_or_default();
        let slot = (g, chain.len() as u64, chain.last().copied());
        let view = store.membership();
        let seqs = sequencers(view, &view.state());
        let ranked = log.ranked(&slot, &seqs);
        let cands: Vec<String> = log
            .candidates(&slot)
            .iter()
            .map(|c| {
                let by = log
                    .commits
                    .get(c)
                    .map(|r| r.author.to_hex()[..6].to_string())
                    .unwrap_or_default();
                format!(
                    "{}by{}{}{}",
                    &c.to_hex()[..6],
                    by,
                    if self.invalid.contains(c) {
                        ":invalid"
                    } else {
                        ""
                    },
                    ranked
                        .iter()
                        .find(|(_, x)| x == c)
                        .map(|(p, _)| format!(":ordered@{p}"))
                        .unwrap_or_default()
                )
            })
            .collect();
        let pending = self
            .groups
            .get(&g)
            .and_then(|l| l.pending.as_ref())
            .map(|p| (p.epoch, p.prev.map(|x| x.to_hex()[..6].to_string())));
        let applied = self.groups.get(&g).map(|l| l.applied.len());
        let mine: Vec<String> = log
            .commits
            .values()
            .filter(|r| r.author == self.me && r.group == g)
            .map(|r| format!("{}@{}", &r.id.to_hex()[..6], r.epoch))
            .collect();
        let head = chain.last().map(|x| x.to_hex()[..6].to_string());
        format!(
            "me={} pos={:?} head={head:?} applied={applied:?} pending={pending:?} mine={mine:?} slot_cands={cands:?}",
            &self.me.to_hex()[..6],
            self.position(&g, &chain)
        )
    }

    // ------------------------------------------------------------------
    // Inspection (tests, doctor)
    // ------------------------------------------------------------------

    /// The group's epoch here, if this device is in it.
    pub fn epoch(&self, kind: GroupKind) -> Option<u64> {
        let g = kind.group_ref(&self.community);
        self.member_of(&g).map(|l| l.group.epoch().as_u64())
    }

    /// The groups that this device is in and has no keys for, as far as the
    /// log says: one of its own Commits counts there, or somebody let it in,
    /// and the private half of that is gone (the file was damaged, or is an
    /// older one). It can't go on from there, and nobody else adds a device
    /// whose leaf is still in the group. It seals nothing, proposes nothing,
    /// and otherwise is like a device that isn't in the group. If it is put
    /// out and let in again, all is well.
    pub fn lost(&self) -> &BTreeSet<GroupKind> {
        &self.lost
    }

    /// The group's state here, if this device is in it (and it isn't just
    /// kept from before it was put out, or made here and not in use).
    fn member_of(&self, g: &GroupRef) -> Option<&Local> {
        let l = self.groups.get(g)?;
        (l.group.is_active() && !l.applied.is_empty()).then_some(l)
    }

    /// The group's chain as last followed.
    pub fn chain(&self, kind: GroupKind) -> Vec<EntryId> {
        let g = kind.group_ref(&self.community);
        self.heads.get(&g).cloned().unwrap_or_default()
    }

    /// The group's current MLS leaves here.
    pub fn leaves(&self, kind: GroupKind) -> Vec<Leaf> {
        let g = kind.group_ref(&self.community);
        self.member_of(&g)
            .map(|l| {
                mls::members(&self.community, &l.group)
                    .into_iter()
                    .filter_map(|(_, l)| l)
                    .collect()
            })
            .unwrap_or_default()
    }

    /// Number of period secrets held (live and orphaned).
    pub fn secret_count(&self) -> (usize, usize) {
        let orphaned = self
            .secrets
            .iter()
            .filter(|s| s.orphaned_at.is_some())
            .count();
        (self.secrets.len() - orphaned, orphaned)
    }

    /// Changes whenever this device can open other messages than before
    /// (spike 11). Compare for equality only.
    pub fn keys_changed(&self) -> u64 {
        self.keys_changed
    }

    /// How often this engine has checked the signatures of a published key
    /// package (tests).
    #[doc(hidden)]
    pub fn packages_checked(&self) -> u64 {
        self.checked
    }

    /// How often this engine has opened a Welcome to see whom it is for
    /// (tests).
    #[doc(hidden)]
    pub fn welcomes_opened(&self) -> u64 {
        self.opened
    }

    /// How often this engine has put a Commit together to look at it
    /// (tests).
    #[doc(hidden)]
    pub fn commits_read(&self) -> u64 {
        self.put_together
    }

    /// How many bytes of entries this engine holds besides the store
    /// (tests).
    #[doc(hidden)]
    pub fn held(&self) -> usize {
        let names = self.welcomes.values().map(|w| w.len() * 32);
        self.kept.held() + names.sum::<usize>()
    }

    /// Where in memory the saved values of this engine's groups are, and how
    /// long each is (tests: to count those that are held once only once).
    #[doc(hidden)]
    pub fn addresses(&self) -> BTreeMap<usize, usize> {
        let copies = self.groups.values().flat_map(|l| l.snapshots.values());
        let copies = copies.chain(self.aside.values()).map(|s| s.map.clone());
        let live = self.groups.values().map(|l| l.storage.snapshot());
        // (All at the same time, so that no address comes twice by chance.)
        let all: Vec<StoreMap> = copies.chain(live).collect();
        let all = all.iter().flat_map(StoreMap::values);
        all.map(|v| (v.as_ptr() as usize, v.len())).collect()
    }

    /// The slots for which this device has a copy of the group (tests).
    #[doc(hidden)]
    pub fn copies(&self, kind: GroupKind) -> Vec<usize> {
        let l = self.groups.get(&kind.group_ref(&self.community));
        l.map(|l| l.snapshots.keys().copied().collect())
            .unwrap_or_default()
    }

    /// How often this engine has worked out an old state of the community
    /// (tests).
    #[doc(hidden)]
    pub fn states_worked_out(&self) -> u64 {
        self.worked_out
    }

    /// How many entries of the key log this engine has read (tests).
    #[doc(hidden)]
    pub fn entries_read(&self) -> u64 {
        self.kept.entries_read()
    }

    /// How many steps this engine has taken and not left out (tests).
    #[doc(hidden)]
    pub fn steps_run(&self) -> u64 {
        self.steps_run
    }

    /// Number of history keys received.
    pub fn history_key_count(&self) -> usize {
        self.history.len()
    }
}

fn order(rec: &CommitRec) -> Body {
    Body::MlsOrder(MlsOrder {
        group: rec.group,
        epoch: rec.epoch,
        commit: rec.id,
    })
}

/// The membership-log node where `identity` was last (effectively) added;
/// `None` for the owner. Last, not first: someone who was removed and came
/// back (spike 10) joined when they came back.
fn joined_node(view: &MembershipView, identity: &IdentityId) -> Option<usize> {
    adds_of(view, identity).last().copied()
}

/// Every entry that can have shut the first of `who` out of the channel,
/// whether it counts or not: bans and removals of any of them, and lists of
/// readers without the first.
fn puts_out(view: &MembershipView, who: &[IdentityId], channel: &EntryId) -> Vec<usize> {
    let can = |e: &SignedEntry| match Body::decode(e.entry().kind, &e.entry().body) {
        Ok(Body::Ban(b)) => who.contains(&b.target),
        Ok(Body::MemberRemove(b)) => who.contains(&b.target),
        Ok(Body::ChannelMembers(b)) => {
            b.channel == *channel && b.members.is_some_and(|m| !m.contains(&who[0]))
        }
        _ => false,
    };
    let all = view.entries().iter().enumerate();
    all.filter(|(_, e)| can(e)).map(|(n, _)| n).collect()
}

/// Every `member_add` of one of `who`, whether it counts or not.
fn lets_in(view: &MembershipView, who: &[IdentityId]) -> Vec<usize> {
    let can = |e: &SignedEntry| {
        let body = Body::decode(e.entry().kind, &e.entry().body);
        matches!(body, Ok(Body::MemberAdd(b)) if who.contains(&b.identity))
    };
    let all = view.entries().iter().enumerate();
    all.filter(|(_, e)| can(e)).map(|(n, _)| n).collect()
}

/// Every effective add of `identity`, in topological order. Empty for the
/// owner.
fn adds_of(view: &MembershipView, identity: &IdentityId) -> Vec<usize> {
    if *identity == view.owner() {
        return Vec::new();
    }
    let g = view.graph();
    let mut order = g.topo_order_by(|i| g.id(i));
    order.retain(|&n| {
        let e = &view.entries()[n];
        view.is_effective(&e.id())
            && matches!(
                Body::decode(e.entry().kind, &e.entry().body),
                Ok(Body::MemberAdd(ref b)) if b.identity == *identity
            )
    });
    order
}

/// The entry in the same log that `body` is about, if any: it counts only
/// with that one in its past.
fn target_of(body: &Body) -> Option<&EntryId> {
    match body {
        Body::Edit(b) => Some(&b.target),
        Body::Delete(b) => Some(&b.target),
        Body::React(b) => Some(&b.target),
        Body::ThreadOpen(b) => Some(&b.root),
        Body::ApprovalResponse(b) => Some(&b.request),
        Body::Message(b) => b.reply_to.as_ref(),
        _ => None,
    }
}

/// A key-log entry by `key` on top of the store's key-log heads, citing
/// the current membership heads.
pub fn key_entry(
    store: &CommunityStore,
    key: &SigningKey,
    author: IdentityId,
    seq: u64,
    body: &Body,
    ts: u64,
) -> SignedEntry {
    let c = store.community();
    key_entry_raw(
        c,
        key,
        author,
        seq,
        store.cite(&store.key_log(), &key.public(), None),
        store.heads(&c),
        body,
        ts,
    )
}

/// A key-log entry with explicit parents and `auth_heads` (a joiner's key
/// package cites only its own identity genesis).
#[allow(clippy::too_many_arguments)]
pub fn key_entry_raw(
    community: CommunityId,
    key: &SigningKey,
    author: IdentityId,
    seq: u64,
    parents: Vec<EntryId>,
    auth_heads: Vec<EntryId>,
    body: &Body,
    ts: u64,
) -> SignedEntry {
    Entry {
        community,
        log: pooch_wire::envelope::key_log_id(&community),
        kind: body.kind(),
        author,
        seq,
        parents,
        auth_heads,
        ts,
        body: body.encode(),
        ..Entry::default()
    }
    .sign(key)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn it_remembers_no_more_key_packages_than_the_log_has() {
        let id = |n: u8| pooch_wire::Hash([n; 32]);
        let key = SigningKey::from_seed([1; 32]);
        let mut e = Engine::new(id(1), id(2), &key, Config::default()).unwrap();
        let mut log = KeyLog::default();
        let rec = |n: u8| KpRec {
            entry: id(n),
            identity: id(2),
            device: key.public(),
            bytes: vec![n],
        };
        log.kps.insert(key.public(), (10..15).map(rec).collect());
        e.look_at_packages(&log, &key.public());
        e.look_at_packages(&log, &key.public());
        assert_eq!((e.packages.len(), e.checked), (5, 5));
        log.kps.insert(key.public(), vec![rec(12)]);
        e.forget_what_is_gone(&log);
        assert_eq!(e.packages.keys().collect::<Vec<_>>(), [&id(12)]);
        e.looks.insert(id(20), false);
        e.forget_what_is_gone(&log);
        assert!(e.looks.is_empty());
        e.welcomes.insert(id(20), Vec::new());
        e.forget_what_is_gone(&log);
        assert!(e.welcomes.is_empty());
    }

    /// The clock was a year ahead when four states were set aside. Then it
    /// is right again, and a fifth comes: that one stays.
    #[test]
    fn what_was_set_aside_by_a_wrong_clock_takes_no_place() {
        let id = |n: u8| pooch_wire::Hash([n; 32]);
        let key = SigningKey::from_seed([1; 32]);
        let state = |n: u8| Snap {
            map: StoreMap::new(),
            taken_at: 0,
            pending: Some(Pending {
                epoch: u64::from(n),
                prev: None,
                commit: vec![n],
                welcome: None,
            }),
            saved: true,
        };
        let now = 1_800_000_000_000;
        // At once, after a while, and with a clock that had said something
        // before.
        for says in [&[52][..], &[52, 53], &[0, 52]] {
            let mut e = Engine::new(id(1), id(2), &key, Config::default()).unwrap();
            for weeks in says {
                e.tell_clock(now + weeks * WEEK_MS);
            }
            e.set_aside(&id(3), (1..=4).map(state).collect(), e.clock.count());
            e.tell_clock(now);
            let at = e.clock.count();
            e.set_aside(&id(3), vec![state(5)], at);
            let there: Vec<_> = e.aside.values().flat_map(|s| &s.pending).collect();
            let mut there: Vec<u64> = there.iter().map(|p| p.epoch).collect();
            there.sort();
            assert_eq!(there, [1, 2, 3, 5]);
            assert!(e.aside.values().all(|s| s.taken_at <= at && !s.saved));
        }
    }
}
