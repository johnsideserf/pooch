//! Node configuration and resource limits.

use pooch_crypto::{PublicKey, SigningKey};
use pooch_transport::{MAX_FRAME, PeerId};
use pooch_wire::IdentityId;

use crate::msg::Role;

/// Resource limits. Every per-peer and global structure a remote peer can
/// make grow is capped by one of these, so a malicious peer can cost a
/// node only a bounded amount of memory and work before it is rejected.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Limits {
    /// IDs per `Want` (at most [`crate::msg::MAX_IDS`]).
    pub want_batch: usize,
    /// Most entries asked for in one `Want` (and sent back for one).
    pub max_entries_per_request: u32,
    /// Open requests per peer.
    pub max_inflight_per_peer: usize,
    /// Ticks before an unanswered request is retried.
    pub request_timeout: u64,
    /// Timeouts on one peer before another is tried for an entry.
    pub max_attempts: u32,
    /// Entries known to be missing (global).
    pub max_missing: usize,
    /// Entries held while their dependencies are fetched (global).
    pub max_parked: usize,
    /// Parked entries supplied by one peer; more and the peer is rejected.
    pub max_parked_per_peer: usize,
    /// Strikes (minor misbehaviour) before a peer is rejected.
    pub max_strikes: u32,
    /// One strike is forgiven every this many ticks (0: never), so rare
    /// honest noise never adds up to a rejection.
    pub strike_decay_every: u64,
    /// Ticks between `Hello` resends while a session is not confirmed both
    /// ways (frames can be lost).
    pub hello_every: u64,
    /// Message tokens a peer earns per tick (answers to our own requests
    /// are free).
    pub tokens_per_tick: u32,
    /// Token bucket size.
    pub token_burst: u32,
    /// `Want`s served per peer per tick; more is a strike.
    pub max_wants_served_per_tick: u32,
    /// Ticks between full heads exchanges (anti-entropy, for lossy
    /// transports).
    pub anti_entropy_every: u64,
    /// Ticks between two statements signed by a server.
    pub statement_every: u64,
    /// Spike 8: a sequencer signs when it has nothing left to fetch (a
    /// quiet point), or after this many ticks since its last statement
    /// even if it doesn't.
    pub statement_quiet_max: u64,
    /// Spike 8: an admin with a signing identity sequences after this
    /// many ticks without a session with the server (or at once if there
    /// is no server).
    pub admin_statement_after: u64,
    /// Server statements kept by a member.
    pub max_statements: usize,
    /// Fork proofs kept.
    pub max_proofs: usize,
    /// Proofs waiting for entries before they can be checked.
    pub max_pending_proofs: usize,
    /// What a server that is getting its lost history back takes from each
    /// person and each device beside what they may add anyway.
    pub given_back: GivenBack,
    /// How many threads and DMs people can start, as a server sees it.
    pub logs: pooch_log::LogLimits,
    /// The most bytes in what the community's server sends in parts, and in
    /// one of its lists.
    pub from_server: usize,
}

/// How much of each kind of log somebody can give back, in points: one per
/// entry, one for every full KiB of it, and one for every four it cites.
/// Everybody together gets twice that, and the owner what one gets beside it.
///
/// All of it is kept in memory, at about 1.7 kB a point (measured), so
/// 1.6 GB if everybody does their worst, and 2.3 GB if a device of the
/// owner's helps them: a server with 4 GB survives that. One device alone
/// can give back 200,000 messages with as many edits and reactions. (Files
/// aren't in these logs.)
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct GivenBack {
    /// The membership log. Everybody goes through all of it again with each
    /// change, for good (up to 0.2 s for 20,000 entries).
    pub membership: u64,
    /// Messages and what goes with them.
    pub content: u64,
    /// The key log.
    pub keys: u64,
}

impl Default for GivenBack {
    fn default() -> Self {
        GivenBack {
            membership: crate::PERSON_BURST,
            content: 400_000,
            keys: 50_000,
        }
    }
}

