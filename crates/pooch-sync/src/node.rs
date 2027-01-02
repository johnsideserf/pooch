//! The sync node: a sans-IO state machine for §5.5.
//!
//! [`SyncNode`] owns a [`CommunityStore`] and turns transport events into
//! outgoing frames. It never does I/O and never reads a clock: the caller
//! feeds it [`TransportEvent`]s, calls [`SyncNode::tick`] with a logical
//! time, and drains [`Output`]s. That is what lets the simulator run many
//! nodes deterministically, and lets the Iroh driver run the same code.
//!
//! ## Protocol, in short
//!
//! 1. On connect both sides send `Hello` (community, role, Direct flag),
//!    and resend it every `hello_every` ticks until the other side has
//!    sent something else (which it only does after receiving ours).
//! 2. After `Hello` both send `Heads` for every log, split across frames.
//! 3. Heads we lack become **missing** entries. Missing entries are fetched
//!    with `Want { req, ids, have, max_entries }`, preferring the server
//!    when it has advertised them. The responder answers with `Entries`
//!    frames (dependencies first, ancestors not in the causal past of
//!    `have`, at most `max_entries`, each frame within budget) and `Done`.
//! 4. Received entries go through `pooch-log` validation (an entry we
//!    already hold is recognised by its hash and skipped before the
//!    signature check). An entry whose parents are missing is **parked**
//!    and its dependencies become missing in turn ("fetch ancestors").
//! 5. When our heads change we announce them; every `anti_entropy_every`
//!    ticks we send all heads again, which also repairs lost frames.
//!    Requests time out and are retried; nothing depends on delivery or
//!    order. A reconnect starts again from step 1 with the store intact,
//!    which is all "resume" needs.
//!
//! ## Fork detection
//!
//! The server signs a [`HeadsStatement`] (its heads for every log, with an
//! increasing `seq`) whenever its heads change, and sends it to members.
//! Members gossip the statements they receive to the Direct members they
//! are connected to, and check every pair of neighbouring statements: two
//! different statements with one `seq`, or a later statement whose heads
//! do not include an earlier head in their causal past, is a
//! [`ForkProof`], gossiped to everyone.
//!
//! ## Anchoring statements (spike 8)
//!
//! Statements also anchor the community's order (`pooch_log::anchor`):
//! every statement a node receives or signs goes to the store's statement
//! book, which checks that its signer is a sequencer and keeps what
//! matters. Nodes announce the IDs of the statements they keep
//! (`StatementIds`, on `Hello` and with every full heads exchange) and
//! fetch the ones they lack (`WantStatements`); new ones are forwarded to
//! ready peers. Who signs:
//!
//! - the server, every `statement_every` ticks at a quiet point (nothing
//!   missing or parked), or after `statement_quiet_max` ticks regardless;
//! - an owner or admin member with a [`crate::Signer`], only while it has
//!   had no server session for `admin_statement_after` ticks, or once the
//!   server's chain is proven forked, and only while it is a sequencer.
//!
//! A signer chains each statement to its own last one (`prev`), and does
//! not sign while it lacks what its last statement listed (after losing its
//! store): that would look like a rollback, i.e. a fork, to everyone.
//!
//! ## Bounds
//!
//! See [`Limits`]. A peer that sends garbage, oversized frames, invalid
//! entries, claims entries it then cannot produce, or feeds endless chains
//! of entries with missing parents is **rejected** (disconnected and refused
//! for the rest of this node's life). Minor misbehaviour (unsolicited
//! entries, message floods) costs strikes; too many strikes and the peer is
//! rejected.

use std::collections::{BTreeMap, BTreeSet, HashSet, VecDeque};
use std::sync::Arc;

use pooch_crypto::PublicKey;
use pooch_log::{CommunityStore, InsertError, LogRef, Receipt, StatementAdded, StatementChange};
use pooch_transport::{Frame, GoneReason, PeerId, TransportEvent};
use pooch_wire::body::Body;
use pooch_wire::{EntryId, Hash, IdentityId, Kind, LogClass, LogId, SignedEntry, WireError};

use crate::config::NodeConfig;
use crate::msg::{
    ENTRIES_OVERHEAD, ForkKind, ForkProof, HEADS_OVERHEAD, HeadsStatement, LogHeads, MAX_IDS,
    Message, MsgError, PER_ENTRY_OVERHEAD, Role, StatementDelta, log_heads_size, max_entry_bytes,
    signed_by,
};
use crate::parts::Parts;

/// Why a peer was rejected.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RejectReason {
    /// A frame that is not a valid message.
    Garbage(String),
    /// A frame over the transport limit.
    OversizedFrame,
    /// `Hello` for another community.
    WrongCommunity,
    /// Claimed to be the server, or the server did not say so.
    ImpostorServer,
    /// An entry that fails structural validation (bad signature, wrong
    /// community, …).
    InvalidEntry(String),
    /// Advertised or depended on an entry, then said it does not have it.
    LiedAboutHaving(EntryId),
    /// Fed us more entries with missing dependencies than allowed.
    TooManyParked,
    /// A statement that does not verify.
    BadStatement,
    /// A fork proof that does not hold.
    BadProof,
    /// Too much minor misbehaviour.
    TooManyStrikes,
    /// Passed on a recovery that no server takes (spike 17). An honest app
    /// never has one: it hands its own in and waits for the answer.
    BadRecovery(NotTaken),
}

/// Why we closed a connection.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CloseReason {
    /// The peer misbehaved and is refused from now on.
    Rejected(RejectReason),
    /// Neither side is the server and not both chose Direct.
    NotDirect,
    /// The peer speaks another sync version.
    VersionMismatch(u64),
    /// The peer was rejected earlier.
    Refused,
}

/// Something the caller must do.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Output {
    /// Send a frame.
    Send {
        /// To whom.
        to: PeerId,
        /// The frame (always within the node's frame budget).
        frame: Frame,
    },
    /// Close the connection.
    Disconnect {
        /// The peer.
        peer: PeerId,
        /// Why.
        reason: CloseReason,
    },
}

/// Why a local entry could not be added.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LocalError {
    /// The bytes are not a valid entry.
    Decode(WireError),
    /// Too large to fit in a frame; large content belongs in blobs (§9).
    TooLarge {
        /// Entry length.
        len: usize,
        /// The largest entry that syncs.
        max: usize,
    },
    /// The store refused it (including missing dependencies: local entries
    /// must build on what this node has).
    Insert(InsertError),
    /// A server doesn't take this from anybody ([`SyncNode::take_in`]).
    NotTaken(NotTaken),
}

/// Why a server doesn't take a well-formed entry. No rule about what counts,
/// and members don't ask: the history can't tell what these are about. The
/// server can, because it was there.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NotTaken {
    /// A recovery with a code that was used or replaced, or isn't this
    /// person's (spike 17).
    UsedCode,
    /// A recovery that hides something this person had done: that would
    /// look like slipped in later, and fall for everybody.
    HidesThings,
    /// The removal of a device by one that isn't the person's now. A device
    /// that was put out can pretend not to know, and would take the others
    /// with it (spike 15).
    SignerOut,
    /// The removal of a device that hasn't seen what that device did: it
    /// would all fall. Whoever means it signs it again once they have. Or a
    /// ban, removal or demotion of this server by the owner that hasn't seen
    /// what the server did. Or a list of servers that hasn't seen what was
    /// said about somebody on it.
    HasntSeen,
    /// The removal of a device that isn't the person's any more.
    OutAlready,
    /// Somebody is using this person's recovery code right now
    /// ([`SyncNode::hold`]).
    Waits,
    /// It didn't count by what its author knew
    /// (`MembershipView::counted_when_signed` in `pooch-auth`). No honest app
    /// signs such a thing. Or it says whether this server is in, and isn't by
    /// the owner (`MembershipView::only_the_owner_may`).
    NeverCounted,
    /// A list of servers that isn't this server alone. There is no second
    /// server yet, so nobody honest signs one, and a list falls later with
    /// whoever else is on it.
    OtherServer,
    /// It raises the community's level above what this server
    /// understands. The server is updated first: it has to judge what others
    /// sign. And whoever has the owner's device can't stop every app there is
    /// with a level that no version will ever reach.
    AboveOurs,
    /// What this device or person has signed or handed over lately is as much
    /// as anybody may at once ([`DEVICE_BURST`], [`WRITE_BURST`],
    /// [`KEY_BURST`]), or the person left too many loose ends
    /// ([`LOOSE_ENDS`]). It is taken later.
    TooMuch,
    /// The first entry in a log, by somebody who has started as many as they
    /// may ([`pooch_log::LogLimits`]). Everything else of theirs is taken.
    NoRoom,
}

// How much one person may add to each kind of log. All of it
// stays for good, on the server and on every member's devices. It is counted
// in points that come back with time.
//
// **Who pays:** whoever brings an entry, and the device that signed it. The
// person whose name is on it only if that device is theirs now: somebody who
// has the key of a removed one can go on signing with it as if from before.
// Of each person's points one device gets half at most, and half of what
// comes back, so that a stolen one leaves the others something.

// The membership history: one point per entry, and one more for every 4 KiB.
// Every device works all of it out again with each new entry, and whoever
// removes a device has to have seen what it did.

/// What one device can add at once. Weeks offline, or an admin who sets up
/// a large community by hand, come to a few hundred at most: people who join
/// are let in by the server, whose entries are free.
pub const DEVICE_BURST: u64 = 500;
/// What all devices of one person can add at once.
pub const PERSON_BURST: u64 = 2 * DEVICE_BURST;
/// Ticks (20 minutes) until a device gets one point back; a person gets one
/// in half that time, 144 a day. Honest people change a few things a day.
pub const POINT_EVERY: u64 = 24_000;
/// How often one person who was let in can recover at once, or replace their
/// code, whatever else has been used up: a thief who has a stolen device
/// sign all it may mustn't hold up the recovery that puts it out. Nobody but
/// whoever has the person's code can use these up. Each recovery names a new
/// code, so
/// without a limit one person could go on for ever. Beyond these they cost
/// the person's points like everything else.
pub const RECOVERIES: u64 = 10;
/// Ticks (2.4 hours) until one of these is back: ten a day.
pub const RECOVERY_EVERY: u64 = 172_800;
/// Ticks (30 s) for which nothing of one kind is fetched from somebody who
/// has sent too much of it. What they have waits there, and they say again
/// and again that they have it. The other kinds go on: a ban doesn't wait
/// for messages.
const PAUSE: u64 = 600;

// What people and agents write: messages, edits, reactions, tasks and
// threads. (Files have limits of their own.) One point per entry, one more
// for every full KiB, one for every four entries it cites, and THREAD_POINTS
// more for a thread, whose log is in every list of logs from then on.

/// What one person can write at once, one device half of it: what they wrote
/// in weeks offline, or an agent that brings a history along.
pub const WRITE_BURST: u64 = 25_000;
/// Ticks (0.5 s) until a person gets one of these points back. For one
/// device that is one a second, as much as an agent uses that posts a line
/// of a build log every second. Whoever never stops comes to 2 KiB a
/// second, 170 MiB a day.
pub const WRITE_EVERY: u64 = 10;
/// Points for a new thread, beside those for its entry.
pub const THREAD_POINTS: u64 = 20;
/// Points for an entry that its author wasn't allowed to write, and for any
/// other for which an old state of the community had to be worked out.
const REFUSED_POINTS: u64 = 50;

// The key log, by the same points. Nobody sees what is in it, and nothing in
// it can be deleted, so it has a small allowance of its own.

/// What one person can add to the key log at once. A device publishes one
/// key package, and one commit for each of its DMs when somebody in it adds
/// or removes a device, and once a week. While the server is slow, an
/// admin's device may do it for the channels too. Somebody who joins and
/// opens a DM costs the other one's device 8 points: with 100 of them in an
/// hour that is 800, a sixth of what one device has.
pub const KEY_BURST: u64 = 10_000;
/// Ticks (30 s) until a person gets one of these points back.
pub const KEY_EVERY: u64 = 600;

/// Loose ends that a person's devices may have in all logs together, not
/// counting the oldest end of each log ([`CommunityStore::may_leave_an_end`]).
/// An app cites what it wrote last, so what one device writes forms a line
/// and has one end, whatever the others do meanwhile
/// ([`CommunityStore::cite`]). The rest is for what honest devices can't help:
/// they wrote at the same moment as somebody else, were offline for weeks and
/// wrote in many threads (three devices in 60 each fit), or a backup of one
/// was put back. Every end goes with the next entry in that log, whoever
/// writes it.
pub const LOOSE_ENDS: usize = pooch_log::MOST_ENDS;

/// Who pays for an entry.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Payer {
    Person(IdentityId),
    Device(PublicKey),
    /// Somebody's recoveries ([`RECOVERIES`]).
    Codes(IdentityId),
}

/// What a person can add to a kind of log at once, and the ticks until they
/// get a point back.
fn allowance(class: LogClass) -> (u64, u64) {
    match class {
        LogClass::Membership => (PERSON_BURST, POINT_EVERY / 2),
        LogClass::Content => (WRITE_BURST, WRITE_EVERY),
        LogClass::Key => (KEY_BURST, KEY_EVERY),
    }
}

/// What a message or anything like it costs, but for what is special about
/// it. What it cites costs too: whoever opens the log follows all of that
/// to work out what was before what. Honest apps cite the few latest.
fn points(e: &SignedEntry) -> u64 {
    1 + e.bytes().len() as u64 / 1024 + e.entry().parents.len() as u64 / 4
}

/// The ticks that a person can use up at once, and a device too.
fn most(class: LogClass) -> u64 {
    let (burst, every) = allowance(class);
    burst * every
}

/// What somebody has used up of their points.
#[derive(Clone, Copy, Debug, Default)]
struct Used {
    /// Times the ticks that one takes to come back.
    ticks: u64,
    /// When that was worked out.
    at: u64,
}

impl Used {
    fn now(self, time: u64) -> u64 {
        self.ticks.saturating_sub(time.saturating_sub(self.at))
    }

    fn add(&mut self, time: u64, ticks: u64) {
        self.ticks = self.now(time) + ticks;
        self.at = time;
    }
}

/// The frames of a long message to one peer. Whoever else gets the same
/// message shares them.
#[derive(Debug)]
struct Later {
    frames: Arc<Vec<Frame>>,
    /// How many of them have gone out.
    sent: usize,
}

/// Counters, for tests and diagnostics.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SyncStats {
    /// Frames handed to the transport.
    pub frames_sent: u64,
    /// Largest frame handed to the transport.
    pub largest_frame_sent: usize,
    /// Frames received.
    pub frames_received: u64,
    /// New entries stored (local and remote).
    pub entries_inserted: u64,
    /// Entries received in answers.
    pub entries_received: u64,
    /// Received entries we already had.
    pub duplicates: u64,
    /// Entries parked at least once.
    pub parked: u64,
    /// `Want`s sent.
    pub wants_sent: u64,
    /// `Want`s answered.
    pub wants_served: u64,
    /// Entries sent in answers.
    pub entries_served: u64,
    /// New entries stored, by the peer that sent them.
    pub fetched_from: BTreeMap<PeerId, u64>,
    /// Strikes given.
    pub strikes: u64,
    /// Requests that timed out.
    pub timeouts: u64,
    /// Missing entries given up on (no peer could supply them).
    pub abandoned: u64,
    /// Missing entries not tracked because the table was full.
    pub missing_overflow: u64,
    /// Entries dropped because the parked table was full.
    pub parked_overflow: u64,
    /// Statements signed (server).
    pub statements_signed: u64,
    /// Content and key entries that a server didn't take, or not yet.
    /// Honest nodes don't make any go up in ordinary use.
    pub kept_out: u64,
    /// Messages dropped for arriving before `Hello`.
    pub before_hello: u64,
    /// Outgoing messages that could not be framed (never expected).
    pub framing_errors: u64,
}

#[derive(Debug)]
struct Request {
    ids: BTreeSet<EntryId>,
    sent_at: u64,
    budget: u32,
}

#[derive(Debug)]
struct Peer {
    /// We have its `Hello`.
    ready: bool,
    /// It has ours: it sent something other than `Hello`, which a node
    /// only does after receiving the other side's `Hello`.
    heard: bool,
    /// When we last sent `Hello`; resent until both of the above hold.
    hello_at: u64,
    role: Role,
    inflight: BTreeMap<u64, Request>,
    strikes: u32,
    tokens: u32,
    wants_served: u32,
    sent_statements: BTreeSet<pooch_wire::Hash>,
    /// Messages of its that didn't fit one frame and aren't complete.
    parts: Parts,
    /// What goes to it and takes more than one frame, as there is room
    /// ([`SyncNode::room`]).
    later: VecDeque<Later>,
    /// How many more frames it can take now.
    room: usize,
    /// When it was last sent one of the lists that a [`Message::Summary`]
    /// stands for.
    listed_at: Option<u64>,
    /// When it was last sent the one of all heads, and the hashes of both
    /// sides then.
    heads_at: Option<(u64, [Hash; 2])>,
    /// Rounds from then until it is sent that again, if it still differs
    /// and `differs` is set.
    rest: u64,
    /// One side holds something back from the other
    /// ([`SyncNode::holds_back`]).
    differs: bool,
    /// Its last [`Message::Summary`], while what it had announced before is
    /// still being fetched ([`SyncNode::on_summary`]).
    summary: Option<[Hash; 2]>,
    /// How many of those in a row weren't what is here after that.
    put_off: u32,
    /// It sent a valid heads statement during this connection.
    stated: bool,
    /// Entries we hold that it showed it holds too, latest last, at most
    /// [`COMMON`]: heads it announced, and where its answers ended.
    common: VecDeque<EntryId>,
}

/// Entries remembered per peer as held by both sides.
const COMMON: usize = 32;
/// Long messages that wait for one peer. What there is no room for isn't
/// sent: whoever still needs it hears in the next round that they do.
const LATER: usize = 4;
/// Rounds in a row in which a peer isn't sent the lists although something
/// differs, because what it announced is still being fetched.
const PUT_OFF: u32 = 3;
/// The most rounds between two times that a peer is sent the list of all
/// heads, if those keep on differing and nothing has changed (2.7 minutes)...
const REST: u64 = 128;
/// ... and if something has (10 seconds).
const REST_IF_NEW: u64 = 8;

impl Peer {
    /// Whether it is time to send it the list of all heads again, now that
    /// the hashes of both sides are `both`. If so, the next time is later.
    fn may_list_heads(&mut self, now: u64, round: u64, both: [Hash; 2]) -> bool {
        if !self.differs {
            return true; // a frame was lost, so it is needed at once
        }
        if let Some((at, before)) = self.heads_at {
            let most = if before == both { REST } else { REST_IF_NEW };
            let rest = self.rest.min(most);
            if now < at + rest * round - round / 2 {
                return false;
            }
            self.rest = 2 * rest;
        }
        self.heads_at = Some((now, both));
        true
    }

    fn has_too(&mut self, id: EntryId) {
        if let Some(i) = self.common.iter().position(|c| *c == id) {
            self.common.remove(i);
        }
        self.common.push_back(id);
        if self.common.len() > COMMON {
            self.common.pop_front();
        }
    }
}

#[derive(Debug, Default)]
struct Missing {
    /// Peers that said they have it (advertised it as a head, or sent us
    /// an entry that depends on it). Saying "not found" later is a lie.
    claimed_by: BTreeSet<PeerId>,
    /// Peers asked without luck.
    tried: BTreeSet<PeerId>,
    /// Which log it is probably in, to send the right `have`.
    log_hint: Option<LogId>,
    /// Who we are waiting on.
    requested: Option<PeerId>,
    /// Timeouts on the current target.
    attempts: u32,
}

#[derive(Debug)]
struct Parked {
    entry: SignedEntry,
    from: PeerId,
    /// They pay once it is taken in, even if they have left by then.
    by: Bringer,
    waiting: BTreeSet<EntryId>,
}

/// Whoever handed an entry over: a person and their device.
type Bringer = (IdentityId, PublicKey);

enum Inserted {
    New,
    Known,
    Parked,
    Invalid(InsertError),
}

/// The sync state machine for one node in one community.
#[derive(Debug)]
pub struct SyncNode {
    cfg: NodeConfig,
    store: CommunityStore,
    now: u64,
    peers: BTreeMap<PeerId, Peer>,
    rejected: BTreeMap<PeerId, RejectReason>,
    missing: BTreeMap<EntryId, Missing>,
    parked: BTreeMap<EntryId, Parked>,
    waiting_on: BTreeMap<EntryId, BTreeSet<EntryId>>,
    parked_by: BTreeMap<PeerId, usize>,
    dirty_logs: BTreeSet<LogId>,
    last_full_heads: u64,
    next_req: u64,
    outbox: VecDeque<Output>,
    // Server side.
    stmt_seq: u64,
    last_statement: Option<HeadsStatement>,
    /// See [`SyncNode::state_mail`].
    mail: Option<Hash>,
    mail_soon: bool,
    last_statement_at: Option<u64>,
    // Member side.
    statements: BTreeMap<(u64, pooch_wire::Hash), HeadsStatement>,
    /// Statements to compare, and the entries that each pair waits for: one
    /// of each log for which it can't be told yet.
    pending_pairs: BTreeMap<Pair, Option<BTreeSet<EntryId>>>,
    proofs: Vec<ForkProof>,
    proof_ids: BTreeSet<(pooch_wire::Hash, pooch_wire::Hash)>,
    pending_proofs: Vec<(ForkProof, PeerId)>,
    checks_dirty: bool,
    stats: SyncStats,
    /// Entries stored since the last [`SyncNode::take_inserted`], when
    /// journaling is on (for a caller that persists them).
    journal: Option<Vec<Vec<u8>>>,
    // Spike 8.
    /// The last tick with a ready server session.
    last_server_session: Option<u64>,
    /// Statement IDs received but not kept, until something is stored that
    /// could change that.
    skip_statements: BTreeSet<pooch_wire::Hash>,
    /// What was stored when `skip_statements` was cleared.
    skipped_at: Stored,
    /// Statement IDs asked for (until the next anti-entropy).
    wanted_statements: BTreeSet<pooch_wire::Hash>,
    /// The last [`Message::Summary`], and of what.
    summary: Option<(Stored, [Hash; 2])>,
    /// People whose new membership entries wait ([`SyncNode::hold`]).
    held: BTreeSet<IdentityId>,
    /// Membership entries stored in the last [`GRACE`] ticks, and when.
    recent: VecDeque<(u64, EntryId)>,
    /// What [`SyncNode::time_is`] said last. `None`: ticks are the time.
    time: Option<u64>,
    /// Entries that a statement of this node's own lists and that it
    /// doesn't hold ([`SyncNode::lost_something`]).
    lost: BTreeSet<EntryId>,
    /// It has signed statements before and holds none of them, or not the
    /// last.
    lost_all: bool,
    /// So many ticks with somebody connected it still waits before it signs,
    /// because it lost statements ([`AFTER_A_LOSS`]).
    after_loss: u64,
    /// Entries that weren't taken, so that nobody is asked for them again.
    turned_away: BTreeSet<EntryId>,
    /// Entries in logs that nothing is in yet and for which there is no room,
    /// each with its log. They aren't asked for until somebody else has
    /// written in it, or there may be room again.
    no_room: BTreeMap<EntryId, LogId>,
    /// Who was refused for that since the last [`SyncNode::take_no_room`].
    refused_a_log: BTreeSet<IdentityId>,
    /// Whether anybody's room may be another one since the last
    /// [`SyncNode::take_room_changed`].
    room_changed: bool,
    // Limits on what one person can add.
    /// Whose device each peer is, and which ([`SyncNode::belongs_to`]).
    people: BTreeMap<PeerId, (IdentityId, PublicKey)>,
    /// What everybody has used up of what they may add ([`allowance`]).
    used: BTreeMap<(LogClass, Payer), Used>,
    /// How much each has brought of this server's lost history, or of what
    /// passed for it ([`SyncNode::give_back`]).
    given_back: BTreeMap<(LogClass, Option<Payer>), u64>,
    /// Peers that nothing of one kind is fetched from for now, and until
    /// when.
    paused: BTreeMap<(PeerId, LogClass), u64>,
    /// Who was paused since the last [`SyncNode::take_limited`].
    limited: BTreeSet<(IdentityId, PublicKey)>,
    /// By which invite link people came in, as far as a server knows
    /// ([`SyncNode::came_in_by`]).
    links: BTreeMap<IdentityId, usize>,
    /// Messages that were too big to send, since the last
    /// [`SyncNode::take_unsent`].
    unsent: Vec<(&'static str, usize)>,
}

/// Ticks (10 s) for which the removal of a device may have missed what that
/// device did. Without it, a thief's device could dodge its removal by
/// signing without a pause: the removal would always be one entry behind.
/// Of the work that the server has, a removal can void no more than that.
/// What the removed device hadn't sent yet is void besides.
pub const GRACE: u64 = 200;
/// Most IDs remembered in `turned_away`.
const MAX_TURNED_AWAY: usize = 10_000;
/// Bytes of the lists in the server's last statements that are watched for
/// forks. In a community with 3,000 threads all 64 of them fit.
const MAX_STATED: usize = 16 << 20;
/// Ticks that a signer waits after it lost statements and got one back (5 s,
/// four rounds). It may have lost entries as well. If it went on without a
/// later statement, and what that one lists, it would drop what it had
/// stated and look like a liar.
const AFTER_A_LOSS: u64 = 100;

/// Two statements, each by its `seq` and ID.
type Pair = ((u64, Hash), (u64, Hash));
/// Changes whenever an entry or a statement is stored.
type Stored = (usize, (usize, u64));

/// Every head that a statement lists.
fn heads_in(s: &HeadsStatement) -> impl Iterator<Item = EntryId> + '_ {
    s.logs.iter().flat_map(|l| l.heads.iter().copied())
}

/// The ID of a log.
fn log_id(l: &LogRef, community: LogId) -> LogId {
    l.id(community)
}

/// Who pays for an entry that is refused: whoever brought it, since anybody
/// can hand in what somebody else signed. If it didn't come by syncing, the
/// device that signed it.
fn who_brought(e: &SignedEntry, by: Option<Bringer>) -> BTreeSet<Payer> {
    let Some((person, device)) = by else {
        return BTreeSet::from([Payer::Device(e.entry().device)]);
    };
    BTreeSet::from([Payer::Person(person), Payer::Device(device)])
}

/// What the entries of somebody who is held wait for. No entry has this ID.
fn hold_mark(who: &IdentityId) -> EntryId {
    pooch_crypto::hash_blake3(&[b"pooch hold", &who.0[..]].concat())
}

/// Everything an entry needs present before it can be stored: parents,
/// `auth_heads`, and for content entries the entry that creates the log.
/// The key log (spike 4) has no creating entry: its ID is derived.
fn deps_of(e: &SignedEntry, community: LogId) -> impl Iterator<Item = EntryId> + '_ {
    let f = e.entry();
    let creator = (f.log != community
        && !f.log.is_zero()
        && f.log != pooch_wire::envelope::key_log_id(&community))
    .then_some(f.log);
    f.parents
        .iter()
        .chain(f.auth_heads.iter())
        .copied()
        .chain(creator)
}

impl SyncNode {
    /// A node whose store starts from the encoded community genesis.
    pub fn new(cfg: NodeConfig, genesis: &[u8]) -> Result<SyncNode, InsertError> {
        Ok(SyncNode::from_store(cfg, CommunityStore::new(genesis)?))
    }

    /// A node over an existing store.
    pub fn from_store(cfg: NodeConfig, mut store: CommunityStore) -> SyncNode {
        // Once is enough: what this node signs from now on lists only what
        // it holds, and what others bring is looked at when it comes
        // (`book_statement`).
        let me = cfg.signer.as_ref().map(|s| s.key.public());
        me.into_iter().for_each(|me| store.signs_with(me));
        let mine = || store.statements().filter(|s| Some(s.device) == me);
        let last = mine().map(|s| s.seq).max().unwrap_or(0);
        let stated = cfg.stated;
        // (If all of its word was too much to keep, it won't come back, and
        // the entries aren't lost.)
        let full = cfg.signer.as_ref();
        let full = full.is_some_and(|s| store.takes_nothing_of(&s.identity));
        let lost_all = me.is_some() && cfg.stated > 0 && last == 0 && !full;
        let heads = mine().flat_map(heads_in);
        let lost = heads.filter(|h| !store.contains(h)).collect();
        SyncNode {
            time: None,
            lost,
            lost_all,
            after_loss: if me.is_some() && stated > last {
                AFTER_A_LOSS
            } else {
                0
            },
            cfg,
            store,
            now: 0,
            peers: BTreeMap::new(),
            rejected: BTreeMap::new(),
            missing: BTreeMap::new(),
            parked: BTreeMap::new(),
            waiting_on: BTreeMap::new(),
            parked_by: BTreeMap::new(),
            dirty_logs: BTreeSet::new(),
            last_full_heads: 0,
            next_req: 1,
            outbox: VecDeque::new(),
            stmt_seq: last,
            last_statement: None,
            mail: None,
            mail_soon: false,
            last_statement_at: None,
            statements: BTreeMap::new(),
            pending_pairs: BTreeMap::new(),
            proofs: Vec::new(),
            proof_ids: BTreeSet::new(),
            pending_proofs: Vec::new(),
            checks_dirty: false,
            stats: SyncStats::default(),
            journal: None,
            last_server_session: None,
            skip_statements: BTreeSet::new(),
            skipped_at: (0, (0, 0)),
            wanted_statements: BTreeSet::new(),
            summary: None,
            held: BTreeSet::new(),
            recent: VecDeque::new(),
            turned_away: BTreeSet::new(),
            no_room: BTreeMap::new(),
            refused_a_log: BTreeSet::new(),
            room_changed: true,
            people: BTreeMap::new(),
            used: BTreeMap::new(),
            given_back: BTreeMap::new(),
            paused: BTreeMap::new(),
            limited: BTreeSet::new(),
            links: BTreeMap::new(),
            unsent: Vec::new(),
        }
    }

    /// Says by which invite link each person came in: whoever came in by
    /// the same one shares some of the limits.
    pub fn came_in_by(&mut self, links: BTreeMap<IdentityId, usize>) {
        self.links = links;
        self.room_changed = true;
    }

    /// Other limits than the usual ones, for tests.
    #[doc(hidden)]
    pub fn limit_logs(&mut self, limits: pooch_log::LogLimits) {
        self.cfg.limits.logs = limits;
        self.room_changed = true;
    }

    /// The same.
    #[doc(hidden)]
    pub fn limit_statements(&mut self, limits: pooch_log::StatementLimits) {
        self.store.limit_statements(limits);
    }

    /// How many bytes wait for all peers together until they have room, and
    /// how many are there for that, for tests.
    #[doc(hidden)]
    pub fn waiting_bytes(&self) -> (usize, usize) {
        let all = || self.peers.values().flat_map(|p| &p.later);
        let bytes = |l: &Later| l.frames.iter().map(|f| f.as_bytes().len()).sum::<usize>();
        let once: BTreeMap<*const Vec<Frame>, usize> =
            all().map(|l| (Arc::as_ptr(&l.frames), bytes(l))).collect();
        (all().map(bytes).sum(), once.values().sum())
    }