impl Default for Limits {
    fn default() -> Self {
        Limits {
            want_batch: 256,
            max_entries_per_request: 256,
            max_inflight_per_peer: 4,
            request_timeout: 20,
            max_attempts: 4,
            max_missing: 8192,
            max_parked: 8192,
            max_parked_per_peer: 2048,
            max_strikes: 32,
            strike_decay_every: 10,
            hello_every: 3,
            tokens_per_tick: 16,
            token_burst: 256,
            max_wants_served_per_tick: 16,
            anti_entropy_every: 25,
            statement_every: 3,
            statement_quiet_max: 20,
            admin_statement_after: 10,
            max_statements: 64,
            max_proofs: 16,
            max_pending_proofs: 16,
            given_back: GivenBack::default(),
            logs: pooch_log::LogLimits::default(),
            from_server: crate::parts::FROM_THE_SERVER,
        }
    }
}

/// Who signs this node's heads statements (spike 8): an identity and one
/// of its devices. Statements are signed with the device key; their
/// context string keeps them apart from entries.
#[derive(Debug)]
pub struct Signer {
    /// The identity (a server's, or an admin's).
    pub identity: IdentityId,
    /// The device key.
    pub key: SigningKey,
}

/// How a node takes part in sync.
#[derive(Debug)]
pub struct NodeConfig {
    /// Our role.
    pub role: Role,
    /// We chose Direct mode: we may sync with other Direct members, not
    /// only with the server (DD §4).
    pub direct: bool,
    /// The community server's transport identity (for members and agents).
    pub server_peer: Option<PeerId>,
    /// The device key that signs the server's heads statements (for
    /// members and agents: spike 2 fork detection and "heard from the
    /// server"). Spike 8: the server's device key.
    pub server_key: Option<PublicKey>,
    /// Spike 8: who signs this node's statements. A server signs as soon
    /// as its heads change (at quiet points); anyone else only while it is
    /// a sequencer and has had no server session for
    /// [`Limits::admin_statement_after`] ticks.
    pub signer: Option<Signer>,
    /// If this is more than the number of its last statement in the store,
    /// this signer has lost statements, and may have used every number up to
    /// this one. It goes on above it then, because a number used twice makes
    /// it a liar, and if it has none at all it waits until somebody brings
    /// one back. Otherwise its numbers have no gap ([`pooch_log::anchor`]).
    pub stated: u64,
    /// The frame budget: the smallest `max_frame` of the transports in use.
    pub max_frame: usize,
    /// Resource limits.
    pub limits: Limits,
}

impl NodeConfig {
    /// A member that syncs with `server` and verifies statements with
    /// `server_key`. Not Direct.
    pub fn member(server: PeerId, server_key: PublicKey) -> NodeConfig {
        NodeConfig {
            role: Role::Member,
            direct: false,
            server_peer: Some(server),
            server_key: Some(server_key),
            signer: None,
            stated: 0,
            max_frame: MAX_FRAME,
            limits: Limits::default(),
        }
    }

    /// A member of a community with no server (spike 8): it syncs Direct
    /// only.
    pub fn serverless() -> NodeConfig {
        NodeConfig {
            role: Role::Member,
            direct: true,
            server_peer: None,
            server_key: None,
            signer: None,
            stated: 0,
            max_frame: MAX_FRAME,
            limits: Limits::default(),
        }
    }

    /// The community server: identity `identity`, signing statements with
    /// its device key `key`.
    pub fn server(identity: IdentityId, key: SigningKey) -> NodeConfig {
        NodeConfig {
            role: Role::Server,
            direct: true,
            server_peer: None,
            server_key: Some(key.public()),
            signer: Some(Signer { identity, key }),
            stated: 0,
            max_frame: MAX_FRAME,
            limits: Limits::default(),
        }
    }

    /// Spike 8: lets this node sign statements as `identity` with device
    /// `key` when it is a sequencer and the server is out of reach.
    pub fn with_signer(mut self, identity: IdentityId, key: SigningKey) -> NodeConfig {
        self.signer = Some(Signer { identity, key });
        self
    }

    /// Sets the role (for agents).
    pub fn with_role(mut self, role: Role) -> NodeConfig {
        self.role = role;
        self
    }

    /// Sets Direct mode.
    pub fn with_direct(mut self, direct: bool) -> NodeConfig {
        self.direct = direct;
        self
    }

    /// Sets the frame budget (capped at [`MAX_FRAME`]).
    pub fn with_max_frame(mut self, max_frame: usize) -> NodeConfig {
        self.max_frame = max_frame.min(MAX_FRAME);
        self
    }

    /// Sets the limits.
    pub fn with_limits(mut self, limits: Limits) -> NodeConfig {
        self.limits = limits;
        self
    }
}