    fn came_in_together(&self) -> impl Fn(&IdentityId, &IdentityId) -> bool + '_ {
        let link = |who: &IdentityId| self.links.get(who);
        move |a, b| link(a).is_some() && link(a) == link(b)
    }

    /// Which of these devices may start another thread or DM, by what this
    /// node knows. A server also knows who came in together.
    pub fn may_start_logs(&self, who: &[(IdentityId, PublicKey)]) -> Vec<bool> {
        let limits = self.cfg.limits.logs;
        self.store
            .may_start_logs(who, limits, self.came_in_together())
    }

    /// The same for one.
    pub fn may_start_a_log(&self, author: &IdentityId, device: &PublicKey) -> bool {
        self.may_start_logs(&[(*author, *device)]) == [true]
    }

    /// Whether another answer than before is possible to
    /// [`SyncNode::may_start_logs`], since the last call.
    pub fn take_room_changed(&mut self) -> bool {
        std::mem::take(&mut self.room_changed)
    }

    /// Who wanted to start a thread or DM since the last call and had no
    /// room, and who has used it up: they and everybody who came in with
    /// them, whoever started the most first.
    pub fn take_no_room(&mut self) -> Vec<(IdentityId, Vec<(IdentityId, usize)>)> {
        let who = std::mem::take(&mut self.refused_a_log).into_iter();
        let used_up = |who| (who, self.store.most_started(&who, self.came_in_together()));
        who.map(used_up).collect()
    }

    /// Says whose device `peer` is, and which, before
    /// [`SyncNode::peer_up`]. They pay for what it hands over, whoever
    /// signed it. A peer that nobody said this of counts as a person by
    /// itself.
    pub fn belongs_to(&mut self, peer: PeerId, who: IdentityId, device: PublicKey) {
        self.people.insert(peer, (who, device));
    }

    /// Says whether the server has no room for a thread or DM of `peer`'s
    /// person, or, in an app, of ours, after [`SyncNode::peer_up`]. Then the
    /// two sides can differ for long although no frame was lost.
    pub fn holds_back(&mut self, peer: &PeerId, something: bool) {
        if let Some(p) = self.peers.get_mut(peer) {
            p.differs = something;
            (p.heads_at, p.rest) = (None, 1);
        }
    }

    /// How many more frames `peer` can take at the moment. Whoever drives
    /// this node over a transport whose queues are limited says so before
    /// [`SyncNode::poll_output`]; without that there is always room. What
    /// takes many frames (a statement in parts, a long list of heads) waits
    /// for it, because without one of its parts the rest is worthless.
    pub fn room(&mut self, peer: &PeerId, frames: usize) {
        if let Some(p) = self.peers.get_mut(peer) {
            p.room = frames;
        }
    }

    /// Whose entries have waited since the last call because they had handed
    /// over as much as anybody may.
    pub fn take_limited(&mut self) -> BTreeSet<(IdentityId, PublicKey)> {
        std::mem::take(&mut self.limited)
    }

    /// The messages since the last call that were too big to send: what
    /// kind, and how many bytes. There shouldn't be any; whoever runs this
    /// has to be told.
    pub fn take_unsent(&mut self) -> Vec<(&'static str, usize)> {
        std::mem::take(&mut self.unsent)
    }

    /// From now on, membership entries by exactly these people that others
    /// send us wait (spike 17). The server does this while somebody who
    /// proved a recovery code makes the entry: otherwise a thief's device
    /// could slip in one thing after the other, and no recovery would ever
    /// have seen everything. What waited for somebody who isn't held any
    /// more is taken in now, in order, by the ordinary rules.
    pub fn hold(&mut self, who: BTreeSet<IdentityId>) {
        let free: Vec<IdentityId> = self.held.difference(&who).copied().collect();
        self.held = who;
        for id in free {
            self.wake(hold_mark(&id));
        }
    }

    /// What time it is, in ticks since the start. [`GRACE`] goes by this
    /// from then on: a server that can't keep up ticks more slowly than it
    /// should, and ten seconds would become minutes. Without it, ticks are
    /// the time.
    pub fn time_is(&mut self, ticks: u64) {
        self.time = Some(ticks);
    }

    fn time(&self) -> u64 {
        self.time.unwrap_or(self.now)
    }

    /// People whose membership entries wait ([`SyncNode::hold`]).
    pub fn held(&self) -> &BTreeSet<IdentityId> {
        &self.held
    }

    /// Spike 8: starts recording changes to the statements the store
    /// keeps durably, for [`SyncNode::take_statement_changes`].
    pub fn enable_statement_journal(&mut self) {
        self.store.enable_statement_journal();
    }

    /// Spike 8: changes to the durably kept statements since the last
    /// call. Persist them with the entries, before sending output.
    pub fn take_statement_changes(&mut self) -> Vec<StatementChange> {
        self.store.take_statement_changes()
    }

    /// Starts recording every entry this node stores (local or received),
    /// in insertion order, so the caller can persist them with
    /// [`SyncNode::take_inserted`]. Insertion order lists dependencies
    /// before dependents, so replaying the records rebuilds the store.
    pub fn enable_journal(&mut self) {
        self.journal.get_or_insert_with(Vec::new);
    }

    /// Entries stored since the last call (empty unless journaling).
    /// Persist these **before** sending this node's output, so nothing is
    /// announced that a crash could forget.
    pub fn take_inserted(&mut self) -> Vec<Vec<u8>> {
        self.journal
            .as_mut()
            .map(std::mem::take)
            .unwrap_or_default()
    }

    /// The number of the last statement that it signed, or what it was told
    /// ([`NodeConfig::stated`]). A signer keeps it, or a higher one, apart
    /// from its store.
    pub fn statement_seq(&self) -> u64 {
        self.stmt_seq.max(self.cfg.stated)
    }

    // ------------------------------------------------------------------
    // Accessors
    // ------------------------------------------------------------------

    /// The entry store.
    pub fn store(&self) -> &CommunityStore {
        &self.store
    }

    /// The configuration.
    pub fn config(&self) -> &NodeConfig {
        &self.cfg
    }

    /// Counters.
    pub fn stats(&self) -> &SyncStats {
        &self.stats
    }

    /// Peers rejected so far, and why.
    pub fn rejected(&self) -> &BTreeMap<PeerId, RejectReason> {
        &self.rejected
    }

    /// Fork proofs held.
    pub fn fork_proofs(&self) -> &[ForkProof] {
        &self.proofs
    }

    /// Gives back what [`SyncNode::take_inserted`] took and couldn't be
    /// written, to be taken again.
    pub fn put_back_inserted(&mut self, entries: Vec<Vec<u8>>) {
        if let Some(j) = self.journal.as_mut() {
            j.splice(..0, entries);
        }
    }

    /// Whether the server has contradicted itself, with this device or with
    /// another one that isn't taken away yet: nothing that it says about the
    /// order counts then.
    pub fn server_lied(&self) -> bool {
        let Some(key) = self.cfg.server_key else {
            return false;
        };
        let (forks, view) = (self.store.statement_forks(), self.store.membership());
        !self.proofs.is_empty()
            || forks.iter().any(|f| {
                let (signer, device) = &f.chain;
                *device == key
                    || (view.device_valid_at(signer, &key, &view.heads())
                        && self.store.is_silent(signer))
            })
    }

    /// Server statements held (members).
    pub fn statements(&self) -> impl Iterator<Item = &HeadsStatement> {
        self.statements.values()
    }

    /// What the statements that this server signs from now on say about its
    /// mailbox: the root of a tree ([`pooch_wire::posted`]), or `None` if
    /// there is nothing to say, which nobody can tell from the outside. The
    /// first statement after a removal has to carry the root, so this comes
    /// before [`SyncNode::tick`], which signs.
    ///
    /// `soon`: there is one, but it isn't ready. The next statement waits for
    /// it, a few seconds at most.
    pub fn state_mail(&mut self, root: Option<Hash>, soon: bool) {
        (self.mail, self.mail_soon) = (root, soon);
    }

    /// The last statement this node signed (server).
    pub fn last_statement(&self) -> Option<&HeadsStatement> {
        self.last_statement.as_ref()
    }

    /// Peers that completed `Hello`.
    pub fn ready_peers(&self) -> Vec<PeerId> {
        self.peers
            .iter()
            .filter(|(_, p)| p.ready)
            .map(|(id, _)| *id)
            .collect()
    }

    /// True if the peer is connected and completed `Hello`.
    pub fn is_ready(&self, peer: &PeerId) -> bool {
        self.peers.get(peer).is_some_and(|p| p.ready)
    }

    /// True once `peer` (the server) sent a valid heads statement during
    /// the current connection, and no fetch is outstanding: what this
    /// node holds is at least what that statement announced, once its
    /// heads are stored. Our own pushes don't count (spike 5: the outbox
    /// sends in this state).
    pub fn heard_statement_from(&self, peer: &PeerId) -> bool {
        self.peers.get(peer).is_some_and(|p| p.ready && p.stated)
            && self.missing.is_empty()
            && self.parked.is_empty()
    }

    /// True once `server` sent a statement on this connection
    /// ([`SyncNode::heard_statement_from`]) and every head of the latest one
    /// is stored: nothing that the server announced is missing here.
    pub fn caught_up_with(&self, server: &PeerId) -> bool {
        let latest = self.statements.values().max_by_key(|s| s.seq);
        self.heard_statement_from(server)
            && latest.is_some_and(|s| heads_in(s).all(|h| self.store.contains(&h)))
    }

    /// Entries known to be missing.
    pub fn missing_count(&self) -> usize {
        self.missing.len()
    }

    /// Entries waiting for dependencies.
    pub fn parked_count(&self) -> usize {
        self.parked.len()
    }

    /// Open requests across all peers.
    pub fn inflight_count(&self) -> usize {
        self.peers.values().map(|p| p.inflight.len()).sum()
    }

    /// Nothing to fetch, nothing waiting, nothing to send, and every
    /// session confirmed both ways.
    pub fn is_idle(&self) -> bool {
        self.missing.is_empty()
            && self.parked.is_empty()
            && self.inflight_count() == 0
            && self.dirty_logs.is_empty()
            && self.outbox.is_empty()
            && self
                .peers
                .values()
                .all(|p| p.ready && p.heard && p.later.is_empty())
    }

    /// The largest entry this node can sync.
    pub fn max_entry_bytes(&self) -> usize {
        max_entry_bytes(self.cfg.max_frame)
    }

    /// Heads of every log, sorted by log ID.
    pub fn all_heads(&self) -> Vec<LogHeads> {
        let community = self.store.community();
        let mut logs = vec![LogHeads {
            log: community,
            heads: self.store.heads(&community),
        }];
        for l in self.store.content_logs() {
            let log = log_id(&l, community);
            logs.push(LogHeads {
                log,
                heads: self.store.heads(&log),
            });
        }
        logs.sort();
        logs
    }

    // ------------------------------------------------------------------
    // Inputs
    // ------------------------------------------------------------------

    /// Stores an entry authored on this node and schedules its
    /// announcement. **Never for an entry that somebody else handed over:**
    /// that is [`SyncNode::take_in`].
    ///
    /// Content and key entries that a server would refuse for good aren't
    /// stored: whatever this device writes in that log from then on would
    /// build on them and be refused too. (For the membership log the caller
    /// asks, because it says why.)
    pub fn add_local(&mut self, bytes: &[u8]) -> Result<Receipt, LocalError> {
        let e = self.decode_fitting(bytes)?;
        if e.entry().log != self.store.community() && self.store.never_allowed(&e).is_some() {
            return Err(LocalError::NotTaken(NotTaken::NeverCounted));
        }
        self.store_now(e)
    }

    /// Stores an entry that somebody handed over in some other way than by
    /// syncing, if the server's door is open for it ([`NotTaken`]).
    pub fn take_in(&mut self, bytes: &[u8]) -> Result<Receipt, LocalError> {
        let e = self.decode_fitting(bytes)?;
        match self.door(&e, None) {
            Some(why) => Err(LocalError::NotTaken(why)),
            None => self.store_now(e),
        }
    }

    fn decode_fitting(&self, bytes: &[u8]) -> Result<SignedEntry, LocalError> {
        let max = self.max_entry_bytes();
        if bytes.len() > max {
            return Err(LocalError::TooLarge {
                len: bytes.len(),
                max,
            });
        }
        SignedEntry::decode(bytes).map_err(LocalError::Decode)
    }

    fn store_now(&mut self, e: SignedEntry) -> Result<Receipt, LocalError> {
        let ins = self
            .store
            .insert_signed(e.clone())
            .map_err(LocalError::Insert)?;
        if ins.new {
            self.after_insert(&e);
            self.wake(ins.id);
        }
        let status = self
            .store
            .status(&ins.id)
            .unwrap_or(pooch_log::EntryStatus::Invalid(pooch_log::Invalid::BadBody));
        Ok(Receipt {
            inserted: ins,
            status,
        })
    }

    /// Feeds one transport event.
    pub fn handle_event(&mut self, ev: TransportEvent) {
        match ev {
            TransportEvent::PeerUp { peer, .. } => self.peer_up(peer),
            TransportEvent::Frame { from, frame } => self.handle_frame(from, frame.as_bytes()),
            TransportEvent::PeerGone { peer, reason } => match reason {
                GoneReason::OversizedFrame { .. } => {
                    self.reject(peer, RejectReason::OversizedFrame);
                }
                _ => self.peer_gone(peer),
            },
        }
    }

    /// A connection is up: say hello.
    pub fn peer_up(&mut self, peer: PeerId) {
        if self.rejected.contains_key(&peer) {
            self.outbox.push_back(Output::Disconnect {
                peer,
                reason: CloseReason::Refused,
            });
            return;
        }
        // A reconnect replaces any stale session.
        self.forget_peer(&peer);
        self.peers.insert(
            peer,
            Peer {
                ready: false,
                heard: false,
                hello_at: self.now,
                role: Role::Member,
                inflight: BTreeMap::new(),
                strikes: 0,
                tokens: self.cfg.limits.token_burst,
                wants_served: 0,
                sent_statements: BTreeSet::new(),
                parts: Parts::default(),
                later: VecDeque::new(),
                room: usize::MAX,
                listed_at: None,
                heads_at: None,
                rest: 1,
                differs: false,
                summary: None,
                put_off: 0,
                stated: false,
                common: VecDeque::new(),
            },
        );
        self.send_hello(peer);
    }

    fn send_hello(&mut self, peer: PeerId) {
        let hello = Message::Hello {
            community: self.store.community(),
            role: self.cfg.role,
            direct: self.cfg.direct,
        };
        self.send(peer, &hello);
    }

    /// Resends `Hello` on sessions where either side's may have been lost.
    fn resend_hellos(&mut self) {
        let every = self.cfg.limits.hello_every.max(1);
        let now = self.now;
        let due: Vec<PeerId> = self
            .peers
            .iter_mut()
            .filter(|(_, p)| (!p.ready || !p.heard) && now >= p.hello_at + every)
            .map(|(id, p)| {
                p.hello_at = now;
                *id
            })
            .collect();
        for peer in due {
            self.send_hello(peer);
        }
    }

    /// A connection ended.
    pub fn peer_gone(&mut self, peer: PeerId) {
        self.forget_peer(&peer);
        self.people.remove(&peer);
    }

    /// Feeds one received frame.
    pub fn handle_frame(&mut self, from: PeerId, bytes: &[u8]) {
        if self.rejected.contains_key(&from) || !self.peers.contains_key(&from) {
            return;
        }
        self.stats.frames_received += 1;
        let msg = match Message::decode(bytes) {
            Ok(m) => m,
            Err(MsgError::Version(v)) => {
                self.forget_peer(&from);
                self.outbox.push_back(Output::Disconnect {
                    peer: from,
                    reason: CloseReason::VersionMismatch(v),
                });
                return;
            }
            Err(e) => {
                self.reject(from, RejectReason::Garbage(e.to_string()));
                return;
            }
        };
        let ready = self.peers.get(&from).is_some_and(|p| p.ready);
        if !ready {
            match msg {
                Message::Hello {
                    community,
                    role,
                    direct,
                } => self.on_hello(from, community, role, direct),
                _ => {
                    // Frames can overtake `Hello`; anything lost is
                    // repaired by retries and anti-entropy.
                    self.stats.before_hello += 1;
                    self.charge(from);
                }
            }
            return;
        }
        if !matches!(msg, Message::Hello { .. })
            && let Some(p) = self.peers.get_mut(&from)
        {
            p.heard = true;
        }
        // Answers to our own requests are paid for by the request budget;
        // everything else spends a token.
        if !matches!(msg, Message::Entries { .. } | Message::Done { .. }) && !self.charge(from) {
            return;
        }
        match msg {
            Message::Hello { .. } => {} // duplicate
            Message::Heads(logs) => self.on_heads(from, logs),
            Message::Summary { heads, statements } => self.on_summary(from, [heads, statements]),
            Message::Want {
                req,
                ids,
                have,
                max_entries,
            } => self.on_want(from, req, &ids, &have, max_entries),
            Message::Entries { req, entries } => self.on_entries(from, req, entries),
            Message::Done { req, not_found, .. } => self.on_done(from, req, &not_found),
            Message::Statement(d) => self.on_statement(from, *d),
            Message::ForkProof(p) => self.on_proof(from, *p),
            Message::StatementIds(ids) => self.on_statement_ids(from, ids),
            Message::WantStatements(ids) => self.on_want_statements(from, ids),
            Message::Part {
                of,
                at,
                count,
                bytes,
            } => self.on_part(from, (of, at, count), bytes),
        }
    }

    /// Advances logical time: timeouts, announcements, statements, checks
    /// and new requests.
    pub fn tick(&mut self, now: u64) {
        self.now = now;
        let lim = &self.cfg.limits;
        let (refill, burst) = (lim.tokens_per_tick, lim.token_burst);
        let decay = lim.strike_decay_every > 0 && now.is_multiple_of(lim.strike_decay_every);
        for p in self.peers.values_mut() {
            p.tokens = p.tokens.saturating_add(refill).min(burst);
            p.wants_served = 0;
            if decay {
                p.strikes = p.strikes.saturating_sub(1);
            }
        }
        self.resend_hellos();
        let time = self.time();
        self.paused.retain(|_, until| time < *until);
        self.used.retain(|_, u| u.now(time) > 0);
        if !(self.turned_away.is_empty() && self.no_room.is_empty()) && self.lost_something() {
            // The others know more of this node's past than itself: what
            // was refused before that came out belongs to it.
            self.turned_away.clear();
            self.no_room.clear();
        }
        self.expire_requests();
        self.compare_again();
        if let Some(server) = self.cfg.server_peer
            && self.is_ready(&server)
        {
            self.last_server_session = Some(now);
        }
        // Whoever is connected says in every round what they have.
        if self.after_loss > 0 && !self.lost_all && self.peers.values().any(|p| p.ready) {
            self.after_loss -= 1;
        }
        self.maybe_sign_statement();
        self.announce();
        if self.checks_dirty {
            self.checks_dirty = false;
            self.run_checks();
        }
        self.schedule_wants();
    }

    /// The next thing to do, if any. Long messages come after everything
    /// else, as far as there is [`SyncNode::room`].
    pub fn poll_output(&mut self) -> Option<Output> {
        self.outbox.pop_front().or_else(|| {
            let ready = self
                .peers
                .iter_mut()
                .find(|(_, p)| p.room > 0 && !p.later.is_empty());
            let (to, p) = ready?;
            let l = p.later.front_mut()?;
            let frame = l.frames.get(l.sent).cloned();
            l.sent += 1;
            if l.sent >= l.frames.len() {
                p.later.pop_front();
            }
            let frame = frame?;
            p.room = p.room.saturating_sub(usize::from(p.room != usize::MAX));
            Some(Output::Send { to: *to, frame })
        })
    }

    // ------------------------------------------------------------------
    // Sessions
    // ------------------------------------------------------------------

    fn forget_peer(&mut self, peer: &PeerId) {
        if let Some(p) = self.peers.remove(peer) {
            for r in p.inflight.into_values() {
                for id in r.ids {
                    if let Some(m) = self.missing.get_mut(&id)
                        && m.requested == Some(*peer)
                    {
                        m.requested = None;
                    }
                }
            }
        }
        let mut stale = Vec::new();
        for (id, m) in self.missing.iter_mut() {
            m.claimed_by.remove(peer);
            m.tried.remove(peer);
            if m.requested == Some(*peer) {
                m.requested = None;
            }
            if m.claimed_by.is_empty() && !self.waiting_on.contains_key(id) {
                stale.push(*id);
            }
        }
        for id in stale {
            self.missing.remove(&id);
        }
    }

    fn reject(&mut self, peer: PeerId, reason: RejectReason) {
        if self.rejected.contains_key(&peer) {
            return;
        }
        self.rejected.insert(peer, reason.clone());
        self.forget_peer(&peer);
        // Entries it fed us are suspect; drop them.
        let from_peer: Vec<EntryId> = self
            .parked
            .iter()
            .filter(|(_, p)| p.from == peer)
            .map(|(id, _)| *id)
            .collect();
        for id in from_peer {
            self.drop_parked(&id);
        }
        self.outbox.push_back(Output::Disconnect {
            peer,
            reason: CloseReason::Rejected(reason),
        });
    }

    fn strike(&mut self, peer: PeerId) {
        self.stats.strikes += 1;
        let over = self.peers.get_mut(&peer).is_some_and(|p| {
            p.strikes += 1;
            p.strikes > self.cfg.limits.max_strikes
        });
        if over {
            self.reject(peer, RejectReason::TooManyStrikes);
        }
    }

    /// Spends a token; on an empty bucket gives a strike. Returns whether
    /// the message may be processed.
    fn charge(&mut self, peer: PeerId) -> bool {
        let ok = self.peers.get_mut(&peer).is_some_and(|p| {
            if p.tokens > 0 {
                p.tokens -= 1;
                true
            } else {
                false
            }
        });
        if !ok {
            self.strike(peer);
        }
        ok
    }

    fn send(&mut self, to: PeerId, msg: &Message) {
        let bytes = msg.encode();
        let len = bytes.len();
        if len > self.cfg.max_frame && matches!(msg, Message::Statement(_) | Message::ForkProof(_))
        {
            return self.send_all(to, &crate::parts::split(&bytes, self.cfg.max_frame));
        }
        if let Some(frame) = self.framed(msg.name(), bytes) {
            self.outbox.push_back(Output::Send { to, frame });
        }
    }

    /// Messages that belong together, once there is room if they are more
    /// than one.
    fn send_all(&mut self, to: PeerId, msgs: &[Message]) {
        if let [one] = msgs {
            return self.send(to, one);
        }
        if self.peers.get(&to).is_none_or(|p| p.later.len() >= LATER) {
            return;
        }
        let framed = |m: &Message| self.framed(m.name(), m.encode());
        let frames: Vec<Frame> = msgs.iter().filter_map(framed).collect();
        // The same for everybody most of the time, and megabytes long.
        let mut others = self.peers.values().flat_map(|p| &p.later);
        let same = others.find(|l| *l.frames == frames);
        let frames = same.map_or_else(|| Arc::new(frames), |l| l.frames.clone());
        if let Some(p) = self.peers.get_mut(&to)
            && !frames.is_empty()
            && !p.later.iter().any(|l| l.sent == 0 && l.frames == frames)
        {
            p.later.push_back(Later { frames, sent: 0 });
        }
    }

    fn framed(&mut self, what: &'static str, bytes: Vec<u8>) -> Option<Frame> {
        let len = bytes.len();
        let Ok(frame) = Frame::with_limit(bytes, self.cfg.max_frame) else {
            self.stats.framing_errors += 1;
            self.unsent.push((what, len));
            return None;
        };
        self.stats.frames_sent += 1;
        self.stats.largest_frame_sent = self.stats.largest_frame_sent.max(len);
        Some(frame)
    }

    /// Part of a message that didn't fit one frame ([`crate::parts`]).
    fn on_part(&mut self, from: PeerId, part: (pooch_wire::Hash, u32, u32), bytes: Vec<u8>) {
        let most = if self.cfg.server_peer == Some(from) {
            self.cfg.limits.from_server
        } else {
            crate::parts::FROM_ANYBODY
        };
        let Some(p) = self.peers.get_mut(&from) else {
            return;
        };
        let whole = match p.parts.add(most, part, bytes) {
            Ok(None) => return,
            Ok(Some(whole)) => Message::decode(&whole),
            Err(()) => return self.strike(from),
        };
        match whole {
            Ok(Message::Statement(d)) => self.on_statement(from, *d),
            Ok(Message::ForkProof(p)) => self.on_proof(from, *p),
            _ => self.reject(from, RejectReason::Garbage("in parts".into())),
        }
    }

    fn on_hello(&mut self, from: PeerId, community: LogId, role: Role, direct: bool) {
        if community != self.store.community() {
            self.reject(from, RejectReason::WrongCommunity);
            return;
        }
        let is_server = self.cfg.server_peer == Some(from);
        if (role == Role::Server) != is_server {
            self.reject(from, RejectReason::ImpostorServer);
            return;
        }
        // Members only sync with the server, or with each other when both
        // chose Direct (DD §4).
        if self.cfg.role != Role::Server && !is_server && !(self.cfg.direct && direct) {
            self.forget_peer(&from);
            self.outbox.push_back(Output::Disconnect {
                peer: from,
                reason: CloseReason::NotDirect,
            });
            return;
        }
        if let Some(p) = self.peers.get_mut(&from) {
            p.ready = true;
            p.role = role;
        }
        let heads = self.all_heads();
        self.send_heads(from, heads);
        if let Some(s) = self.last_statement.clone() {
            self.send_statement(from, s);
        }
        if self.cfg.role != Role::Server && !is_server {
            // Gossip what we know about the server to the other member.
            if let Some(s) = self.statements.values().next_back().cloned() {
                self.send_statement(from, s);
            }
        }
        for p in self.proofs.clone() {
            self.send(from, &Message::ForkProof(Box::new(p)));
        }
        self.send_statement_ids(from);
    }

    // ------------------------------------------------------------------
    // Heads and requests
    // ------------------------------------------------------------------

    fn send_heads(&mut self, to: PeerId, logs: Vec<LogHeads>) {
        self.send_all(to, &chunk_heads(logs, self.cfg.max_frame));
    }

    fn stored(&self) -> Stored {
        (self.store.len(), self.store.standing())
    }

    /// One hash over the heads of all logs, and one over the IDs of the
    /// statements kept here.
    fn summary(&mut self) -> [Hash; 2] {
        let stored = self.stored();
        match self.summary {
            Some((of, s)) if of == stored => s,
            _ => {
                let s = crate::msg::summary(&self.all_heads(), &self.store.open_statement_ids());
                self.summary = Some((stored, s));
                s
            }
        }
    }

    /// Says which logs have new heads, and in every round sends everybody
    /// a [`Message::Summary`]: in a community where nobody writes, that is
    /// all that goes over the line.
    fn announce(&mut self) {
        if !self.dirty_logs.is_empty() {
            let mut logs = self.all_heads();
            logs.retain(|l| self.dirty_logs.contains(&l.log));
            self.dirty_logs.clear();
            for peer in self.ready_peers() {
                self.send_heads(peer, logs.clone());
            }
        }
        if self.now < self.last_full_heads + self.cfg.limits.anti_entropy_every {
            return;
        }
        self.last_full_heads = self.now;
        // Spike 8: a statement asked for earlier may not have come, and one
        // that wasn't kept may be wanted now (a new server listed, a log
        // that wasn't known).
        self.wanted_statements.clear();
        if self.skipped_at != self.stored() {
            self.skipped_at = self.stored();
            self.skip_statements.clear();
        }
        let [heads, statements] = self.summary();
        for peer in self.ready_peers() {
            self.send(peer, &Message::Summary { heads, statements });
        }
    }

    /// Whoever has something else than the other side sends its own list. So
    /// both do, and each fetches what it lacks. That repairs lost frames
    /// too. Whatever changes meanwhile, the next round compares again: two
    /// nodes stop only once they have the same.
    ///
    /// At most one list per round, however often somebody asks. And not the
    /// one of all heads while entries that `from` announced are still on
    /// their way: somebody writes a moment before a round, and everybody
    /// would send all they have. Not for more than [`PUT_OFF`] rounds in a
    /// row, though, or whoever keeps writing would keep a lost frame from
    /// being noticed. (The statements don't wait: one that only its signer
    /// has is lost with the signer's store.)
    ///
    /// The one of all heads goes out less and less often to whoever something
    /// is held back from ([`SyncNode::holds_back`]): that differs for hours,
    /// and the list is long. To everybody else it goes in every round, or a
    /// lost frame would be made up for late.
    fn on_summary(&mut self, from: PeerId, theirs: [Hash; 2]) {
        let mine = self.summary();
        let coming = mine[0] != theirs[0] && self.is_fetching_from(&from);
        // (Half a round, because no two take exactly as long to arrive.)
        let (now, round) = (self.now, self.cfg.limits.anti_entropy_every);
        let Some(p) = self.peers.get_mut(&from) else {
            return;
        };
        p.summary = None;
        if mine[0] == theirs[0] {
            (p.heads_at, p.rest) = (None, 1);
        }
        if mine == theirs {
            p.put_off = 0;
            return;
        }
        let wait = coming && p.put_off < PUT_OFF;
        if wait {
            p.put_off += 1;
            p.summary = Some(theirs);
        }
        if p.listed_at.is_some_and(|t| now < t + round / 2) {
            return;
        }
        p.listed_at = Some(now);
        if mine[0] != theirs[0] && !wait && p.may_list_heads(now, round, [mine[0], theirs[0]]) {
            p.put_off = 0;
            let heads = self.all_heads();
            self.send_heads(from, heads);
        }
        if mine[1] != theirs[1] {
            self.send_statement_ids(from);
        }
    }

    fn is_fetching_from(&self, peer: &PeerId) -> bool {
        self.missing.values().any(|m| m.claimed_by.contains(peer))
    }

    /// Looks again at the summaries that came too early: whoever has the
    /// same once everything is there missed nothing.
    fn compare_again(&mut self) {
        let waiting = self.peers.iter().filter(|(_, p)| p.summary.is_some());
        let waiting: Vec<PeerId> = waiting.map(|(id, _)| *id).collect();
        for peer in waiting {
            if self.is_fetching_from(&peer) {
                continue;
            }
            let mine = self.summary();
            if let Some(p) = self.peers.get_mut(&peer)
                && p.summary.take() == Some(mine)
            {
                p.put_off = 0;
            }
        }
    }

    fn class_of(&self, log: &LogId) -> LogClass {
        if *log == self.store.community() {
            LogClass::Membership
        } else if *log == self.store.key_log() {
            LogClass::Key
        } else {
            LogClass::Content
        }
    }

    /// The kind of log that a missing entry is probably in.
    fn class_wanted(&self, m: &Missing) -> LogClass {
        m.log_hint.map_or(LogClass::Content, |l| self.class_of(&l))
    }

    fn on_heads(&mut self, from: PeerId, logs: Vec<LogHeads>) {
        for l in logs {
            let paused = self.paused.contains_key(&(from, self.class_of(&l.log)));
            for h in l.heads {
                if self.store.contains(&h) {
                    if let Some(p) = self.peers.get_mut(&from) {
                        p.has_too(h);
                    }
                } else if !paused && !self.parked.contains_key(&h) {
                    self.add_missing(h, Some(from), Some(l.log));
                }
            }
        }
    }

    fn add_missing(&mut self, id: EntryId, claimed_by: Option<PeerId>, hint: Option<LogId>) {
        if self.turned_away.contains(&id) || self.no_room.contains_key(&id) {
            return;
        }
        if !self.missing.contains_key(&id) && self.missing.len() >= self.cfg.limits.max_missing {
            self.stats.missing_overflow += 1;
            return;
        }
        let m = self.missing.entry(id).or_default();
        if let Some(p) = claimed_by {
            m.claimed_by.insert(p);
            m.tried.remove(&p);
        }
        if m.log_hint.is_none() {
            m.log_hint = hint;
        }
    }

    /// Who to ask for a missing entry: the server if it claims it, else the
    /// lowest claiming peer; with no claims, the server or any ready peer.
    fn choose(&self, m: &Missing) -> Option<PeerId> {
        let class = self.class_wanted(m);
        let usable = |p: &PeerId| {
            !m.tried.contains(p)
                && !self.paused.contains_key(&(*p, class))
                && self.has_free_request(p, class)
        };
        let server = self.cfg.server_peer.filter(|s| usable(s));
        if !m.claimed_by.is_empty() {
            if let Some(s) = server
                && m.claimed_by.contains(&s)
            {
                return Some(s);
            }
            if let Some(p) = m.claimed_by.iter().find(|p| usable(p)) {
                return Some(*p);
            }
            // Claimers busy: wait for them rather than asking strangers.
            if m.claimed_by
                .iter()
                .any(|p| !m.tried.contains(p) && self.is_ready(p))
            {
                return None;
            }
        }
        server.or_else(|| self.peers.keys().find(|p| usable(p)).copied())
    }

    /// One request more for the membership log: what people decide doesn't
    /// wait for what they write.
    fn has_free_request(&self, peer: &PeerId, class: LogClass) -> bool {
        let most = self.cfg.limits.max_inflight_per_peer;
        let most = most + usize::from(class == LogClass::Membership);
        let p = self.peers.get(peer);
        p.is_some_and(|p| p.ready && p.inflight.len() < most)
    }

    fn schedule_wants(&mut self) {
        // The membership log first.
        let mut batches: BTreeMap<(LogClass, PeerId), Vec<EntryId>> = BTreeMap::new();
        let mut abandon = Vec::new();
        for (id, m) in &self.missing {
            if m.requested.is_some() {
                continue;
            }
            match self.choose(m) {
                Some(p) => {
                    let class = self.class_wanted(m);
                    batches.entry((class, p)).or_default().push(*id);
                }
                None => {
                    let anyone_left = m
                        .claimed_by
                        .iter()
                        .chain(self.peers.keys())
                        .any(|p| !m.tried.contains(p) && self.is_ready(p));
                    if !anyone_left && !self.ready_peers().is_empty() {
                        abandon.push(*id);
                    }
                }
            }
        }
        for id in abandon {
            self.abandon(&id);
        }
        let batch = self.cfg.limits.want_batch.clamp(1, MAX_IDS);
        let max_entries = self.cfg.limits.max_entries_per_request;
        for ((class, peer), ids) in batches {
            for chunk in ids.chunks(batch) {
                if !self.has_free_request(&peer, class) {
                    break;
                }
                let req = self.next_req;
                self.next_req += 1;
                let have = self.have_for(&peer, chunk);
                for id in chunk {
                    if let Some(m) = self.missing.get_mut(id) {
                        m.requested = Some(peer);
                    }
                }
                if let Some(p) = self.peers.get_mut(&peer) {
                    p.inflight.insert(
                        req,
                        Request {
                            ids: chunk.iter().copied().collect(),
                            sent_at: self.now,
                            // Slack for frames a lossy transport duplicates.
                            budget: max_entries.saturating_mul(2),
                        },
                    );
                }
                self.stats.wants_sent += 1;
                self.send(
                    peer,
                    &Message::Want {
                        req,
                        ids: chunk.to_vec(),
                        have,
                        max_entries,
                    },
                );
            }
        }
    }

    /// Our heads for the membership log and for the logs the wanted
    /// entries are probably in, so the responder can skip what we have.
    ///
    /// A head it doesn't have tells it nothing: when both sides have news,
    /// each would answer with the oldest entries of the log, which the
    /// other has, and with more than one answer's worth of those neither
    /// would ever get further (found in spike 10). So `have` also lists a
    /// few points further back, and what `peer` showed it holds. The latter
    /// ends with the last entry it sent, so each answer starts where the
    /// one before ended: that alone guarantees progress. So that goes first,
    /// in case there are more heads than fit.
    fn have_for(&self, peer: &PeerId, ids: &[EntryId]) -> Vec<EntryId> {
        let community = self.store.community();
        let mut logs: BTreeSet<LogId> = BTreeSet::from([community]);
        for id in ids {
            if let Some(h) = self.missing.get(id).and_then(|m| m.log_hint) {
                logs.insert(h);
            }
        }
        let common = self.peers.get(peer).into_iter();
        let common = common.flat_map(|p| p.common.iter().rev().copied());
        let samples = logs.iter().flat_map(|l| self.store.samples_back(l));
        let heads = logs.iter().flat_map(|l| self.store.heads(l));
        let mut have: BTreeSet<EntryId> = BTreeSet::new();
        for id in common.chain(samples).chain(heads) {
            if have.len() >= MAX_IDS {
                break;
            }
            have.insert(id);
        }
        have.into_iter().collect()
    }

    fn expire_requests(&mut self) {
        let timeout = self.cfg.limits.request_timeout;
        let max_attempts = self.cfg.limits.max_attempts;
        let mut expired: Vec<(PeerId, Request)> = Vec::new();
        for (peer, p) in self.peers.iter_mut() {
            let old: Vec<u64> = p
                .inflight
                .iter()
                .filter(|(_, r)| self.now >= r.sent_at + timeout)
                .map(|(req, _)| *req)
                .collect();
            for req in old {
                if let Some(r) = p.inflight.remove(&req) {
                    expired.push((*peer, r));
                }
            }
        }
        for (peer, r) in expired {
            self.stats.timeouts += 1;
            for id in r.ids {
                if let Some(m) = self.missing.get_mut(&id)
                    && m.requested == Some(peer)
                {
                    m.requested = None;
                    m.attempts += 1;
                    if m.attempts >= max_attempts {
                        m.attempts = 0;
                        m.tried.insert(peer);
                    }
                }
            }
        }
    }

    fn on_want(
        &mut self,
        from: PeerId,
        req: u64,
        ids: &[EntryId],
        have: &[EntryId],
        max_entries: u32,
    ) {
        let over = self.peers.get_mut(&from).is_some_and(|p| {
            p.wants_served += 1;
            p.wants_served > self.cfg.limits.max_wants_served_per_tick
        });
        if over {
            self.strike(from);
            return;
        }
        self.stats.wants_served += 1;
        let cap = max_entries.min(self.cfg.limits.max_entries_per_request) as usize;
        let (out, not_found) = self.collect_answer(ids, have, cap);
        let max_frame = self.cfg.max_frame;
        let max_entry = max_entry_bytes(max_frame);
        let mut sent: u32 = 0;
        let mut batch: Vec<Vec<u8>> = Vec::new();
        let mut size = ENTRIES_OVERHEAD;
        for id in out {
            let Some(bytes) = self.store.get(&id).map(|e| e.bytes().to_vec()) else {
                continue;
            };
            if bytes.len() > max_entry {
                continue; // cannot be framed; never stored by a correct node
            }
            let add = bytes.len() + PER_ENTRY_OVERHEAD;
            if size + add > max_frame && !batch.is_empty() {
                let entries = std::mem::take(&mut batch);
                self.send(from, &Message::Entries { req, entries });
                size = ENTRIES_OVERHEAD;
            }
            size += add;
            batch.push(bytes);
            sent += 1;
        }
        if !batch.is_empty() {
            self.send(
                from,
                &Message::Entries {
                    req,
                    entries: batch,
                },
            );
        }
        self.stats.entries_served += u64::from(sent);
        self.send(
            from,
            &Message::Done {
                req,
                sent,
                not_found,
            },
        );
    }

    /// The requested entries plus their ancestors outside the causal past
    /// of `have`, dependencies first, at most `cap`.
    ///
    /// If that is more than `cap`, the requested ones that would be cut off
    /// come first all the same. The other side may have everything before
    /// them without being able to say so (`have` is limited): then it would
    /// get the same entries again for ever, once more than 768 loose ends
    /// are around. With the entry in its hands it sees what it
    /// still needs, and asks for that.
    fn collect_answer(
        &self,
        ids: &[EntryId],
        have: &[EntryId],
        cap: usize,
    ) -> (Vec<EntryId>, Vec<EntryId>) {
        let (mut out, not_found) = self.with_their_past(ids, have, cap);
        if out.len() >= cap {
            let sent: HashSet<EntryId> = out.iter().copied().collect();
            let mut first: Vec<EntryId> = ids.to_vec();
            first.retain(|id| self.store.contains(id) && !sent.contains(id));
            first.truncate(cap / 2);
            out.truncate(cap - first.len());
            first.append(&mut out);
            out = first;
        }
        (out, not_found)
    }

    fn with_their_past(
        &self,
        ids: &[EntryId],
        have: &[EntryId],
        cap: usize,
    ) -> (Vec<EntryId>, Vec<EntryId>) {
        let community = self.store.community();
        let skip = self.closure(have.iter().copied());
        let mut out = Vec::new();
        let mut done: HashSet<EntryId> = HashSet::new();
        let mut not_found = Vec::new();
        'ids: for id in ids {
            if !self.store.contains(id) {
                not_found.push(*id);
                continue;
            }
            if out.len() >= cap {
                break;
            }
            let mut stack = vec![(*id, false)];
            let mut expanding: HashSet<EntryId> = HashSet::new();
            while let Some((x, expanded)) = stack.pop() {
                if done.contains(&x) {
                    continue;
                }
                if expanded {
                    done.insert(x);
                    out.push(x);
                    if out.len() >= cap {
                        break 'ids;
                    }
                    continue;
                }
                if !expanding.insert(x) {
                    continue;
                }
                stack.push((x, true));
                let Some(e) = self.store.get(&x) else {
                    continue;
                };
                let mut deps: Vec<EntryId> = deps_of(e, community)
                    .filter(|d| self.store.contains(d) && !skip.contains(d) && !done.contains(d))
                    .collect();
                deps.sort();
                deps.dedup();
                // Reverse, so the lowest ID is expanded first.
                for d in deps.into_iter().rev() {
                    stack.push((d, false));
                }
            }
        }
        (out, not_found)
    }

    /// `roots` (those we have) and everything in their causal past.
    fn closure(&self, roots: impl Iterator<Item = EntryId>) -> HashSet<EntryId> {
        let community = self.store.community();
        let mut seen = HashSet::new();
        let mut stack: Vec<EntryId> = roots.filter(|r| self.store.contains(r)).collect();
        while let Some(x) = stack.pop() {
            if !seen.insert(x) {
                continue;
            }
            if let Some(e) = self.store.get(&x) {
                for d in deps_of(e, community) {
                    if !seen.contains(&d) && self.store.contains(&d) {
                        stack.push(d);
                    }
                }
            }
        }
        seen
    }

    fn on_entries(&mut self, from: PeerId, req: u64, entries: Vec<Vec<u8>>) {
        let budget = self
            .peers
            .get(&from)
            .and_then(|p| p.inflight.get(&req))
            .map(|r| r.budget);
        let Some(mut budget) = budget else {
            // Not an answer to anything open: a late duplicate (lossy
            // transports duplicate frames) or a flood. Floods run out of
            // tokens and earn strikes.
            self.charge(from);
            return;
        };
        let mut last = None;
        for bytes in entries {
            if budget == 0 {
                self.charge(from);
                break;
            }
            budget -= 1;
            self.stats.entries_received += 1;
            // The ID is the hash of the bytes: skip known entries before
            // paying for decoding and the signature check.
            let id = pooch_crypto::hash_blake3(&bytes);
            last = Some(id);
            if self.store.contains(&id) || self.parked.contains_key(&id) {
                self.stats.duplicates += 1;
                continue;
            }
            let e = match SignedEntry::decode(&bytes) {
                Ok(e) => e,
                Err(err) => {
                    self.reject(from, RejectReason::InvalidEntry(err.to_string()));
                    return;
                }
            };
            let class = self.class_of(&e.entry().log);
            if self.paused.contains_key(&(from, class)) {
                continue; // it waits there
            }
            match self.try_insert(e, from) {
                Inserted::New | Inserted::Parked => {}
                Inserted::Known => self.stats.duplicates += 1,
                Inserted::Invalid(err) => {
                    self.reject(from, RejectReason::InvalidEntry(err.to_string()));
                    return;
                }
            }
            if !self.peers.contains_key(&from) {
                return; // rejected while inserting
            }
        }
        let last = last.filter(|id| self.store.contains(id));
        if let Some(p) = self.peers.get_mut(&from) {
            if let Some(id) = last {
                p.has_too(id);
            }
            if let Some(r) = p.inflight.get_mut(&req) {
                r.budget = budget;
            }
        }
    }

    fn on_done(&mut self, from: PeerId, req: u64, not_found: &[EntryId]) {
        let Some(r) = self
            .peers
            .get_mut(&from)
            .and_then(|p| p.inflight.remove(&req))
        else {
            self.charge(from); // late or duplicate
            return;
        };
        let not_found: BTreeSet<EntryId> = not_found.iter().copied().collect();
        for id in r.ids {
            let Some(m) = self.missing.get_mut(&id) else {
                continue;
            };
            if m.requested == Some(from) {
                m.requested = None;
            }
            if not_found.contains(&id) {
                if m.claimed_by.contains(&from) {
                    // An honest peer never loses an entry it advertised or
                    // built on.
                    self.reject(from, RejectReason::LiedAboutHaving(id));
                    return;
                }
                m.tried.insert(from);
            }
        }
    }

    fn abandon(&mut self, id: &EntryId) {
        self.stats.abandoned += 1;
        self.missing.remove(id);
        // Anything waiting on it cannot be stored for now.
        if let Some(waiters) = self.waiting_on.remove(id) {
            for w in waiters {
                self.drop_parked(&w);
            }
        }
    }

    // ------------------------------------------------------------------
    // Storing entries
    // ------------------------------------------------------------------

    /// Inserts a received entry, parking it if dependencies are missing and
    /// waking anything that was waiting on it.
    fn try_insert(&mut self, e: SignedEntry, from: PeerId) -> Inserted {
        let id = e.id();
        if self.store.contains(&id) || self.parked.contains_key(&id) {
            return Inserted::Known;
        }
        let first = self.insert_one(e, from, self.bringer(from));
        if matches!(first, Inserted::New) {
            self.wake(id);
        }
        first
    }

    /// Retries everything that was waiting on `id`, transitively. A work
    /// queue, so long chains do not recurse.
    fn wake(&mut self, id: EntryId) {
        let mut queue: VecDeque<EntryId> = VecDeque::from([id]);
        while let Some(done) = queue.pop_front() {
            let Some(waiters) = self.waiting_on.remove(&done) else {
                continue;
            };
            for w in waiters {
                let ready = self.parked.get_mut(&w).is_some_and(|p| {
                    p.waiting.remove(&done);
                    p.waiting.is_empty()
                });
                if !ready {
                    continue;
                }
                let Some(p) = self.unpark(&w) else {
                    continue;
                };
                match self.insert_one(p.entry, p.from, p.by) {
                    Inserted::New => queue.push_back(w),
                    Inserted::Invalid(err) => {
                        if self.peers.contains_key(&p.from) {
                            self.reject(p.from, RejectReason::InvalidEntry(err.to_string()));
                        }
                    }
                    Inserted::Known | Inserted::Parked => {}
                }
            }
        }
    }

    /// **The server's door.** Every way of storing an entry from somebody
    /// else asks this first: syncing, entries that had been waiting, and
    /// whatever is handed over on the control channel
    /// ([`SyncNode::take_in`]). `None` for an entry that can't be judged yet
    /// because something it builds on is missing: that isn't stored either,
    /// and it is asked again once everything is there.
    ///
    /// Members take everything the server has: they all come to the same
    /// answer from the same entries.
    ///
    /// Every answer but "wait" costs points ([`allowance`]), a
    /// refusal too: it is as much work. A stolen device mustn't use up the
    /// points that get rid of it. So the removal of a device goes only by
    /// what the one that signed it has used, up to twice as much, if that
    /// one is the person's now; and somebody's recoveries have a share of
    /// their own first ([`SyncNode::pays_for_recovery`]).
    fn door(&mut self, e: &SignedEntry, by: Option<Bringer>) -> Option<NotTaken> {
        let f = e.entry();
        let here = |id: &EntryId| self.store.contains(id);
        let log_here = self.class_of(&f.log) != LogClass::Content || here(&f.log);
        if self.cfg.role != Role::Server
            || here(&e.id())
            || !log_here
            || !f.parents.iter().chain(&f.auth_heads).all(here)
        {
            return None;
        }
        // It is getting its own history back, or is shown a part of it.
        // (What has to wait is asked about again, so it isn't paid yet.)
        let mine = self.cfg.signer.as_ref().map(|s| s.key.public());
        let waits = self.held.contains(&f.author)
            && f.log == self.store.community()
            && f.kind != Kind::IDENTITY_RECOVER;
        let its_own =
            mine == Some(f.device) || (self.lost_something() && (waits || self.give_back(e, by)));
        if f.log != self.store.community() {
            let why = if its_own {
                None
            } else {
                self.closed_for(e, by)
            };
            self.stats.kept_out += u64::from(why.is_some());
            return why;
        }
        if its_own {
            return self.closed_to(e);
        }
        let class = LogClass::Membership;
        let payers = match f.kind {
            Kind::IDENTITY_RECOVER => self.pays_for_recovery(e, by),
            _ => self.payers(e, by),
        };
        let full = |p: &Payer| match p {
            Payer::Codes(_) => false, // looked at already
            _ => self.used(class, p) >= most(class),
        };
        let used_up = match f.kind {
            Kind::DEVICE_REMOVE if self.is_device_of(&f.device, &f.author) => {
                self.used(class, &Payer::Device(f.device)) >= 2 * most(class)
            }
            _ => payers.iter().any(full),
        };
        if used_up {
            return Some(NotTaken::TooMuch);
        }
        let closed = self.closed_to(e);
        if closed != Some(NotTaken::Waits) {
            let payers = match closed {
                None => payers,
                Some(_) => who_brought(e, by),
            };
            self.pay(class, payers, 1 + e.bytes().len() as u64 / 4096);
        }
        closed
    }

    /// Whether `e` still passes for a part of this server's own history,
    /// which it is getting back. That can't be told from the entry, and
    /// whoever keeps one of those back decides how long it takes. So each
    /// person and device can bring so much of each kind of log
    /// ([`crate::GivenBack`]), and all of them twice that, once while this
    /// server runs. What the owner brings doesn't count towards the second:
    /// others can't use that up first. It isn't taken off what they may add.
    /// The rest comes in as anything else does, only more slowly.
    fn give_back(&mut self, e: &SignedEntry, by: Option<Bringer>) -> bool {
        let class = self.class_of(&e.entry().log);
        let each = match class {
            LogClass::Membership => self.cfg.limits.given_back.membership,
            LogClass::Content => self.cfg.limits.given_back.content,
            LogClass::Key => self.cfg.limits.given_back.keys,
        };
        let who = who_brought(e, by);
        let owner = self.store.membership().owner();
        let owns = |p: &Payer| match p {
            Payer::Person(who) => *who == owner,
            Payer::Device(device) => self.is_device_of(device, &owner),
            Payer::Codes(_) => false,
        };
        let all = (!who.iter().any(owns)).then_some(None);
        let who = who.into_iter().map(Some).chain(all);
        let who: Vec<_> = who.map(|p| (class, p)).collect();
        let full = |p: &(LogClass, Option<Payer>)| {
            let most = if p.1.is_some() { each } else { 2 * each };
            self.given_back.get(p).is_some_and(|n| *n >= most)
        };
        if who.iter().any(full) {
            return false;
        }
        for p in who {
            *self.given_back.entry(p).or_default() += points(e);
        }
        true
    }

    /// Who is at the other end of a connection. If nobody has said
    /// ([`SyncNode::belongs_to`]), one made up from its key.
    fn bringer(&self, peer: PeerId) -> Bringer {
        let who = self.people.get(&peer).copied();
        who.unwrap_or((Hash(peer.0), PublicKey(peer.0)))
    }

    /// Who pays for one that is taken: also the device that signed it, and
    /// the person whose name is on it if that device is theirs now. Whoever
    /// has the key of one that was removed can sign with it for ever, as if
    /// from before; that is nothing its former owner could stop.
    fn payers(&self, e: &SignedEntry, by: Option<Bringer>) -> BTreeSet<Payer> {
        let (device, author) = (e.entry().device, e.author_identity());
        let mut all = who_brought(e, by);
        all.insert(Payer::Device(device));
        if self.is_device_of(&device, &author) {
            all.insert(Payer::Person(author));
        }
        all
    }

    /// Who pays for a recovery. While the person has some of their
    /// [`RECOVERIES`] left, only those: whatever else was used up, by a
    /// thief too, holds up none. After that everybody who pays for other
    /// entries, and the person, whose key it was.
    ///
    /// The person pays only if the key is one that can speak for them now.
    /// A server that is getting its history back takes others too, and
    /// anybody can sign those with somebody else's name on them.
    ///
    /// Nor does somebody have that share whom nobody ever let in: anybody
    /// can make up people with codes, at one point each, and whoever syncs
    /// those pays. One that is handed over goes by it all the same, or it
    /// would have no limit: nobody brought it, and its key is a new one
    /// each time, with nothing used up. (That is also why a restored server
    /// that doesn't know yet who was let in takes it from its person.)
    fn pays_for_recovery(&self, e: &SignedEntry, by: Option<Bringer>) -> BTreeSet<Payer> {
        let f = e.entry();
        let mut payers = self.payers(e, by);
        let view = self.store.membership();
        let real = || by.is_none() || view.was_let_in(&f.author);
        if view.recovery_key_open(&f.author, &f.device) == Some(true) && real() {
            let own = Payer::Codes(f.author);
            if self.used(LogClass::Membership, &own) <= (RECOVERIES - 1) * RECOVERY_EVERY {
                return BTreeSet::from([own]);
            }
            payers.insert(Payer::Person(f.author));
        }
        payers
    }

    /// What somebody has used up, in ticks until all of it is back.
    fn used(&self, class: LogClass, who: &Payer) -> u64 {
        let used = self.used.get(&(class, *who));
        used.map_or(0, |u| u.now(self.time()))
    }

    fn pay(&mut self, class: LogClass, who: BTreeSet<Payer>, points: u64) {
        let (time, (_, every)) = (self.time(), allowance(class));
        for p in who {
            // A device gets a point back in twice the time, and so has as
            // many ticks to use up as the person with half the points.
            let ticks = match p {
                Payer::Person(_) => points * every,
                Payer::Device(_) => 2 * points * every,
                Payer::Codes(_) => RECOVERY_EVERY,
            };
            self.used.entry((class, p)).or_default().add(time, ticks);
        }
    }

    /// The door for everything but the membership log: messages and what
    /// goes with them, and the key log.
    ///
    /// - What its author wasn't allowed to write, by what they knew, is
    ///   refused for good ([`CommunityStore::never_allowed`]). Otherwise
    ///   anybody could fill a log in the name of keys made up for it.
    /// - Whoever pays must have points left ([`allowance`]).
    /// - A person may have only [`LOOSE_ENDS`]. All heads are in the server's
    ///   list, so that stays short.
    /// - And so many logs ([`pooch_log::LogLimits`]), for the same reason.
    ///
    /// What the points and the ends hold back isn't lost: it waits on the
    /// device that has it, and is taken later. So is the start of a log once
    /// somebody else has written in it, or there is room again.
    fn closed_for(&mut self, e: &SignedEntry, by: Option<Bringer>) -> Option<NotTaken> {
        let f = e.entry();
        if !f.auth_heads.iter().all(|h| self.store.contains(h)) {
            return None; // it is asked again once they are there
        }
        let class = self.class_of(&f.log);
        let full = |n: &Self, who: &BTreeSet<Payer>| {
            let mut who = who.iter();
            who.any(|p| n.used(class, p) >= most(class))
        };
        let brought = who_brought(e, by);
        if full(self, &brought) {
            return Some(NotTaken::TooMuch);
        }
        let (never, looked_back) = self.store.look_back(e);
        if never.is_some() {
            self.pay(class, brought, REFUSED_POINTS);
            return Some(NotTaken::NeverCounted);
        }
        let payers = self.payers(e, by);
        let limits = self.cfg.limits.logs;
        if full(self, &payers) || !self.store.may_leave_an_end(e, limits) {
            if looked_back {
                self.pay(class, brought, REFUSED_POINTS);
            }
            return Some(NotTaken::TooMuch);
        }
        if self.store.is_unstarted(&f.log) && !self.may_start_a_log(&e.author_identity(), &f.device)
        {
            // Whoever hands in their own had no way to know, perhaps. The
            // rest of what they write has to go on.
            let own = by.is_some_and(|(_, device)| device == f.device);
            self.pay(class, brought, if own { 1 } else { REFUSED_POINTS });
            return Some(NotTaken::NoRoom);
        }
        let mut points = points(e);
        if f.kind == Kind::THREAD_OPEN {
            points += THREAD_POINTS;
        }
        if looked_back {
            points += REFUSED_POINTS;
        }
        self.pay(class, payers, points);
        None
    }

    fn is_device_of(&self, device: &PublicKey, who: &IdentityId) -> bool {
        let devices = self.store.membership().devices_of(who);
        devices.iter().any(|(k, _)| k == device)
    }

    /// Fetches nothing of one kind from `peer` for a while, and forgets what
    /// only it has: that would fill the table of what is missing. It says
    /// again what it has every few seconds.
    fn pause(&mut self, peer: PeerId, class: LogClass) {
        self.paused.insert((peer, class), self.time() + PAUSE);
        self.limited.extend(self.people.get(&peer).copied());
        let of_class: BTreeSet<EntryId> = self
            .missing
            .iter()
            .filter(|(_, m)| self.class_wanted(m) == class)
            .map(|(id, _)| *id)
            .collect();
        let waiting_on = &self.waiting_on;
        self.missing.retain(|id, m| {
            if !of_class.contains(id) {
                return true;
            }
            m.claimed_by.remove(&peer);
            !m.claimed_by.is_empty() || waiting_on.contains_key(id)
        });
    }

    /// What [`SyncNode::door`] goes by, but for the points.
    fn closed_to(&self, e: &SignedEntry) -> Option<NotTaken> {
        let f = e.entry();
        let view = self.store.membership();
        // As long as there is one server, it takes no list but the one with
        // itself alone on it, also while it gets its history back. A list is
        // void as a whole if anybody on it was no member or had a rank. What
        // anybody said about somebody else can fall months later, and then
        // this server would be off the list, with everybody who came since.
        if let (Some(me), Ok(Body::ServerList(l))) =
            (&self.cfg.signer, Body::decode(f.kind, &f.body))
            && l.servers != [me.identity]
        {
            return Some(NotTaken::OtherServer);
        }
        if f.kind == Kind::IDENTITY_RECOVER {
            // It may not wait for itself, so before `held`.
            return if self.lost_something() {
                None
            } else if view.recovery_key_open(&f.author, &f.device) != Some(true) {
                Some(NotTaken::UsedCode)
            } else {
                (!view.left_out_by(e).is_empty()).then_some(NotTaken::HidesThings)
            };
        }
        if self.held.contains(&f.author) {
            return Some(NotTaken::Waits);
        }
        if let Ok(Body::ProtocolLevel(b)) = Body::decode(f.kind, &f.body)
            && b.level > pooch_wire::LEVEL
        {
            return Some(NotTaken::AboveOurs);
        }
        if !view.counted_when_signed(e) {
            return Some(NotTaken::NeverCounted);
        }
        // (A device that such a device *adds* never counts, by the rules,
        // as long as no code was used twice, which this door prevents. To
        // refuse it too would change nothing, except that others may have
        // built on it by the time this server gets its history back.)
        if self.lost_something() {
            return None;
        }
        let time = self.time();
        let since = self.recent.iter().filter(|(at, _)| time < at + GRACE);
        let new: BTreeSet<EntryId> = since.map(|(_, id)| *id).collect();
        let unseen = |voided: Vec<EntryId>| {
            (!voided.iter().all(|id| new.contains(id))).then_some(NotTaken::HasntSeen)
        };
        if f.kind == Kind::SERVER_LIST {
            return unseen(view.voided_by_list(e));
        }
        if f.kind != Kind::DEVICE_REMOVE {
            // This server lets everybody in. Whether it is in, and as what,
            // is the owner's to say and nobody else's, also while it is off
            // the list: the rules let an admin say it then, but that could
            // fall and count again long after the server is back on. And with
            // a stolen device of the owner's nobody can say it as if long
            // ago: that would put out everybody who came since. (Without a
            // key of its own it lets nobody in, and none of this applies.)
            let me = self.cfg.signer.as_ref()?;
            let body = Body::decode(f.kind, &f.body);
            if body.is_ok_and(|b| view.only_the_owner_may(&f.author, &b, &me.identity)) {
                return Some(NotTaken::NeverCounted);
            }
            return unseen(view.voided_by_ban_of_server(e, &me.identity, &me.key.public()));
        }
        let heads = view.heads();
        let out = |device| !view.device_valid_at(&f.author, device, &heads);
        if out(&f.device) {
            return Some(NotTaken::SignerOut);
        }
        // An app may sign it several times before the first comes back.
        if matches!(Body::decode(f.kind, &f.body), Ok(Body::DeviceRemove(b)) if out(&b.device)) {
            return Some(NotTaken::OutAlready);
        }
        unseen(view.voided_by_removal(e))
    }

    /// Whether a statement of this node's own lists something that it
    /// doesn't hold, or all of them are gone: its store was lost or put
    /// back to an earlier state. What it gets then is its own history, in an
    /// order that isn't the one things happened in. Any statement, not only
    /// the last: it may have signed a new one before it heard of the others.
    ///
    /// Asked on every tick, so it doesn't look through the statements: a
    /// community can have thousands, and each lists the heads of every log.
    pub fn lost_something(&self) -> bool {
        self.lost_all || !self.lost.is_empty()
    }

    /// Lets go of an entry that isn't taken, and of what waited for it.
    fn turn_away(&mut self, id: EntryId) {
        if self.turned_away.len() >= MAX_TURNED_AWAY {
            self.turned_away.clear();
        }
        self.turned_away.insert(id);
        self.let_go(id);
    }

    /// Lets go of an entry in `log`, for which there is no room yet, and of
    /// what waited for it.
    fn hold_back(&mut self, id: EntryId, log: LogId) {
        if self.no_room.len() >= MAX_TURNED_AWAY {
            self.no_room.clear();
        }
        self.no_room.insert(id, log);
        self.let_go(id);
    }

    /// Forgets that `id` is wanted, and what waited for it, until somebody
    /// says again that they have it.
    fn let_go(&mut self, id: EntryId) {
        self.missing.remove(&id);
        for w in self.waiting_on.remove(&id).unwrap_or_default() {
            self.drop_parked(&w);
        }
    }

    /// Sets an entry aside until everything in `deps` is there.
    fn park(&mut self, e: SignedEntry, from: PeerId, by: Bringer, deps: BTreeSet<EntryId>) -> bool {
        if self.parked.len() >= self.cfg.limits.max_parked {
            self.stats.parked_overflow += 1;
            return false;
        }
        let mine = self.parked_by.get(&from).copied().unwrap_or(0);
        if mine >= self.cfg.limits.max_parked_per_peer {
            self.reject(from, RejectReason::TooManyParked);
            return false;
        }
        self.stats.parked += 1;
        let id = e.id();
        for d in &deps {
            self.waiting_on.entry(*d).or_default().insert(id);
        }
        *self.parked_by.entry(from).or_insert(0) += 1;
        let entry = e;
        let waiting = deps;
        let parked = Parked {
            entry,
            from,
            by,
            waiting,
        };
        self.parked.insert(id, parked);
        true
    }

    /// One insert attempt, parking on missing dependencies.
    fn insert_one(&mut self, e: SignedEntry, from: PeerId, by: Bringer) -> Inserted {
        let id = e.id();
        match self.door(&e, Some(by)) {
            None => {}
            Some(NotTaken::TooMuch) => {
                let class = self.class_of(&e.entry().log);
                self.let_go(id);
                self.pause(from, class);
                return Inserted::Known;
            }
            Some(NotTaken::NoRoom) => {
                self.refused_a_log.insert(e.author_identity());
                self.room_changed = true; // their app doesn't know yet
                self.hold_back(id, e.entry().log);
                return Inserted::Known;
            }
            Some(NotTaken::Waits) => {
                let mark = hold_mark(&e.entry().author);
                if self.park(e, from, by, BTreeSet::from([mark])) {
                    // It is here: nobody has to be asked for it again.
                    self.missing.remove(&id);
                }
                return Inserted::Parked;
            }
            Some(why @ (NotTaken::UsedCode | NotTaken::HidesThings)) => {
                self.reject(from, RejectReason::BadRecovery(why));
                return Inserted::Known;
            }
            // Can happen to an honest app that was put out this moment. (Not
            // the last three, but it isn't cut off for those either: what
            // they cost is points.)
            Some(
                NotTaken::SignerOut
                | NotTaken::HasntSeen
                | NotTaken::OutAlready
                | NotTaken::NeverCounted
                | NotTaken::OtherServer
                | NotTaken::AboveOurs,
            ) => {
                self.turn_away(id);
                return Inserted::Known;
            }
        }
        match self.store.insert_signed(e.clone()) {
            Ok(ins) => {
                if !ins.new {
                    return Inserted::Known;
                }
                *self.stats.fetched_from.entry(from).or_insert(0) += 1;
                self.after_insert(&e);
                Inserted::New
            }
            Err(InsertError::MissingDependencies(deps)) => {
                if deps.iter().any(|d| self.turned_away.contains(d)) {
                    // It will never have what it builds on.
                    self.turn_away(id);
                    return Inserted::Known;
                }
                let (log, community) = (e.entry().log, self.store.community());
                let parents = e.entry().parents.clone();
                if !self.park(e, from, by, deps.iter().copied().collect()) {
                    return Inserted::Parked;
                }
                for d in &deps {
                    if !self.parked.contains_key(d) && !self.store.contains(d) {
                        // Parents are in the same log; auth heads and log
                        // creators are membership entries.
                        let hint = if parents.contains(d) { log } else { community };
                        self.add_missing(*d, Some(from), Some(hint));
                    }
                }
                Inserted::Parked
            }
            Err(InsertError::UnknownLog(_)) => {
                // Until this app is a newer one: that starts afresh.
                self.turn_away(id);
                Inserted::Known
            }
            Err(err) => Inserted::Invalid(err),
        }
    }

    fn unpark(&mut self, id: &EntryId) -> Option<Parked> {
        let p = self.parked.remove(id)?;
        if let Some(n) = self.parked_by.get_mut(&p.from) {
            *n = n.saturating_sub(1);
        }
        Some(p)
    }

    /// Drops a parked entry and, transitively, everything waiting on it.
    fn drop_parked(&mut self, id: &EntryId) {
        let mut queue = vec![*id];
        while let Some(x) = queue.pop() {
            if let Some(p) = self.unpark(&x) {
                for d in p.waiting {
                    if let Some(w) = self.waiting_on.get_mut(&d) {
                        w.remove(&x);
                        if w.is_empty() {
                            self.waiting_on.remove(&d);
                            if self
                                .missing
                                .get(&d)
                                .is_some_and(|m| m.claimed_by.is_empty())
                            {
                                self.missing.remove(&d);
                            }
                        }
                    }
                }
            }
            if let Some(waiters) = self.waiting_on.remove(&x) {
                queue.extend(waiters);
            }
        }
    }

    fn after_insert(&mut self, e: &SignedEntry) {
        self.stats.entries_inserted += 1;
        if let Some(j) = self.journal.as_mut() {
            j.push(e.bytes().to_vec());
        }
        self.missing.remove(&e.id());
        self.lost.remove(&e.id());
        if self.cfg.role == Role::Server && e.entry().log == self.store.community() {
            // These change whom a log counts for.
            if [
                Kind::BAN,
                Kind::UNBAN,
                Kind::VOID,
                Kind::DEVICE_REMOVE,
                Kind::IDENTITY_RECOVER,
            ]
            .contains(&e.entry().kind)
            {
                self.no_room.clear();
                self.room_changed = true;
            }
            let now = self.time();
            self.recent.retain(|(at, _)| now < at + GRACE);
            self.recent.push_back((now, e.id()));
        }
        let log = e.entry().log;
        if self.cfg.role == Role::Server && self.store.heads(&log) == [e.id()] {
            // Perhaps the first in it. What was held back in it no longer
            // starts it.
            self.no_room.retain(|_, l| *l != log);
            self.room_changed |= e.entry().parents.is_empty();
        }
        self.dirty_logs.insert(log);
        for on in self.pending_pairs.values_mut() {
            if on.as_ref().is_some_and(|on| on.contains(&e.id())) {
                *on = None;
                self.checks_dirty = true;
            }
        }
        if !self.pending_proofs.is_empty() {
            self.checks_dirty = true;
        }
    }

    // ------------------------------------------------------------------
    // Statements and fork proofs
    // ------------------------------------------------------------------

    /// Signs the next statement of this node's chain, when it is due (spike
    /// 2 for servers; spike 8 adds quiet points, the chain link, and admins
    /// sequencing while the server is out of reach).
    fn maybe_sign_statement(&mut self) {
        let Some(signer) = self.cfg.signer.as_ref() else {
            return;
        };
        let lim = &self.cfg.limits;
        let due = self
            .last_statement_at
            .is_none_or(|t| self.now >= t + lim.statement_every);
        if !due || self.mail_soon {
            return;
        }
        if self.cfg.role != Role::Server {
            // An admin sequences only without the server for a while, or
            // once the server has contradicted itself (it then anchors
            // nothing, so someone else must).
            if self.cfg.server_peer.is_some()
                && !self.server_lied()
                && self.now < self.last_server_session.unwrap_or(0) + lim.admin_statement_after
            {
                return;
            }
            if !self.store.is_sequencer(&signer.identity) {
                return;
            }
        }
        // Sign at a quiet point (nothing left to fetch), so a burst of sync
        // doesn't become a burst of statements; but not never.
        let quiet = self.missing.is_empty() && self.parked.is_empty();
        let overdue = self
            .last_statement_at
            .is_none_or(|t| self.now >= t + lim.statement_quiet_max);
        if !quiet && !overdue {
            return;
        }
        // Chain on our own last statement; the store's copy only after a
        // restart (statements relayed back to us were signed here).
        let key = signer.key.public();
        let last = self.last_statement.as_ref();
        let latest = last.or_else(|| self.store.latest_statement_of(&key));
        let latest = latest.cloned();
        // A signer that lost its store (it has signed before, but holds
        // none of its statements) or does not yet hold what its last
        // statement listed waits for sync: signing now would drop heads its
        // chain already stated, which every peer would take for a fork.
        if self.lost_something() || self.after_loss > 0 {
            return;
        }
        // (Before anything is worked out and signed: in a quiet community
        // that would be for nothing at every tick.)
        let heads = self.all_heads();
        if let Some(l) = latest
            .as_ref()
            .filter(|l| l.signer == signer.identity && l.lists(heads.clone()))
            .filter(|l| self.mail.is_none_or(|root| root == l.mail))
        {
            // Nothing new to state. A server that just restarted still has
            // to say its last statement again: its peers' connections are
            // new, and they don't send until they heard it on this one.
            if self.cfg.role == Role::Server && self.last_statement.is_none() {
                let l = l.clone();
                self.last_statement = Some(l.clone());
                for peer in self.ready_peers() {
                    self.send_statement(peer, l.clone());
                }
            }
            return;
        }
        let last = latest.as_ref().map_or(0, |s| s.seq);
        let seq = last.max(self.cfg.stated) + 1;
        // The first one of a device builds on what another device of the
        // same signer stated last, as far as that is known here: about what
        // that one covers, it has nothing to say.
        let before = latest
            .clone()
            .or_else(|| self.store.statement_before(&signer.identity, &key).cloned());
        let step = before.as_ref().and_then(|l| self.store.step_after(l));
        let mail = match (self.cfg.role, self.mail) {
            (Role::Server, Some(root)) => root,
            // Nobody else can work it out, and nobody can tell it from the
            // root of a tree.
            (Role::Server, None) => {
                let nothing = signer.key.sign(format!("no mail, {seq}").as_bytes());
                pooch_crypto::hash_blake3(&nothing.0)
            }
            _ => Hash::ZERO,
        };
        let s = HeadsStatement::sign_with_mail(
            &signer.key,
            self.store.community(),
            signer.identity,
            (seq, before.as_ref().map(HeadsStatement::id), step),
            mail,
            heads,
        );
        match self.store.add_statement(s.clone()) {
            StatementAdded::Kept | StatementAdded::Held => {}
            // A server states its view even if nobody listed it (then nobody
            // anchors on it): until it was heard, nobody sends anything.
            _ if self.cfg.role == Role::Server => {}
            _ => {
                // Not again on every tick.
                self.last_statement_at = Some(self.now);
                return;
            }
        }
        self.stmt_seq = seq;
        self.stats.statements_signed += 1;
        self.last_statement = Some(s.clone());
        self.last_statement_at = Some(self.now);
        for peer in self.ready_peers() {
            self.send_statement(peer, s.clone());
        }
    }

    /// Spike 8: announces the statements this node keeps, so peers fetch
    /// the ones they lack.
    fn send_statement_ids(&mut self, to: PeerId) {
        // With the evidence of forks, so that everybody learns of them, and
        // with the last ones that stand, which may not be kept for good.
        let mut ids = self.store.statement_ids();
        ids.extend(self.store.open_statement_ids());
        ids.sort_unstable();
        ids.dedup();
        let chunks = ids.chunks(MAX_IDS);
        let msgs: Vec<Message> = chunks.map(|c| Message::StatementIds(c.to_vec())).collect();
        if !msgs.is_empty() {
            self.send_all(to, &msgs);
        }
    }

    fn on_statement_ids(&mut self, from: PeerId, ids: Vec<pooch_wire::Hash>) {
        let cap = self.cfg.limits.max_statements.max(1);
        if self.wanted_statements.len() > 16 * cap {
            self.wanted_statements.clear();
        }
        let want: Vec<pooch_wire::Hash> = ids
            .into_iter()
            .filter(|id| {
                !self.store.has_statement(id)
                    && !self.skip_statements.contains(id)
                    && !self.wanted_statements.contains(id)
            })
            .take(cap)
            .collect();
        if want.is_empty() {
            return;
        }
        self.wanted_statements.extend(want.iter().copied());
        self.send(from, &Message::WantStatements(want));
    }

    fn on_want_statements(&mut self, from: PeerId, ids: Vec<pooch_wire::Hash>) {
        let cap = self.cfg.limits.max_statements.max(1);
        let held = ids.iter().take(cap);
        let mut held: Vec<HeadsStatement> = held
            .filter_map(|id| self.known_statement(id).cloned())
            .collect();
        // The first one whole, and each of the others as what differs from
        // the one before: whoever asks for one alone may hold nothing that
        // it could build on.
        held.sort_by_key(|s| (s.chain(), s.seq));
        let mut last: Option<HeadsStatement> = None;
        for s in held {
            let d = StatementDelta::new(&s, last.as_ref().filter(|l| l.chain() == s.chain()));
            if let Some(p) = self.peers.get_mut(&from) {
                p.sent_statements.insert(d.id());
            }
            self.send(from, &Message::Statement(Box::new(d)));
            last = Some(s);
        }
    }

    /// A statement that this node holds, for whatever reason.
    fn known_statement(&self, id: &pooch_wire::Hash) -> Option<&HeadsStatement> {
        let last = || self.last_statement.as_ref().filter(|s| s.id() == *id);
        let theirs = || self.statements.iter().find(|((_, i), _)| i == id);
        let kept = self.store.statement(id).or_else(last);
        kept.or_else(|| theirs().map(|(_, s)| s))
    }

    /// Spike 8: hands a verified statement to the store's book, and passes
    /// it on if it was new and kept.
    fn book_statement(&mut self, s: HeadsStatement, from: Option<PeerId>) {
        let id = s.id();
        self.wanted_statements.remove(&id);
        let added = self.store.add_statement(s.clone());
        if !self.store.has_statement(&id) {
            // Not a sequencer's, or not needed.
            self.skip_statement(id);
        }
        if !matches!(added, StatementAdded::Kept | StatementAdded::Held) {
            return;
        }
        if self.cfg.signer.as_ref().map(|k| k.key.public()) == Some(s.device) {
            // Its own, and somebody else had to bring it.
            self.lost_all = false;
            let lost = heads_in(&s).filter(|h| !self.store.contains(h));
            self.lost.extend(lost);
        }
        let from_server = self.cfg.server_key == Some(s.device);
        for peer in self.ready_peers() {
            // The server never needs its own statements back.
            if Some(peer) != from && !(from_server && Some(peer) == self.cfg.server_peer) {
                self.send_statement(peer, s.clone());
            }
        }
    }

    /// Doesn't fetch it again before the round after something was stored.
    fn skip_statement(&mut self, id: Hash) {
        if self.skip_statements.len() > 16 * self.cfg.limits.max_statements.max(1) {
            self.skip_statements.clear();
        }
        self.skip_statements.insert(id);
    }

    fn send_statement(&mut self, to: PeerId, s: HeadsStatement) {
        let id = s.id();
        let Some(p) = self.peers.get_mut(&to) else {
            return;
        };
        if p.sent_statements.contains(&id) {
            return;
        }
        // It has the one before, unless that was lost: then it asks.
        let before = s.prev.filter(|b| p.sent_statements.contains(b));
        if p.sent_statements.len() > 4 * self.cfg.limits.max_statements {
            p.sent_statements.clear();
        }
        p.sent_statements.insert(id);
        let base = before.and_then(|b| self.known_statement(&b));
        let d = StatementDelta::new(&s, base);
        self.send(to, &Message::Statement(Box::new(d)));
    }

    fn on_statement(&mut self, from: PeerId, d: StatementDelta) {
        if !d.signed_for(&self.store.community()) {
            self.reject(from, RejectReason::BadStatement);
            return;
        }
        let id = d.id();
        let s = if let Some(s) = self.known_statement(&id) {
            s.clone()
        } else {
            let base = d.base().and_then(|b| self.known_statement(&b)).cloned();
            if d.base().is_some() && base.is_none() {
                // It builds on one that never arrived here, or isn't kept.
                if self.wanted_statements.insert(id) {
                    self.send(from, &Message::WantStatements(vec![id]));
                }
                return;
            }
            let Some(s) = d.on(base.as_ref()) else {
                self.reject(from, RejectReason::BadStatement);
                return;
            };
            s
        };
        if s.list_bytes() > self.cfg.limits.from_server {
            // Each can add to the one before, and two are always kept. No
            // people can make a list that long.
            return;
        }
        if let Some(p) = self.peers.get_mut(&from) {
            // Don't echo it back.
            p.sent_statements.insert(id);
        }
        // Spike 2: the server's own chain, watched for forks. Whether nothing
        // is missing here goes by it too, and without that nobody writes. So
        // it comes before any limit on what is kept.
        if self.cfg.role != Role::Server && self.cfg.server_key == Some(s.device) {
            self.on_server_statement(from, s.clone());
        }
        if self.store.lists_too_much(&s) {
            // Perhaps not any more, once this node has more of the logs. The
            // store notes that there is one.
            self.store.add_statement(s);
            self.wanted_statements.remove(&id);
            self.skip_statement(id);
            return;
        }
        // Spike 8: every sequencer's statements anchor entries.
        self.book_statement(s, Some(from));
    }

    fn on_server_statement(&mut self, from: PeerId, s: HeadsStatement) {
        let id = s.id();
        if let Some(p) = self.peers.get_mut(&from) {
            p.stated = true;
        }
        let k = (s.seq, id);
        // (Once the chain is proven forked, the rest of it is worth nothing.)
        if self.statements.contains_key(&k) || !self.proofs.is_empty() {
            return;
        }
        // Same seq, different content: equivocation by the server.
        let same: Vec<HeadsStatement> = self
            .statements
            .range((s.seq, pooch_wire::Hash::ZERO)..)
            .take_while(|((seq, _), _)| *seq == s.seq)
            .map(|(_, t)| t.clone())
            .collect();
        for t in same {
            let (earlier, later) = if t.id() < id {
                (t, s.clone())
            } else {
                (s.clone(), t)
            };
            self.add_proof(
                ForkProof {
                    earlier,
                    later,
                    kind: ForkKind::SameSeq,
                },
                None,
            );
        }
        self.statements.insert(k, s.clone());
        let bytes = |n: &Self| {
            n.statements
                .values()
                .map(HeadsStatement::list_bytes)
                .sum::<usize>()
        };
        while self.statements.len() > self.cfg.limits.max_statements
            || (self.statements.len() > 2 && bytes(self) > MAX_STATED)
        {
            self.statements.pop_first();
        }
        // Check against the neighbours in seq order; monotonicity is
        // transitive, so neighbours are enough.
        let below = self
            .statements
            .range(..(s.seq, pooch_wire::Hash::ZERO))
            .next_back()
            .map(|(k, _)| *k);
        let above = self
            .statements
            .range((s.seq.saturating_add(1), pooch_wire::Hash::ZERO)..)
            .next()
            .map(|(k, _)| *k);
        if let Some(b) = below {
            self.pending_pairs.insert((b, k), None);
        }
        if let Some(a) = above {
            self.pending_pairs.insert((k, a), None);
        }
        self.run_checks();
        // Gossip to the other members we sync with.
        let server = self.cfg.server_peer;
        for peer in self.ready_peers() {
            if peer != from && Some(peer) != server {
                self.send_statement(peer, s.clone());
            }
        }
    }

    /// True if `target` is `heads` or in their causal past within `log`.
    /// Requires every head to be stored.
    fn in_log_past(&self, heads: &[EntryId], target: &EntryId) -> bool {
        let mut seen: HashSet<EntryId> = HashSet::new();
        let mut stack: Vec<EntryId> = heads.to_vec();
        while let Some(x) = stack.pop() {
            if x == *target {
                return true;
            }
            if !seen.insert(x) {
                continue;
            }
            if let Some(e) = self.store.get(&x) {
                stack.extend(e.entry().parents.iter().copied());
            }
        }
        false
    }

    fn run_checks(&mut self) {
        let due = self.pending_pairs.iter().filter(|(_, on)| on.is_none());
        let pairs: Vec<Pair> = due.map(|(pair, _)| *pair).collect();
        for (a, b) in pairs {
            let (Some(earlier), Some(later)) = (self.statements.get(&a), self.statements.get(&b))
            else {
                self.pending_pairs.remove(&(a, b));
                continue;
            };
            match self.store.rollback(earlier, later) {
                // Asked again when one of those arrives.
                Err(missing) => {
                    let missing = missing.into_iter().map(|(_, e)| e).collect();
                    self.pending_pairs.insert((a, b), Some(missing));
                }
                Ok(found) => {
                    let proof = found.map(|(log, head)| ForkProof {
                        earlier: earlier.clone(),
                        later: later.clone(),
                        kind: ForkKind::Rollback { log, head },
                    });
                    self.pending_pairs.remove(&(a, b));
                    if let Some(p) = proof {
                        self.add_proof(p, None);
                    }
                }
            }
        }
        let pending = std::mem::take(&mut self.pending_proofs);
        for (p, from) in pending {
            self.check_proof(p, from);
        }
    }

    fn proof_valid_now(&self, p: &ForkProof) -> Option<bool> {
        let Some(key) = self.cfg.server_key else {
            return Some(false);
        };
        let c = self.store.community();
        if p.earlier.community != c
            || p.later.community != c
            || !signed_by(&p.earlier, &key)
            || !signed_by(&p.later, &key)
        {
            return Some(false);
        }
        match &p.kind {
            ForkKind::SameSeq => Some(p.earlier.seq == p.later.seq && p.earlier != p.later),
            ForkKind::Rollback { log, head } => {
                if p.earlier.seq >= p.later.seq || !p.earlier.heads_of(log).contains(head) {
                    return Some(false);
                }
                let later_heads = p.later.heads_of(log);
                if later_heads.iter().any(|h| !self.store.contains(h)) {
                    return None;
                }
                Some(!self.in_log_past(later_heads, head))
            }
        }
    }

    fn on_proof(&mut self, from: PeerId, p: ForkProof) {
        let key = (p.earlier.id(), p.later.id());
        if self.proof_ids.contains(&key) {
            return;
        }
        self.check_proof(p, from);
    }

    fn check_proof(&mut self, p: ForkProof, from: PeerId) {
        match self.proof_valid_now(&p) {
            Some(true) => self.add_proof(p, Some(from)),
            Some(false) => self.reject(from, RejectReason::BadProof),
            None => {
                // We need the later view's entries to check; the reporter
                // verified the proof, so it must have them.
                if let ForkKind::Rollback { log, .. } = &p.kind {
                    for h in p.later.heads_of(log).to_vec() {
                        if !self.store.contains(&h) && !self.parked.contains_key(&h) {
                            self.add_missing(h, Some(from), Some(*log));
                        }
                    }
                }
                if self.pending_proofs.len() < self.cfg.limits.max_pending_proofs {
                    self.pending_proofs.push((p, from));
                }
            }
        }
    }

    fn add_proof(&mut self, p: ForkProof, from: Option<PeerId>) {
        let key = (p.earlier.id(), p.later.id());
        if !self.proof_ids.insert(key) {
            return;
        }
        // Spike 8: the store finds the same fork from the two statements
        // and stops anchoring on that chain.
        self.book_statement(p.earlier.clone(), from);
        self.book_statement(p.later.clone(), from);
        if self.proofs.len() < self.cfg.limits.max_proofs {
            self.proofs.push(p.clone());
        }
        for peer in self.ready_peers() {
            if Some(peer) != from {
                self.send(peer, &Message::ForkProof(Box::new(p.clone())));
            }
        }
    }
}

/// Splits heads into `Heads` messages that each fit `max_frame`.
fn chunk_heads(logs: Vec<LogHeads>, max_frame: usize) -> Vec<Message> {
    let mut out = Vec::new();
    let mut cur: Vec<LogHeads> = Vec::new();
    let mut size = HEADS_OVERHEAD;
    let per_frame = (max_frame.saturating_sub(HEADS_OVERHEAD + log_heads_size(0)) / 34).max(1);
    for l in logs {
        // A log with more heads than fit in one frame is split.
        let pieces: Vec<LogHeads> = if l.heads.len() > per_frame {
            l.heads
                .chunks(per_frame)
                .map(|c| LogHeads {
                    log: l.log,
                    heads: c.to_vec(),
                })
                .collect()
        } else {
            vec![l]
        };
        for piece in pieces {
            let add = log_heads_size(piece.heads.len());
            let same_log = cur.last().is_some_and(|c| c.log == piece.log);
            if !cur.is_empty() && (size + add > max_frame || same_log) {
                out.push(Message::Heads(std::mem::take(&mut cur)));
                size = HEADS_OVERHEAD;
            }
            size += add;
            cur.push(piece);
        }
    }
    if !cur.is_empty() || out.is_empty() {
        out.push(Message::Heads(cur));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use pooch_wire::Hash;

    fn h(i: u32) -> Hash {
        let mut b = [0u8; 32];
        b[..4].copy_from_slice(&i.to_be_bytes());
        Hash(b)
    }

    /// A server that has signed statements and holds none lost its store,
    /// even if nobody has shown it one yet.
    #[test]
    fn a_store_that_was_lost_altogether_is_noticed() {
        use pooch_crypto::SigningKey;
        use pooch_wire::body::{CommunityGenesis, CommunityKind};
        let key = SigningKey::from_seed([1; 32]);
        let body = Body::CommunityGenesis(CommunityGenesis {
            name: "pack".into(),
            community_kind: CommunityKind::Standard,
            expires_at: None,
            recovery: SigningKey::from_seed([2; 32]).public(),
        });
        let g = pooch_wire::Entry {
            kind: body.kind(),
            body: body.encode(),
            ..pooch_wire::Entry::default()
        }
        .sign(&key);
        let server = |seq| {
            let mut cfg = NodeConfig::server(g.id(), key.duplicate());
            cfg.stated = seq;
            SyncNode::new(cfg, g.bytes()).unwrap()
        };
        let mut new = server(0);
        assert!(!new.lost_something(), "it never had anything");
        (1..100).for_each(|now| new.tick(now));
        let s = new.last_statement().unwrap().clone();
        assert_eq!(s.seq, 1);
        let mut lost = server(100);
        assert!(lost.lost_something());
        (1..100).for_each(|now| lost.tick(now));
        assert!(lost.last_statement().is_none(), "it signs nothing");
        // One of its own turns up, and it has all that this one lists.
        lost.book_statement(s, None);
        assert!(!lost.lost_something());
    }

    /// It has lost its entries as well, and the first who comes back brings
    /// only an older statement. It doesn't sign on top of that: a moment
    /// later somebody has the last one, and what that one lists.
    #[test]
    fn a_signer_that_lost_everything_waits_for_later_statements() {
        use pooch_crypto::SigningKey;
        use pooch_wire::body::{CommunityGenesis, CommunityKind, ProfileSet};
        let key = SigningKey::from_seed([1; 32]);
        let body = Body::CommunityGenesis(CommunityGenesis {
            name: "pack".into(),
            community_kind: CommunityKind::Standard,
            expires_at: None,
            recovery: SigningKey::from_seed([2; 32]).public(),
        });
        let g = pooch_wire::Entry {
            kind: body.kind(),
            body: body.encode(),
            ..pooch_wire::Entry::default()
        }
        .sign(&key);
        let c = g.id();
        let name = Body::ProfileSet(ProfileSet {
            name: "Ana".into(),
            avatar: None,
        });
        let e = pooch_wire::Entry {
            community: c,
            log: c,
            kind: name.kind(),
            author: c,
            seq: 1,
            parents: vec![c],
            body: name.encode(),
            ..pooch_wire::Entry::default()
        }
        .sign(&key);
        let mut server = SyncNode::new(NodeConfig::server(c, key.duplicate()), g.bytes()).unwrap();
        (1..50).for_each(|now| server.tick(now));
        let first = server.last_statement().unwrap().clone();
        server.add_local(e.bytes()).unwrap();
        (50..100).for_each(|now| server.tick(now));
        let second = server.last_statement().unwrap().clone();
        assert_eq!((first.seq, second.seq), (1, 2));
        let mut cfg = NodeConfig::server(c, key);
        cfg.stated = 100;
        let mut lost = SyncNode::new(cfg, g.bytes()).unwrap();
        lost.book_statement(first, None);
        (1..50).for_each(|now| lost.tick(now));
        assert!(lost.last_statement().is_none(), "there may be more");
        lost.book_statement(second, None);
        (50..1000).for_each(|now| lost.tick(now));
        assert!(lost.last_statement().is_none(), "it lacks an entry");
        assert!(lost.store().statement_forks().is_empty());
    }

    /// Everything that it had said was more than is kept, so nobody has one
    /// of its statements to give back. It doesn't wait for that: without its
    /// word nobody could write.
    #[test]
    fn a_server_whose_word_is_gone_still_states_what_it_has() {
        use pooch_crypto::SigningKey;
        use pooch_wire::body::{CommunityGenesis, CommunityKind};
        let key = SigningKey::from_seed([1; 32]);
        let body = Body::CommunityGenesis(CommunityGenesis {
            name: "pack".into(),
            community_kind: CommunityKind::Standard,
            expires_at: None,
            recovery: SigningKey::from_seed([2; 32]).public(),
        });
        let g = pooch_wire::Entry {
            kind: body.kind(),
            body: body.encode(),
            ..pooch_wire::Entry::default()
        }
        .sign(&key);
        let mut store = CommunityStore::new(g.bytes()).unwrap();
        store.restore_forgotten(g.id(), None);
        let mut cfg = NodeConfig::server(g.id(), key);
        cfg.stated = 100;
        let mut node = SyncNode::from_store(cfg, store);
        // (It waits a moment with somebody there.)
        let peer = PeerId([5; 32]);
        node.peer_up(peer);
        let hello = Message::Hello {
            community: g.id(),
            role: Role::Member,
            direct: false,
        };
        node.handle_frame(peer, &hello.encode());
        (1..200).for_each(|now| node.tick(now));
        assert_eq!(node.last_statement().map(|s| s.seq), Some(101));
    }

    /// A server that goes on as a new device starts with number 1, on top of
    /// what its last device had stated, also if nothing else is new.
    #[test]
    fn a_new_device_starts_a_line_on_the_last_one() {
        use pooch_crypto::SigningKey;
        use pooch_wire::body::{CommunityGenesis, CommunityKind, DeviceChange};
        let keys = [1, 3].map(|n| SigningKey::from_seed([n; 32]));
        let body = Body::CommunityGenesis(CommunityGenesis {
            name: "pack".into(),
            community_kind: CommunityKind::Standard,
            expires_at: None,
            recovery: SigningKey::from_seed([2; 32]).public(),
        });
        let g = pooch_wire::Entry {
            kind: body.kind(),
            body: body.encode(),
            ..pooch_wire::Entry::default()
        }
        .sign(&keys[0]);
        let (c, device) = (g.id(), keys[1].public());
        let add = Body::DeviceAdd(DeviceChange { device });
        let add = pooch_wire::Entry {
            community: c,
            log: c,
            kind: add.kind(),
            author: c,
            seq: 1,
            parents: vec![c],
            body: add.encode(),
            ..pooch_wire::Entry::default()
        }
        .sign(&keys[0]);
        let of = |n: usize| NodeConfig::server(c, keys[n].duplicate());
        let mut old = SyncNode::new(of(0), g.bytes()).unwrap();
        (1..50).for_each(|now| old.tick(now));
        old.add_local(add.bytes()).unwrap();
        (50..100).for_each(|now| old.tick(now));
        let last = old.last_statement().unwrap().clone();
        assert_eq!(last.seq, 2);
        let mut new = SyncNode::from_store(of(1), old.store().clone());
        (1..100).for_each(|now| new.tick(now));
        let s = new.last_statement().unwrap();
        assert_eq!((s.seq, s.prev, s.device), (1, Some(last.id()), device));
        assert_eq!(s.logs, last.logs);
        assert!(new.store().statement_forks().is_empty());
    }

    /// `step` leads to the last statement at which somebody or some device
    /// was put out, past all others: those are let go of first.
    #[test]
    fn a_step_names_the_last_one_that_put_somebody_out() {
        use pooch_crypto::SigningKey;
        use pooch_wire::body::{CommunityGenesis, CommunityKind, DeviceChange};
        let key = SigningKey::from_seed([1; 32]);
        let sign = |body: Body, seq: u64, parents: Vec<EntryId>| {
            let c = parents.first().copied().unwrap_or(Hash::ZERO);
            pooch_wire::Entry {
                community: c,
                log: c,
                kind: body.kind(),
                author: c,
                seq,
                parents,
                body: body.encode(),
                ..pooch_wire::Entry::default()
            }
        };
        let g = sign(
            Body::CommunityGenesis(CommunityGenesis {
                name: "pack".into(),
                community_kind: CommunityKind::Standard,
                expires_at: None,
                recovery: SigningKey::from_seed([2; 32]).public(),
            }),
            0,
            Vec::new(),
        )
        .sign(&key);
        let c = g.id();
        let mut node = SyncNode::new(NodeConfig::server(c, key.duplicate()), g.bytes()).unwrap();
        let phone = |n: u8| DeviceChange {
            device: SigningKey::from_seed([n; 32]).public(),
        };
        let bodies = [
            Body::DeviceAdd(phone(10)),
            Body::DeviceAdd(phone(11)),
            Body::DeviceRemove(phone(10)),
            Body::DeviceAdd(phone(12)),
            Body::DeviceAdd(phone(13)),
            Body::DeviceRemove(phone(11)),
            Body::DeviceAdd(phone(14)),
            Body::DeviceAdd(phone(15)),
        ];
        let (mut now, mut on, mut said) = (0, c, Vec::new());
        for (n, body) in bodies.into_iter().enumerate() {
            let mut e = sign(body, n as u64 + 1, vec![on]);
            (e.community, e.log, e.author) = (c, c, c);
            let e = e.sign(&key);
            node.add_local(e.bytes()).unwrap();
            on = e.id();
            for _ in 0..50 {
                now += 1;
                node.tick(now);
            }
            said.push(node.last_statement().unwrap().clone());
        }
        let step = |n: usize| said[n].step;
        for n in 0..3 {
            assert_eq!(step(n), None, "nobody was put out before {n}");
        }
        for n in 3..6 {
            assert_eq!(step(n), Some(said[2].id()), "{n}");
        }
        for n in 6..8 {
            assert_eq!(step(n), Some(said[5].id()), "{n}");
        }
    }

    #[test]
    fn heads_chunks_fit_and_cover_everything() {
        for max_frame in [512usize, 2048, 30 * 1024] {
            let logs: Vec<LogHeads> = (0..40u32)
                .map(|i| LogHeads {
                    log: h(i),
                    heads: (0..(i * 7)).map(|j| h(10_000 + i * 1000 + j)).collect(),
                })
                .collect();
            let msgs = chunk_heads(logs.clone(), max_frame);
            let mut seen: BTreeMap<LogId, Vec<EntryId>> = BTreeMap::new();
            for m in &msgs {
                let bytes = m.encode();
                assert!(bytes.len() <= max_frame, "{} > {max_frame}", bytes.len());
                assert_eq!(Message::decode(&bytes).as_ref(), Ok(m));
                if let Message::Heads(ls) = m {
                    for l in ls {
                        seen.entry(l.log).or_default().extend(&l.heads);
                    }
                }
            }
            for l in logs {
                let mut got = seen.remove(&l.log).unwrap_or_default();
                got.sort();
                assert_eq!(got, l.heads);
            }
        }
    }

    #[test]
    fn empty_heads_still_send_one_message() {
        assert_eq!(chunk_heads(vec![], 1000), vec![Message::Heads(vec![])]);
    }
}
