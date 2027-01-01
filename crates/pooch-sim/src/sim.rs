//! The simulator: nodes, a scripted network, and checks.
//!
//! A [`Sim`] is a community with one server, members and agents (and
//! optionally adversaries), each running a [`SyncNode`] over its own
//! [`MemTransport`] on one shared [`MemNetwork`]. Every step:
//!
//! 1. the network advances one tick and delivers what is due;
//! 2. each node, in a fixed order, dials peers it should be connected to,
//!    handles its transport events, ticks its sync node and sends the
//!    output.
//!
//! Nothing reads a real clock or an unseeded random source, and every map
//! that is iterated is ordered, so the same seed and the same script give
//! the same run.
//!
//! Topology: members and agents dial the server; members that both chose
//! Direct also dial each other (lower index dials). Dials are retried every
//! few ticks while a link is down, so healing a partition or restarting a
//! node reconnects by itself.
//!
//! **MLS mode** ([`SimBuilder::mls`], spike 4): the server is an identity
//! too (a member and admin, first in the `server_list`), every node with
//! an identity runs a [`pooch_group::Engine`] after its sync tick and
//! inserts the key-log entries it returns, stores refuse plaintext
//! content, and [`Sim::post`] seals the message or queues it until the
//! engine can seal (§7.4). A crashed node keeps its engine state (it is
//! durable device state, like the key), saved and reloaded through
//! [`pooch_group::Engine::encode`]. A backup server
//! ([`SimBuilder::backup_server`]) is a Direct member listed second in
//! the server list: the sim does not dial several servers.

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::fmt;

use pooch_auth::CommunityState;
use pooch_crypto::{PublicKey, hash_blake3};
use pooch_group::{Blocked, Engine, GroupKind, HistoryPolicy};
use pooch_log::{ChannelView, CommunityStore, EntryStatus};
use pooch_sync::{ForkProof, Limits, LocalError, Message, NodeConfig, Output, Role, SyncNode};
use pooch_transport::{Frame, MAX_FRAME, PeerId, Transport, TransportEvent};
use pooch_transport_mem::{Faults, MemNetwork, MemTransport, SimRng};
use pooch_wire::body::{
    AgentCaps, AgentCert, AgentFlag, Ban, Body, ChannelCreate, ChannelMembers, ChannelSet,
    DeviceChange, DmOpen, MemberAdd, MemberRemove, Message as Msg, Role as Rank, RoleSet, Scope,
    ServerList, Unban, Void,
};
use pooch_wire::statement::HeadsStatement;
use pooch_wire::{CommunityId, EntryId, IdentityId, LogId, SignedEntry};

use crate::adversary::{Adversary, Attack};
use crate::author::{Author, key_from};

/// The first timestamp; entries are stamped `T0 + tick * 1000` (display
/// only, never used for authority).
pub const T0: u64 = 1_766_000_000_000;

/// Ticks between dial attempts while a link is down.
const REDIAL_EVERY: u64 = 4;

/// What a node is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NodeKind {
    /// The community server.
    Server,
    /// A human member's device.
    Member,
    /// An agent's daemon.
    Agent,
    /// A malicious peer running an [`Attack`].
    Adversary,
}

/// Simulator errors (bad scripts).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SimError {
    /// No node or channel with this name.
    Unknown(String),
    /// The node has no identity (the server, an adversary).
    NoAuthor(String),
    /// The node is crashed.
    Down(String),
    /// The node's store refused a local entry.
    Local(LocalError),
    /// The community's rules don't allow it, by what the node knows.
    NotAllowed,
    /// MLS mode: the message was queued; it is sent once the engine can
    /// seal it.
    Queued(Blocked),
    /// MLS mode: the node may never seal to this log (not a reader).
    Refused(Blocked),
}

impl fmt::Display for SimError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{self:?}")
    }
}

impl std::error::Error for SimError {}

/// Everything about a store that must be equal on converged replicas.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Snapshot {
    /// Each log's entries in display order.
    pub logs: BTreeMap<LogId, Vec<EntryId>>,
    /// Every entry's status.
    pub statuses: BTreeMap<EntryId, EntryStatus>,
    /// The resolved membership state.
    pub state: CommunityState,
    /// Equivocations found: (device, seq).
    pub equivocations: BTreeSet<(PublicKey, u64)>,
    /// Spike 8: statement chains found forked (they anchor nothing).
    pub forked_chains: BTreeSet<(IdentityId, PublicKey)>,
}

impl Snapshot {
    /// Takes a snapshot of a store.
    pub fn of(store: &CommunityStore) -> Snapshot {
        let c = store.community();
        let mut ids: Vec<LogId> = vec![c];
        for l in store.content_logs() {
            ids.push(l.id(c));
        }
        let mut logs = BTreeMap::new();
        let mut statuses = BTreeMap::new();
        for log in ids {
            let order = store.display_order(&log).unwrap_or_default();
            for id in &order {
                if let Some(s) = store.status(id) {
                    statuses.insert(*id, s);
                }
            }
            logs.insert(log, order);
        }
        let equivocations = store
            .equivocations()
            .iter()
            .map(|p| (p.device(), p.seq()))
            .collect();
        Snapshot {
            logs,
            statuses,
            state: store.membership().state(),
            equivocations,
            forked_chains: store.statement_forks().iter().map(|f| f.chain).collect(),
        }
    }

    /// Spike 8: entries pending (not yet anchored).
    pub fn pending(&self) -> BTreeSet<EntryId> {
        self.statuses
            .iter()
            .filter(|(_, s)| **s == EntryStatus::Pending)
            .map(|(id, _)| *id)
            .collect()
    }

    /// Accepted entries (valid, contested or flagged).
    pub fn accepted(&self) -> BTreeSet<EntryId> {
        self.statuses
            .iter()
            .filter(|(_, s)| s.is_accepted())
            .map(|(id, _)| *id)
            .collect()
    }

    /// Number of entries.
    pub fn len(&self) -> usize {
        self.statuses.len()
    }

    /// True if there are no entries (never: the genesis is always there).
    pub fn is_empty(&self) -> bool {
        self.statuses.is_empty()
    }
}

struct PersonSpec {
    name: String,
    rank: Rank,
    agent_of: Option<String>,
    direct: bool,
    /// A second device of this person (by name) instead of a new identity.
    device_of: Option<String>,
    /// Listed in the server list after the server (MLS mode).
    backup_server: bool,
    /// Agent caps the owner certifies (agents only).
    caps: Option<AgentCaps>,
    /// Identity made but not added yet (a later joiner).
    pending: bool,
}

impl PersonSpec {
    fn new(name: &str, rank: Rank) -> PersonSpec {
        PersonSpec {
            name: name.into(),
            rank,
            agent_of: None,
            direct: true,
            device_of: None,
            backup_server: false,
            caps: None,
            pending: false,
        }
    }
}

/// Builds a [`Sim`]: a server named `server`, an owner named `owner`, and
/// whoever else is added. Every member starts with only the community
/// genesis and backfills from the server.
pub struct SimBuilder {
    seed: u64,
    people: Vec<PersonSpec>,
    channels: Vec<String>,
    adversaries: Vec<(String, Attack, Vec<String>)>,
    max_frame: usize,
    limits: Limits,
    preload: bool,
    mls: bool,
    history: HistoryPolicy,
    delay_ms: u64,
    no_server: bool,
}

impl SimBuilder {
    /// A builder for a run with this seed.
    pub fn new(seed: u64) -> SimBuilder {
        SimBuilder {
            seed,
            people: vec![PersonSpec::new("owner", Rank::Owner)],
            channels: Vec::new(),
            adversaries: Vec::new(),
            max_frame: MAX_FRAME,
            limits: Limits::default(),
            preload: false,
            mls: false,
            history: HistoryPolicy::Everything,
            delay_ms: pooch_group::DEFAULT_DELAY_MS,
            no_server: false,
        }
    }

    /// Adds a member with a rank. Members are Direct by default.
    pub fn member(mut self, name: &str, rank: Rank) -> SimBuilder {
        self.people.push(PersonSpec::new(name, rank));
        self
    }

    /// Adds an agent owned and certified by `owner` (a member's name), with
    /// every cap.
    pub fn agent(mut self, name: &str, owner: &str) -> SimBuilder {
        let mut p = PersonSpec::new(name, Rank::Member);
        p.agent_of = Some(owner.into());
        self.people.push(p);
        self
    }

    /// Adds an agent with chosen caps.
    pub fn agent_with(mut self, name: &str, owner: &str, caps: AgentCaps) -> SimBuilder {
        let mut p = PersonSpec::new(name, Rank::Member);
        p.agent_of = Some(owner.into());
        p.caps = Some(caps);
        self.people.push(p);
        self
    }

    /// Makes `name` (already added with [`SimBuilder::member`] or
    /// [`SimBuilder::agent`]) a later joiner: its identity exists, but no
    /// one has added it yet ([`Sim::add_member`] does).
    pub fn pending(mut self, name: &str) -> SimBuilder {
        for p in &mut self.people {
            if p.name == name {
                p.pending = true;
            }
        }
        self
    }

    /// Adds a second device, named `name`, of the person `of`.
    pub fn device(mut self, name: &str, of: &str) -> SimBuilder {
        let mut p = PersonSpec::new(name, Rank::Member);
        p.device_of = Some(of.into());
        self.people.push(p);
        self
    }

    /// MLS mode (spike 4): real group encryption. See the module docs.
    pub fn mls(mut self) -> SimBuilder {
        self.mls = true;
        self
    }

    /// Spike 8: a community with no server at all: none in the server
    /// list, and the `server` node never runs. Members sync directly; the
    /// owner and admins sign heads statements.
    pub fn without_server(mut self) -> SimBuilder {
        self.no_server = true;
        self
    }

    /// Adds a backup server, an admin listed after the server in the
    /// server list (MLS mode: it also sequences and commits; spike 8: it
    /// signs heads statements while the server is out of reach).
    pub fn backup_server(mut self, name: &str) -> SimBuilder {
        let mut p = PersonSpec::new(name, Rank::Admin);
        p.backup_server = true;
        self.people.push(p);
        self
    }

    /// MLS mode: the servers' history policy (default: everything).
    pub fn history(mut self, policy: HistoryPolicy) -> SimBuilder {
        self.history = policy;
        self
    }

    /// MLS mode: wait per sequencer/committer priority step, in ms (one
    /// tick is 1000 ms).
    pub fn mls_delay(mut self, ms: u64) -> SimBuilder {
        self.delay_ms = ms;
        self
    }

    /// Makes a member not Direct: it syncs with the server only.
    pub fn not_direct(mut self, name: &str) -> SimBuilder {
        for p in &mut self.people {
            if p.name == name {
                p.direct = false;
            }
        }
        self
    }

    /// Adds a channel, created by the owner.
    pub fn channel(mut self, name: &str) -> SimBuilder {
        self.channels.push(name.into());
        self
    }

    /// Adds an adversary that dials `targets` and runs `attack`.
    pub fn adversary(mut self, name: &str, attack: Attack, targets: &[&str]) -> SimBuilder {
        self.adversaries.push((
            name.into(),
            attack,
            targets.iter().map(|t| t.to_string()).collect(),
        ));
        self
    }

    /// Sets every node's frame limit (transport and sync).
    pub fn max_frame(mut self, max_frame: usize) -> SimBuilder {
        self.max_frame = max_frame.min(MAX_FRAME);
        self
    }

    /// Sets every sync node's limits.
    pub fn limits(mut self, limits: Limits) -> SimBuilder {
        self.limits = limits;
        self
    }

    /// Gives every member the whole setup history up front instead of
    /// backfilling it.
    pub fn preload(mut self) -> SimBuilder {
        self.preload = true;
        self
    }

    /// Writes the setup history and creates the nodes.
    pub fn build(self) -> Sim {
        let seed = self.seed;
        let label = |what: &str, name: &str| format!("{seed}/{what}/{name}");
        let (mut owner, genesis) = Author::found(key_from(&label("device", "owner")), "pack", T0);
        let community = genesis.id();
        let mut setup = match CommunityStore::new(genesis.bytes()) {
            Ok(s) => s,
            Err(_) => unreachable_store(),
        };
        if self.mls {
            setup.require_sealed();
        }
        let mut history: Vec<SignedEntry> = vec![genesis.clone()];
        let mut authors: BTreeMap<String, Author> = BTreeMap::new();
        let mut identities: BTreeMap<String, IdentityId> = BTreeMap::new();
        identities.insert("owner".into(), owner.id());
        let put = |store: &mut CommunityStore, history: &mut Vec<SignedEntry>, e: SignedEntry| {
            if store.insert(e.bytes()).is_ok() {
                history.push(e);
            }
        };

        // The server is an identity, a member and an admin (spike 4 in MLS
        // mode; since spike 8 always, since it signs heads statements as a
        // sequencer).
        let server_author = if self.no_server {
            None
        } else {
            let heads = setup.heads(&community);
            let (a, g) = Author::new_identity(
                key_from(&label("device", "server")),
                community,
                &heads,
                None,
                T0,
            );
            identities.insert("server".into(), a.id());
            put(&mut setup, &mut history, g);
            let add =
                owner.membership(&setup, &Body::MemberAdd(MemberAdd { identity: a.id() }), T0);
            put(&mut setup, &mut history, add);
            let r = owner.membership(
                &setup,
                &Body::RoleSet(RoleSet {
                    target: a.id(),
                    role: Rank::Admin,
                }),
                T0,
            );
            put(&mut setup, &mut history, r);
            Some(a)
        };

        // Identities, joins and roles, in order.
        for p in self.people.iter().skip(1) {
            if let Some(of) = &p.device_of {
                // Another device of an existing person.
                let Some(&identity) = identities.get(of) else {
                    continue;
                };
                let key = key_from(&label("device", &p.name));
                let body = Body::DeviceAdd(DeviceChange {
                    device: key.public(),
                });
                let e = if of == "owner" {
                    owner.membership(&setup, &body, T0)
                } else if let Some(o) = authors.get_mut(of) {
                    o.membership(&setup, &body, T0)
                } else {
                    continue;
                };
                put(&mut setup, &mut history, e);
                identities.insert(p.name.clone(), identity);
                authors.insert(p.name.clone(), Author::new_device(key, identity));
                continue;
            }
            let agent_of = p.agent_of.as_ref().and_then(|o| identities.get(o).copied());
            let heads = setup.heads(&community);
            let (a, g) = Author::new_identity(
                key_from(&label("device", &p.name)),
                community,
                &heads,
                agent_of,
                T0,
            );
            identities.insert(p.name.clone(), a.id());
            put(&mut setup, &mut history, g);
            if let Some(owner_name) = &p.agent_of {
                let cert = Body::AgentCert(AgentCert {
                    agent: a.id(),
                    provider: "local".into(),
                    memory: false,
                    requested: p.caps.clone().unwrap_or_else(AgentCaps::all),
                    ask: Scope::default(),
                    command: Scope::default(),
                    expires_at: None,
                });
                let e = if owner_name == "owner" {
                    owner.membership(&setup, &cert, T0)
                } else if let Some(o) = authors.get_mut(owner_name) {
                    o.membership(&setup, &cert, T0)
                } else {
                    continue;
                };
                put(&mut setup, &mut history, e);
            }
            if p.pending {
                authors.insert(p.name.clone(), a);
                continue;
            }
            let add =
                owner.membership(&setup, &Body::MemberAdd(MemberAdd { identity: a.id() }), T0);
            put(&mut setup, &mut history, add);
            if p.rank != Rank::Member {
                let r = owner.membership(
                    &setup,
                    &Body::RoleSet(RoleSet {
                        target: a.id(),
                        role: p.rank,
                    }),
                    T0,
                );
                put(&mut setup, &mut history, r);
            }
            authors.insert(p.name.clone(), a);
        }
        let mut channels = BTreeMap::new();
        for ch in &self.channels {
            let e = owner.membership(
                &setup,
                &Body::ChannelCreate(ChannelCreate {
                    name: ch.clone(),
                    topic: String::new(),
                }),
                T0,
            );
            channels.insert(ch.clone(), e.id());
            put(&mut setup, &mut history, e);
        }
        if self.mls && !channels.contains_key("general") {
            let e = owner.membership(
                &setup,
                &Body::ChannelCreate(ChannelCreate {
                    name: "general".into(),
                    topic: String::new(),
                }),
                T0,
            );
            channels.insert("general".into(), e.id());
            put(&mut setup, &mut history, e);
        }
        {
            let mut servers: Vec<IdentityId> =
                identities.get("server").copied().into_iter().collect();
            for p in self.people.iter().filter(|p| p.backup_server) {
                if let Some(id) = identities.get(&p.name) {
                    servers.push(*id);
                }
            }
            let e = owner.membership(&setup, &Body::ServerList(ServerList { servers }), T0);
            put(&mut setup, &mut history, e);
        }
        authors.insert("owner".into(), owner);

        let net = MemNetwork::new(seed);
        let mut sim = Sim {
            seed,
            rng: SimRng::new(seed ^ 0x5eed_5eed_5eed_5eed),
            net: net.clone(),
            nodes: Vec::new(),
            index: BTreeMap::new(),
            identities,
            channels,
            genesis: genesis.clone(),
            community,
            setup_history: history,
            tick: 0,
            max_frame: self.max_frame,
            limits: self.limits.clone(),
            trace: Vec::new(),
            mls: self.mls,
            group_cfg: pooch_group::Config {
                delay_ms: self.delay_ms,
                compare: true,
                // (A tick is a second. So with an odd seed engines look only
                // every third time if nothing is new.)
                rest_ms: if self.seed % 2 == 1 { 3_000 } else { 1_000 },
                ..pooch_group::Config::default()
            },
            history_policy: self.history,
            backups: self
                .people
                .iter()
                .filter(|p| p.backup_server)
                .map(|p| p.name.clone())
                .collect(),
            clock_skip: 0,
            made: BTreeMap::new(),
            lost: Vec::new(),
        };
        let server_store = setup.clone();
        sim.add_node(
            "server",
            NodeKind::Server,
            true,
            server_author,
            Some(server_store),
        );
        if self.no_server {
            // The node exists (members still dial it) but never runs.
            let _ = sim.crash("server", true);
        }
        for p in &self.people {
            let kind = if p.agent_of.is_some() {
                NodeKind::Agent
            } else {
                NodeKind::Member
            };
            let author = authors.remove(&p.name);
            // Without a server, nobody else could backfill the setup.
            let store = (self.preload || self.no_server).then(|| setup.clone());
            sim.add_node(&p.name, kind, p.direct, author, store);
        }
        for (name, attack, targets) in self.adversaries {
            let author = Author::new_identity(
                key_from(&label("device", &name)),
                community,
                &[community],
                None,
                T0,
            )
            .0;
            let peer = sim.peer_of(&name);
            let transport = net.add_node_with_limit(peer, MAX_FRAME);
            let rng = sim.rng.fork();
            let targets: Vec<PeerId> = targets.iter().map(|t| sim.peer_of(t)).collect();
            sim.index.insert(name.clone(), sim.nodes.len());
            sim.nodes.push(SimNode {
                name: name.clone(),
                kind: NodeKind::Adversary,
                peer,
                transport,
                views: Vec::new(),
                view_of: BTreeMap::new(),
                censor: Vec::new(),
                author: None,
                direct: true,
                up: true,
                connected: BTreeSet::new(),
                last_dial: BTreeMap::new(),
                adversary: Some(Adversary::new(
                    attack,
                    genesis.clone(),
                    author,
                    targets,
                    rng,
                )),
                engine: None,
                saved_engine: None,
                outbox: VecDeque::new(),
                ahead: 0,
            });
        }
        sim
    }
}

/// `CommunityStore::new` only fails on a malformed genesis, which
/// `Author::found` never produces.
fn unreachable_store() -> ! {
    panic!("pooch-sim: the generated community genesis was refused")
}

/// One simulated node.
pub struct SimNode {
    name: String,
    kind: NodeKind,
    peer: PeerId,
    transport: MemTransport,
    /// Sync state. Always one, except for a server forking its view.
    views: Vec<SyncNode>,
    /// Which view serves which peer (forking server only).
    view_of: BTreeMap<PeerId, usize>,
    /// Per view: identities whose entries that view refuses to take in
    /// (forking server only).
    censor: Vec<BTreeSet<IdentityId>>,
    author: Option<Author>,
    direct: bool,
    up: bool,
    connected: BTreeSet<PeerId>,
    last_dial: BTreeMap<PeerId, u64>,
    adversary: Option<Adversary>,
    /// MLS mode: the group engine (`None` while crashed).
    engine: Option<Engine>,
    /// MLS mode: the engine's saved state while crashed.
    saved_engine: Option<Vec<u8>>,
    /// MLS mode: messages waiting until they can be sealed.
    outbox: VecDeque<(LogId, Body)>,
    /// How far its clock is ahead of everybody else's (ms).
    ahead: i64,
}

impl SimNode {
    /// MLS mode: the node's group engine.
    pub fn engine(&self) -> Option<&Engine> {
        self.engine.as_ref()
    }

    /// MLS mode: messages queued until they can be sealed.
    pub fn outbox_len(&self) -> usize {
        self.outbox.len()
    }

    /// The node's name.
    pub fn name(&self) -> &str {
        &self.name
    }

    /// What the node is.
    pub fn kind(&self) -> NodeKind {
        self.kind
    }

    /// The node's transport identity.
    pub fn peer(&self) -> PeerId {
        self.peer
    }

    /// True if the node is running.
    pub fn is_up(&self) -> bool {
        self.up
    }

    /// The node's (first) sync node; `None` for adversaries.
    pub fn sync(&self) -> Option<&SyncNode> {
        self.views.first()
    }

    /// All sync views (more than one only for a forking server).
    pub fn views(&self) -> &[SyncNode] {
        &self.views
    }

    /// The adversary state, for adversaries.
    pub fn adversary(&self) -> Option<&Adversary> {
        self.adversary.as_ref()
    }
}

/// A seeded, deterministic simulation of one community.
pub struct Sim {
    seed: u64,
    rng: SimRng,
    net: MemNetwork,
    nodes: Vec<SimNode>,
    index: BTreeMap<String, usize>,
    identities: BTreeMap<String, IdentityId>,
    channels: BTreeMap<String, LogId>,
    genesis: SignedEntry,
    community: CommunityId,
    setup_history: Vec<SignedEntry>,
    tick: u64,
    max_frame: usize,
    limits: Limits,
    trace: Vec<String>,
    mls: bool,
    group_cfg: pooch_group::Config,
    history_policy: HistoryPolicy,
    backups: Vec<String>,
    clock_skip: u64,
    /// Which node made each entry, and when.
    made: BTreeMap<EntryId, (String, u64)>,
    /// Which nodes lost their store, and when.
    lost: Vec<(String, u64)>,
}

impl Sim {
    // ------------------------------------------------------------------
    // Setup
    // ------------------------------------------------------------------

    fn peer_of(&self, name: &str) -> PeerId {
        PeerId(hash_blake3(format!("{}/peer/{name}", self.seed).as_bytes()).0)
    }

    fn server_label(&self) -> String {
        format!("{}/device/server", self.seed)
    }

    /// The key that signs the server's heads statements: since spike 8,
    /// the server's device key.
    pub fn server_key(&self) -> PublicKey {
        key_from(&self.server_label()).public()
    }

    /// `signer`: the node's identity and device key, if it has one. The
    /// server signs statements with it; a member signs only while it is a
    /// sequencer (owner, admin, listed backup) and the server is out of
    /// reach. Agents never sequence.
    fn config_for(
        &self,
        kind: NodeKind,
        direct: bool,
        stated: u64,
        signer: Option<(IdentityId, pooch_crypto::SigningKey)>,
    ) -> NodeConfig {
        let mut cfg = match kind {
            NodeKind::Server => {
                let id = self
                    .identities
                    .get("server")
                    .copied()
                    .unwrap_or(self.community);
                NodeConfig::server(id, key_from(&self.server_label()))
            }
            NodeKind::Member | NodeKind::Adversary => {
                let c = NodeConfig::member(self.peer_of("server"), self.server_key())
                    .with_direct(direct);
                match signer {
                    Some((id, key)) => c.with_signer(id, key),
                    None => c,
                }
            }
            NodeKind::Agent => NodeConfig::member(self.peer_of("server"), self.server_key())
                .with_direct(direct)
                .with_role(Role::Agent),
        };
        cfg.stated = stated;
        cfg.with_max_frame(self.max_frame)
            .with_limits(self.limits.clone())
    }

    fn signer_of(author: Option<&Author>) -> Option<(IdentityId, pooch_crypto::SigningKey)> {
        author.map(|a| (a.id(), a.key().duplicate()))
    }

    fn fresh_store(&self) -> CommunityStore {
        let mut s = match CommunityStore::new(self.genesis.bytes()) {
            Ok(s) => s,
            Err(_) => unreachable_store(),
        };
        if self.mls {
            s.require_sealed();
        }
        s
    }

    fn engine_cfg(&self, name: &str, kind: NodeKind) -> pooch_group::Config {
        let server = kind == NodeKind::Server || self.backups.iter().any(|b| b == name);
        pooch_group::Config {
            history: server.then_some(self.history_policy),
            ..self.group_cfg
        }
    }

    fn add_node(
        &mut self,
        name: &str,
        kind: NodeKind,
        direct: bool,
        author: Option<Author>,
        store: Option<CommunityStore>,
    ) {
        let peer = self.peer_of(name);
        let transport = self.net.add_node_with_limit(peer, self.max_frame);
        let store = store.unwrap_or_else(|| self.fresh_store());
        let cfg = self.config_for(kind, direct, 0, Self::signer_of(author.as_ref()));
        let node = SyncNode::from_store(cfg, store);
        let engine = match (&author, self.mls) {
            (Some(a), true) => {
                Engine::new(self.community, a.id(), a.key(), self.engine_cfg(name, kind)).ok()
            }
            _ => None,
        };
        self.index.insert(name.into(), self.nodes.len());
        self.nodes.push(SimNode {
            name: name.into(),
            kind,
            peer,
            transport,
            views: vec![node],
            view_of: BTreeMap::new(),
            censor: vec![BTreeSet::new()],
            author,
            direct,
            up: true,
            connected: BTreeSet::new(),
            last_dial: BTreeMap::new(),
            adversary: None,
            engine,
            saved_engine: None,
            outbox: VecDeque::new(),
            ahead: 0,
        });
    }

    // ------------------------------------------------------------------
    // Accessors
    // ------------------------------------------------------------------

    /// The seed.
    pub fn seed(&self) -> u64 {
        self.seed
    }

    /// The current tick.
    pub fn now(&self) -> u64 {
        self.tick
    }

    /// The network.
    pub fn net(&self) -> &MemNetwork {
        &self.net
    }

    /// The community ID.
    pub fn community(&self) -> CommunityId {
        self.community
    }

    /// The community genesis.
    pub fn genesis(&self) -> &SignedEntry {
        &self.genesis
    }

    /// Every setup entry, genesis first.
    pub fn setup_history(&self) -> &[SignedEntry] {
        &self.setup_history
    }

    /// What happened, one line per scripted event (for determinism checks
    /// and failure reports).
    pub fn trace(&self) -> &[String] {
        &self.trace
    }

    /// Names of all nodes, in index order.
    pub fn names(&self) -> Vec<String> {
        self.nodes.iter().map(|n| n.name.clone()).collect()
    }

    /// A node by name.
    pub fn node(&self, name: &str) -> Result<&SimNode, SimError> {
        self.index
            .get(name)
            .map(|i| &self.nodes[*i])
            .ok_or_else(|| SimError::Unknown(name.into()))
    }

    fn idx(&self, name: &str) -> Result<usize, SimError> {
        self.index
            .get(name)
            .copied()
            .ok_or_else(|| SimError::Unknown(name.into()))
    }

    /// A node's sync node.
    pub fn sync(&self, name: &str) -> Result<&SyncNode, SimError> {
        self.node(name)?
            .sync()
            .ok_or_else(|| SimError::NoAuthor(name.into()))
    }

    /// A node's store.
    pub fn store(&self, name: &str) -> Result<&CommunityStore, SimError> {
        Ok(self.sync(name)?.store())
    }

    /// A node's transport identity.
    pub fn peer(&self, name: &str) -> Result<PeerId, SimError> {
        Ok(self.node(name)?.peer)
    }

    /// A person's identity ID.
    pub fn identity(&self, name: &str) -> Result<IdentityId, SimError> {
        self.identities
            .get(name)
            .copied()
            .ok_or_else(|| SimError::Unknown(name.into()))
    }

    /// A channel's log ID.
    pub fn channel(&self, name: &str) -> Result<LogId, SimError> {
        self.channels
            .get(name)
            .copied()
            .ok_or_else(|| SimError::Unknown(name.into()))
    }

    /// A node's signing identity, to craft entries by hand.
    pub fn author_mut(&mut self, name: &str) -> Result<&mut Author, SimError> {
        let i = self.idx(name)?;
        self.nodes[i]
            .author
            .as_mut()
            .ok_or_else(|| SimError::NoAuthor(name.into()))
    }

    /// A node's signing identity, to look at.
    pub fn author(&self, name: &str) -> Result<&Author, SimError> {
        let author = self.nodes[self.idx(name)?].author.as_ref();
        author.ok_or_else(|| SimError::NoAuthor(name.into()))
    }

    fn ts(&self) -> u64 {
        T0 + self.tick * 1000 + self.clock_skip
    }

    /// Moves every node's clock forward by `ms` without running the
    /// network (to test things that take hours, like the 72-hour fork
    /// window).
    pub fn skip_clock(&mut self, ms: u64) {
        self.trace.push(format!("{} skip_clock {ms}", self.tick));
        self.clock_skip += ms;
    }

    /// Lets `ms` pass for apps that are running: [`Sim::skip_clock`] is a
    /// leap of the clock, as after sleep, and an app deletes nothing because
    /// of one before the clock has kept to it for ten minutes. (Those are
    /// the last of `ms` here.)
    pub fn pass_time(&mut self, ms: u64) {
        let step = 300_000;
        self.skip_clock(ms.saturating_sub(2 * step));
        for _ in 0..2 {
            self.run(1);
            self.skip_clock(step);
        }
    }

    /// Makes `name`'s clock wrong: ahead of everybody else's by `ms`, or
    /// behind if that is negative. 0 puts it right.
    pub fn set_clock_ahead(&mut self, name: &str, ms: i64) -> Result<(), SimError> {
        let i = self.idx(name)?;
        self.trace.push(format!("{} clock {name} {ms}", self.tick));
        self.nodes[i].ahead = ms;
        Ok(())
    }

    // ------------------------------------------------------------------
    // Acting
    // ------------------------------------------------------------------

    /// Whether the entry `id` can be gone for good although the node whose
    /// device is `device` had it: that node and the one that made the entry
    /// both lost their store after it was made.
    pub fn both_lost(&self, device: &PublicKey, id: &EntryId) -> bool {
        let Some((by, at)) = self.made.get(id) else {
            return false;
        };
        let lost = |n: &str| self.lost.iter().any(|(m, lost)| m == n && lost >= at);
        let mine = |n: &&SimNode| {
            let author = n.author.as_ref();
            author.is_some_and(|a| a.key().public() == *device)
        };
        lost(by) && self.nodes.iter().find(mine).is_some_and(|n| lost(&n.name))
    }

    /// Whether the node whose device is `device` ever lost its store.
    pub fn lost_store(&self, device: &PublicKey) -> bool {
        let mine = |n: &&SimNode| {
            let author = n.author.as_ref();
            author.is_some_and(|a| a.key().public() == *device)
        };
        let node = self.nodes.iter().find(mine);
        node.is_some_and(|n| self.lost.iter().any(|(m, _)| *m == n.name))
    }

    /// Stores an entry on a node as if it had been authored or received
    /// there (it is then synced like any other).
    pub fn inject(&mut self, name: &str, e: &SignedEntry) -> Result<EntryId, SimError> {
        let i = self.idx(name)?;
        let node = &mut self.nodes[i];
        if !node.up {
            return Err(SimError::Down(name.into()));
        }
        let view = node
            .views
            .first_mut()
            .ok_or_else(|| SimError::NoAuthor(name.into()))?;
        view.add_local(e.bytes()).map_err(SimError::Local)?;
        self.made.insert(e.id(), (name.into(), self.tick));
        Ok(e.id())
    }

    fn author_entry(
        &mut self,
        name: &str,
        make: impl FnOnce(&mut Author, &CommunityStore, u64) -> SignedEntry,
    ) -> Result<EntryId, SimError> {
        let ts = self.ts();
        let i = self.idx(name)?;
        let node = &mut self.nodes[i];
        if !node.up {
            return Err(SimError::Down(name.into()));
        }
        let ts = ts.saturating_add_signed(node.ahead);
        let author = node
            .author
            .as_mut()
            .ok_or_else(|| SimError::NoAuthor(name.into()))?;
        let view = node
            .views
            .first_mut()
            .ok_or_else(|| SimError::NoAuthor(name.into()))?;
        let e = make(author, view.store(), ts);
        // As the app does: it never stores what was wrong by what
        // it knows itself, because the server refuses that, and whatever is
        // built on it. So these runs also show that an honest entry gets
        // through however late it comes.
        let store = view.store();
        if e.entry().log == store.community() && !store.membership().counted_when_signed(&e) {
            return Err(SimError::NotAllowed);
        }
        view.add_local(e.bytes()).map_err(SimError::Local)?;
        self.made.insert(e.id(), (name.into(), self.tick));
        Ok(e.id())
    }

    /// Posts a message in a channel. In MLS mode the body is sealed; if the
    /// engine can't seal yet, the message is queued (sent by a later step)
    /// and this returns [`SimError::Queued`].
    pub fn post(&mut self, name: &str, channel: &str, text: &str) -> Result<EntryId, SimError> {
        let log = self.channel(channel)?;
        self.trace
            .push(format!("{} post {name} {channel}", self.tick));
        let text = text.to_string();
        if self.mls {
            let body = Body::Message(Msg {
                text,
                ..Msg::default()
            });
            return self.post_body(name, log, body);
        }
        self.author_entry(name, |a, s, ts| a.say(s, log, &text, ts))
    }

    /// MLS mode: posts any content body in any content log (channel,
    /// thread, DM), sealed, or queues it.
    pub fn post_body(&mut self, name: &str, log: LogId, body: Body) -> Result<EntryId, SimError> {
        let ts = self.ts();
        let i = self.idx(name)?;
        let node = &mut self.nodes[i];
        if !node.up {
            return Err(SimError::Down(name.into()));
        }
        let ts = ts.saturating_add_signed(node.ahead);
        let (Some(author), Some(engine), Some(view)) = (
            node.author.as_mut(),
            node.engine.as_ref(),
            node.views.first_mut(),
        ) else {
            return Err(SimError::NoAuthor(name.into()));
        };
        let refused = |b: Blocked| {
            // (An agent's tools refuse at the limit as well.)
            matches!(
                b,
                Blocked::NotAllowed | Blocked::UnknownLog | Blocked::AgentsInARow
            )
        };
        if let Err(b) = engine.sendable(view.store(), &log)
            && refused(b)
        {
            return Err(SimError::Refused(b));
        }
        if !node.outbox.is_empty() {
            node.outbox.push_back((log, body));
            return Err(SimError::Queued(Blocked::NotCurrent));
        }
        match author.sealed(engine, view.store(), log, &body, ts) {
            Ok(e) => {
                view.add_local(e.bytes()).map_err(SimError::Local)?;
                Ok(e.id())
            }
            Err(b) if refused(b) => Err(SimError::Refused(b)),
            Err(b) => {
                node.outbox.push_back((log, body));
                Err(SimError::Queued(b))
            }
        }
    }

    /// MLS mode: opens a DM between `actor` and `others`; returns its log.
    pub fn open_dm(&mut self, actor: &str, others: &[&str]) -> Result<LogId, SimError> {
        let mut members = vec![self.identity(actor)?];
        for o in others {
            members.push(self.identity(o)?);
        }
        members.sort();
        members.dedup();
        self.act(actor, Body::DmOpen(DmOpen { members }))
    }

    /// Makes a channel restricted to `members` (or open again with `None`).
    pub fn restrict(
        &mut self,
        actor: &str,
        channel: &str,
        members: Option<&[&str]>,
    ) -> Result<EntryId, SimError> {
        let channel = self.channel(channel)?;
        let members = match members {
            None => None,
            Some(list) => {
                let mut ids = Vec::new();
                for n in list {
                    ids.push(self.identity(n)?);
                }
                ids.sort();
                ids.dedup();
                Some(ids)
            }
        };
        self.act(
            actor,
            Body::ChannelMembers(ChannelMembers { channel, members }),
        )
    }

    /// `actor` (a device node) revokes the device of node `target` (same
    /// identity: a stolen device).
    pub fn revoke_device(&mut self, actor: &str, target: &str) -> Result<EntryId, SimError> {
        let i = self.idx(target)?;
        let device = self.nodes[i]
            .author
            .as_ref()
            .map(|a| a.key().public())
            .ok_or_else(|| SimError::NoAuthor(target.into()))?;
        self.act(actor, Body::DeviceRemove(DeviceChange { device }))
    }

    /// `actor` pauses (`on`) or resumes an agent.
    pub fn pause_agent(&mut self, actor: &str, agent: &str, on: bool) -> Result<EntryId, SimError> {
        let agent = self.identity(agent)?;
        self.trace
            .push(format!("{} agent_control pause={on}", self.tick));
        self.act(actor, Body::AgentPause(AgentFlag { agent, on }))
    }

    /// `actor` mutes (`on`) or unmutes an agent.
    pub fn mute_agent(&mut self, actor: &str, agent: &str, on: bool) -> Result<EntryId, SimError> {
        let agent = self.identity(agent)?;
        self.trace
            .push(format!("{} agent_control mute={on}", self.tick));
        self.act(actor, Body::AgentMute(AgentFlag { agent, on }))
    }

    /// Signs a plain-text post by `name` in `channel` that cites exactly
    /// `auth` (membership heads) and `parents` (channel heads), whatever
    /// the node knows now: a backdated post, or one written offline. Not
    /// stored anywhere: [`Sim::inject`] it where it should appear.
    pub fn post_citing(
        &mut self,
        name: &str,
        channel: &str,
        text: &str,
        auth: &[EntryId],
        parents: &[EntryId],
    ) -> Result<SignedEntry, SimError> {
        let log = self.channel(channel)?;
        let (community, ts) = (self.community, self.ts());
        self.trace
            .push(format!("{} post_citing {name} {channel}", self.tick));
        let author = self.author_mut(name)?;
        let body = Body::Message(Msg {
            text: text.into(),
            ..Msg::default()
        });
        Ok(author.sign(community, log, &body, parents, auth, ts))
    }

    /// MLS mode: the message texts `name` can read in `log`, in display
    /// order (edits applied).
    pub fn texts(&self, name: &str, log: &LogId) -> Result<Vec<String>, SimError> {
        Ok(self
            .view(name, log)?
            .map(|v| v.messages.into_iter().map(|m| m.text).collect())
            .unwrap_or_default())
    }

    /// MLS mode: `log` as `name` reads it (with its keys).
    pub fn view(&self, name: &str, log: &LogId) -> Result<Option<ChannelView>, SimError> {
        let n = self.node(name)?;
        let store = n
            .sync()
            .ok_or_else(|| SimError::NoAuthor(name.into()))?
            .store();
        let open = |e: &SignedEntry| n.engine.as_ref().and_then(|g| g.open(store, e));
        Ok(store.channel_view_with(log, &open))
    }

    /// MLS mode: a node's group engine.
    pub fn engine(&self, name: &str) -> Result<&Engine, SimError> {
        self.node(name)?
            .engine
            .as_ref()
            .ok_or_else(|| SimError::NoAuthor(name.into()))
    }

    /// MLS mode: a node's engine state, as it would be saved to disk.
    pub fn saved_engine(&self, name: &str) -> Result<Vec<u8>, SimError> {
        let n = self.node(name)?;
        match (&n.engine, &n.saved_engine) {
            (Some(e), _) => e.encode().map_err(|_| SimError::NoAuthor(name.into())),
            (None, Some(b)) => Ok(b.clone()),
            _ => Err(SimError::NoAuthor(name.into())),
        }
    }

    /// MLS mode: reloads saved engine state (what a thief who copied the
    /// device's disk would hold).
    pub fn load_engine(&self, bytes: &[u8]) -> Option<Engine> {
        Engine::decode(bytes, self.group_cfg).ok()
    }

    /// The entries of a content log `name` holds, in display order.
    pub fn log_entries(&self, name: &str, log: &LogId) -> Result<Vec<SignedEntry>, SimError> {
        let store = self.store(name)?;
        Ok(store
            .display_order(log)
            .unwrap_or_default()
            .iter()
            .filter_map(|id| store.get(id).cloned())
            .collect())
    }

    /// MLS mode: how many `mls_order` entries by `by` `name` holds.
    pub fn orders_by(&self, name: &str, by: &str) -> Result<usize, SimError> {
        let by = self.identity(by)?;
        Ok(self
            .store(name)?
            .key_entries()
            .iter()
            .filter(|e| e.entry().kind == pooch_wire::Kind::MLS_ORDER && e.entry().author == by)
            .count())
    }

    /// MLS mode: signs any key-log body as `name` and inserts it locally
    /// (adversarial tests: forged orders, bad Commits).
    pub fn key_entry(&mut self, name: &str, body: &Body) -> Result<EntryId, SimError> {
        let ts = self.ts();
        self.author_entry(name, |a, s, _| a.key_entry(s, body, ts))
    }

    /// MLS mode: a Commit by `name` removing the devices of `remove` from
    /// group `kind`, whatever the membership log says. With `from`, the
    /// Commit is built from that saved engine state instead (an old
    /// epoch), but labelled as the current slot. Not inserted.
    pub fn rogue_commit(
        &mut self,
        name: &str,
        kind: GroupKind,
        remove: &[&str],
        from: Option<&[u8]>,
    ) -> Result<Body, SimError> {
        let mut leaves = Vec::new();
        for r in remove {
            let n = self.node(r)?;
            if let Some(a) = &n.author {
                leaves.push(pooch_group::Leaf {
                    identity: a.id(),
                    device: a.key().public(),
                });
            }
        }
        let cfg = self.group_cfg;
        let i = self.idx(name)?;
        let node = &mut self.nodes[i];
        let (Some(author), Some(live)) = (node.author.as_ref(), node.engine.as_mut()) else {
            return Err(SimError::NoAuthor(name.into()));
        };
        let chain = live.chain(kind);
        let slot = (Some(chain.len() as u64), Some(chain.last().copied()));
        let body = match from {
            None => live.adversarial_commit(kind, author.key(), &leaves, slot.0, slot.1),
            Some(bytes) => Engine::decode(bytes, cfg).ok().and_then(|mut e| {
                e.adversarial_commit(kind, author.key(), &leaves, slot.0, slot.1)
            }),
        };
        body.ok_or_else(|| SimError::Unknown("rogue commit".into()))
    }

    /// MLS mode: the group a log is encrypted for, under `name`'s view.
    pub fn group_of(&self, name: &str, log: &LogId) -> Result<GroupKind, SimError> {
        let store = self.store(name)?;
        pooch_group::group_of(store, &store.membership().state(), log)
            .ok_or_else(|| SimError::Unknown(format!("{log:?}")))
    }

    /// Writes a membership entry with `body`.
    pub fn act(&mut self, name: &str, body: Body) -> Result<EntryId, SimError> {
        self.trace
            .push(format!("{} act {name} {:?}", self.tick, body.kind()));
        self.author_entry(name, |a, s, ts| a.membership(s, &body, ts))
    }

    /// `actor` sets `target`'s role.
    pub fn set_role(&mut self, actor: &str, target: &str, role: Rank) -> Result<EntryId, SimError> {
        let target = self.identity(target)?;
        self.act(actor, Body::RoleSet(RoleSet { target, role }))
    }

    /// `actor` bans `target`.
    pub fn ban(&mut self, actor: &str, target: &str) -> Result<EntryId, SimError> {
        let target = self.identity(target)?;
        self.act(
            actor,
            Body::Ban(Ban {
                target,
                reason: None,
            }),
        )
    }

    /// `actor` removes `target` without banning them (spike 10).
    pub fn remove(&mut self, actor: &str, target: &str) -> Result<EntryId, SimError> {
        let target = self.identity(target)?;
        self.act(actor, Body::MemberRemove(MemberRemove { target }))
    }

    /// `actor` lifts a ban on `target`.
    pub fn unban(&mut self, actor: &str, target: &str) -> Result<EntryId, SimError> {
        let target = self.identity(target)?;
        self.act(actor, Body::Unban(Unban { target }))
    }

    /// `actor` declares void every ban, removal and demotion of `target`
    /// that they know of.
    pub fn void(&mut self, actor: &str, target: &str) -> Result<EntryId, SimError> {
        let target = self.identity(target)?;
        let view = self.store(actor)?.membership();
        let about = |e: &&SignedEntry| match Body::decode(e.entry().kind, &e.entry().body) {
            Ok(Body::Ban(b)) => b.target == target,
            Ok(Body::MemberRemove(b)) => b.target == target,
            Ok(Body::RoleSet(b)) => b.target == target && b.role < Rank::Admin,
            _ => false,
        };
        let all = view.entries().iter().filter(about);
        let mut entries: Vec<EntryId> = all.map(SignedEntry::id).collect();
        entries.sort();
        if entries.is_empty() {
            return Err(SimError::NotAllowed);
        }
        self.act(actor, Body::Void(Void { entries }))
    }

    /// `actor` adds `target` as a member.
    pub fn add_member(&mut self, actor: &str, target: &str) -> Result<EntryId, SimError> {
        let identity = self.identity(target)?;
        self.act(actor, Body::MemberAdd(MemberAdd { identity }))
    }

    /// `actor` renames a channel.
    pub fn rename(&mut self, actor: &str, channel: &str, name: &str) -> Result<EntryId, SimError> {
        let channel = self.channel(channel)?;
        self.act(
            actor,
            Body::ChannelSet(ChannelSet {
                channel,
                name: Some(name.into()),
                topic: None,
            }),
        )
    }

    // ------------------------------------------------------------------
    // Network script
    // ------------------------------------------------------------------

    /// Sets frame faults.
    pub fn set_faults(&mut self, faults: Faults) {
        self.trace.push(format!("{} faults {faults:?}", self.tick));
        self.net.set_faults(faults);
    }

    /// Splits the network into named groups; unnamed nodes are isolated.
    pub fn partition(&mut self, groups: &[&[&str]]) -> Result<(), SimError> {
        let mut peers = Vec::new();
        for g in groups {
            let mut v = Vec::new();
            for n in *g {
                v.push(self.peer(n)?);
            }
            peers.push(v);
        }
        self.trace
            .push(format!("{} partition {groups:?}", self.tick));
        self.net.partition(&peers);
        Ok(())
    }

    /// Ends the partition; nodes redial by themselves.
    pub fn heal(&mut self) {
        self.trace.push(format!("{} heal", self.tick));
        self.net.heal();
    }

    /// Crashes a node. With `keep_state` its store survives the restart;
    /// without, it restarts from the genesis and backfills. Its device key
    /// and `seq` counter always survive. The server always keeps its state
    /// (an honest server persists its store and statement counter; one
    /// that forgets would rightly be flagged as forking).
    pub fn crash(&mut self, name: &str, keep_state: bool) -> Result<(), SimError> {
        let i = self.idx(name)?;
        self.trace
            .push(format!("{} crash {name} keep={keep_state}", self.tick));
        let peer = self.nodes[i].peer;
        self.net.crash(peer);
        let (kind, direct) = (self.nodes[i].kind, self.nodes[i].direct);
        let lose = !keep_state && matches!(kind, NodeKind::Member | NodeKind::Agent);
        if lose {
            self.lost.push((name.into(), self.tick));
        }
        // Its statement counter is device state too, so a restarted signer
        // never reuses a `seq`: it waits until it has its last one back.
        let seq = self.nodes[i].views.first().map_or(0, |v| v.statement_seq());
        let fresh = lose.then(|| {
            let signer = Self::signer_of(self.nodes[i].author.as_ref());
            SyncNode::from_store(
                self.config_for(kind, direct, seq, signer),
                self.fresh_store(),
            )
        });
        let node = &mut self.nodes[i];
        node.up = false;
        node.connected.clear();
        node.last_dial.clear();
        // The engine's state is durable device state: save it, reload it
        // on restart (exercising persistence).
        if let Some(e) = node.engine.take() {
            node.saved_engine = e.encode().ok();
        }
        if let Some(f) = fresh {
            node.views = vec![f];
            node.view_of.clear();
            node.censor = vec![BTreeSet::new()];
        } else {
            let peers: Vec<PeerId> = node.views.iter().flat_map(|v| v.ready_peers()).collect();
            for v in &mut node.views {
                for p in &peers {
                    v.peer_gone(*p);
                }
            }
        }
        Ok(())
    }

    /// Restarts a crashed node.
    pub fn restart(&mut self, name: &str) -> Result<(), SimError> {
        let i = self.idx(name)?;
        self.trace.push(format!("{} restart {name}", self.tick));
        self.net.restart(self.nodes[i].peer);
        let cfg = self.engine_cfg(&self.nodes[i].name.clone(), self.nodes[i].kind);
        let node = &mut self.nodes[i];
        node.up = true;
        if let Some(bytes) = node.saved_engine.take() {
            node.engine = Engine::decode(&bytes, cfg).ok();
        }
        Ok(())
    }

    /// Turns the server malicious: from now on it keeps one view per group
    /// of members, shows each group only its own view, and each view
    /// refuses entries written by the other groups. View `k` leaves out
    /// `seq_jump[k]` numbers of its statements first.
    pub fn fork_server(&mut self, groups: &[&[&str]], seq_jump: &[u64]) -> Result<(), SimError> {
        let s = self.idx("server")?;
        self.trace
            .push(format!("{} fork_server {groups:?} {seq_jump:?}", self.tick));
        let base = self.nodes[s]
            .views
            .first()
            .ok_or_else(|| SimError::NoAuthor("server".into()))?;
        let store = base.store().clone();
        let last = base.last_statement().cloned();
        let mut views = Vec::new();
        let mut view_of = BTreeMap::new();
        let mut members_of: Vec<BTreeSet<IdentityId>> = Vec::new();
        for (k, g) in groups.iter().enumerate() {
            let jump = seq_jump.get(k).copied().unwrap_or(0);
            let mut store = store.clone();
            if let Some(s) = last.as_ref().filter(|_| jump > 0) {
                let logs = s.logs.iter().map(|l| (**l).clone()).collect();
                let (seq, prev) = (s.seq + jump, Some(s.id()));
                let key = key_from(&self.server_label());
                store.add_statement(HeadsStatement::sign(
                    &key,
                    s.community,
                    s.signer,
                    seq,
                    prev,
                    logs,
                ));
            }
            views.push(SyncNode::from_store(
                self.config_for(NodeKind::Server, true, 0, None),
                store,
            ));
            let mut ids = BTreeSet::new();
            for n in *g {
                view_of.insert(self.peer(n)?, k);
                if let Ok(id) = self.identity(n) {
                    ids.insert(id);
                }
            }
            members_of.push(ids);
        }
        let censor: Vec<BTreeSet<IdentityId>> = (0..groups.len())
            .map(|k| {
                members_of
                    .iter()
                    .enumerate()
                    .filter(|(j, _)| *j != k)
                    .flat_map(|(_, ids)| ids.iter().copied())
                    .collect()
            })
            .collect();
        // Drop every connection so each member meets its own view.
        let peer = self.nodes[s].peer;
        self.net.crash(peer);
        self.net.restart(peer);
        let node = &mut self.nodes[s];
        node.views = views;
        node.view_of = view_of;
        node.censor = censor;
        node.connected.clear();
        node.last_dial.clear();
        Ok(())
    }

    /// The server that [`Sim::fork_server`] split is one again, with the
    /// first group's view: honest, but it has contradicted itself.
    pub fn unfork_server(&mut self) -> Result<(), SimError> {
        let s = self.idx("server")?;
        self.trace.push(format!("{} unfork_server", self.tick));
        let node = &mut self.nodes[s];
        node.views.truncate(1);
        node.view_of.clear();
        node.censor.clear();
        node.connected.clear();
        node.last_dial.clear();
        // Everybody connects anew.
        let peer = node.peer;
        self.net.crash(peer);
        self.net.restart(peer);
        Ok(())
    }

    // ------------------------------------------------------------------
    // Running
    // ------------------------------------------------------------------

    /// The peers node `i` dials.
    fn dial_targets(&self, i: usize) -> Vec<PeerId> {
        let n = &self.nodes[i];
        match n.kind {
            NodeKind::Server => Vec::new(),
            NodeKind::Adversary => n
                .adversary
                .as_ref()
                .map(|a| a.targets().to_vec())
                .unwrap_or_default(),
            NodeKind::Member | NodeKind::Agent => {
                let mut v = vec![self.peer_of("server")];
                if n.direct {
                    for (j, m) in self.nodes.iter().enumerate() {
                        if j > i && m.direct && matches!(m.kind, NodeKind::Member | NodeKind::Agent)
                        {
                            v.push(m.peer);
                        }
                    }
                }
                v
            }
        }
    }

    /// One tick.
    pub fn step(&mut self) {
        self.tick += 1;
        self.net.advance();
        let now = self.tick;
        let server = self.peer_of("server");
        for i in 0..self.nodes.len() {
            if !self.nodes[i].up {
                continue;
            }
            let targets = self.dial_targets(i);
            let node = &mut self.nodes[i];
            for t in targets {
                let due = node
                    .last_dial
                    .get(&t)
                    .is_none_or(|last| now >= last + REDIAL_EVERY);
                if !node.connected.contains(&t) && due {
                    node.last_dial.insert(t, now);
                    let _ = node.transport.connect(&pooch_transport::DialInfo {
                        peer: t,
                        addr: Vec::new(),
                    });
                }
            }
            if let Some(adv) = node.adversary.as_mut() {
                let mut out = Vec::new();
                while let Some(ev) = node.transport.poll_event() {
                    match &ev {
                        TransportEvent::PeerUp { peer, .. } => {
                            node.connected.insert(*peer);
                        }
                        TransportEvent::PeerGone { peer, .. } => {
                            node.connected.remove(peer);
                        }
                        TransportEvent::Frame { .. } => {}
                    }
                    adv.on_event(ev, &mut out);
                }
                adv.tick(now, &mut out);
                for (to, bytes, raw) in out {
                    if raw {
                        let _ = self.net.inject_raw(node.peer, to, bytes);
                    } else if let Ok(f) = Frame::new(bytes) {
                        let _ = node.transport.send(&to, f);
                    }
                }
                continue;
            }
            while let Some(ev) = node.transport.poll_event() {
                let peer = match &ev {
                    TransportEvent::PeerUp { peer, .. } => {
                        node.connected.insert(*peer);
                        *peer
                    }
                    TransportEvent::PeerGone { peer, .. } => {
                        node.connected.remove(peer);
                        *peer
                    }
                    TransportEvent::Frame { from, .. } => *from,
                };
                let k = node.view_of.get(&peer).copied().unwrap_or(0);
                let ev = censor_event(ev, node.censor.get(k));
                if let Some(v) = node.views.get_mut(k) {
                    v.handle_event(ev);
                }
            }
            for k in 0..node.views.len() {
                node.views[k].tick(now);
                while let Some(out) = node.views[k].poll_output() {
                    match out {
                        Output::Send { to, frame } => {
                            if node.view_of.get(&to).copied().unwrap_or(0) == k {
                                let _ = node.transport.send(&to, frame);
                            }
                        }
                        Output::Disconnect { peer, .. } => node.transport.disconnect(&peer),
                    }
                }
            }
            let ts = T0 + now * 1000 + self.clock_skip;
            let ts = ts.saturating_add_signed(node.ahead);
            // As the apps do. (A backup server signs too few statements to
            // know what it lost.)
            let whole = node.views.first().is_some_and(|v| match node.kind {
                NodeKind::Server => !v.lost_something(),
                _ => !self.backups.contains(&node.name) && v.caught_up_with(&server),
            });
            run_engine(node, whole, ts);
        }
    }

    /// Runs `ticks` steps.
    pub fn run(&mut self, ticks: u64) {
        for _ in 0..ticks {
            self.step();
        }
    }

    fn honest_indices(&self) -> Vec<usize> {
        (0..self.nodes.len())
            .filter(|i| {
                let n = &self.nodes[*i];
                n.up && n.kind != NodeKind::Adversary && n.views.len() == 1
            })
            .collect()
    }

    fn inserted_total(&self) -> u64 {
        self.nodes
            .iter()
            .flat_map(|n| n.views.iter())
            .map(|v| v.stats().entries_inserted)
            .sum()
    }

    /// True if every honest running node is idle and connected to every
    /// peer it should and can reach.
    pub fn settled(&self) -> bool {
        for i in self.honest_indices() {
            let n = &self.nodes[i];
            if !n.views.iter().all(|v| v.is_idle()) {
                return false;
            }
            for t in self.dial_targets(i) {
                if self.net.reachable(&n.peer, &t) && !self.net.connected(&n.peer, &t) {
                    return false;
                }
            }
        }
        self.net.in_flight() == 0 || self.nodes.iter().all(|n| n.adversary.is_none())
    }

    /// Runs until nothing has changed for long enough that at least two
    /// full heads exchanges went by with every node idle. Returns the ticks
    /// it took, or an error after `max_ticks`.
    pub fn run_until_quiet(&mut self, max_ticks: u64) -> Result<u64, String> {
        let window = 2 * self.limits.anti_entropy_every + 10;
        let start = self.tick;
        let mut quiet_for = 0;
        while self.tick - start < max_ticks {
            let before = self.inserted_total();
            self.step();
            if self.inserted_total() == before && self.settled_ignoring_flight() {
                quiet_for += 1;
                if quiet_for >= window {
                    return Ok(self.tick - start);
                }
            } else {
                quiet_for = 0;
            }
        }
        Err(format!(
            "not quiet after {max_ticks} ticks (seed {:#x}): {}",
            self.seed,
            self.describe()
        ))
    }

    /// Like [`Sim::settled`] but ignores frames in flight (anti-entropy
    /// keeps a few moving at all times).
    fn settled_ignoring_flight(&self) -> bool {
        self.honest_indices().into_iter().all(|i| {
            let n = &self.nodes[i];
            n.views.iter().all(|v| v.is_idle())
                && (n.outbox.is_empty() || !n.up)
                && self.dial_targets(i).iter().all(|t| {
                    !self.net.reachable(&n.peer, t)
                        || (self.net.connected(&n.peer, t)
                            && n.views.first().is_some_and(|v| v.is_ready(t)))
                })
        })
    }

    /// A one-line summary of every node, for failure messages.
    pub fn describe(&self) -> String {
        let name_of = |p: &PeerId| {
            self.nodes
                .iter()
                .find(|n| n.peer == *p)
                .map_or_else(|| format!("{p:?}"), |n| n.name.clone())
        };
        let mut parts = Vec::new();
        for n in &self.nodes {
            let v = n.views.first();
            let rejected: Vec<String> = v
                .map(|v| {
                    v.rejected()
                        .iter()
                        .map(|(p, r)| format!("{}:{r:?}", name_of(p)))
                        .collect()
                })
                .unwrap_or_default();
            parts.push(format!(
                "{}[{}{} entries={} missing={} parked={} inflight={} peers={} rejected={rejected:?}]",
                n.name,
                if n.up { "up" } else { "down" },
                if n.views.len() > 1 { " forked" } else { "" },
                v.map_or(0, |v| v.store().len()),
                v.map_or(0, |v| v.missing_count()),
                v.map_or(0, |v| v.parked_count()),
                v.map_or(0, |v| v.inflight_count()),
                n.connected.len(),
            ));
            if let (Some(e), Some(v), Some(g)) =
                (&n.engine, v, self.channels.get("general").copied())
            {
                let kind = GroupKind::Channel(g);
                let send = e.sendable(v.store(), &g).map(|x| x.1);
                parts.push(format!(
                    "    mls: general epoch={:?} chain={} outbox={} send={send:?} {}",
                    e.epoch(kind),
                    e.chain(kind).len(),
                    n.outbox.len(),
                    e.describe(v.store(), kind),
                ));
            }
        }
        parts.join("\n  ")
    }

    // ------------------------------------------------------------------
    // Checks
    // ------------------------------------------------------------------

    /// Names of the honest running nodes (not adversaries, not a forking
    /// server).
    pub fn honest_nodes(&self) -> Vec<String> {
        self.honest_indices()
            .into_iter()
            .map(|i| self.nodes[i].name.clone())
            .collect()
    }

    /// A snapshot of a node's store.
    pub fn snapshot(&self, name: &str) -> Result<Snapshot, SimError> {
        Ok(Snapshot::of(self.store(name)?))
    }

    /// Checks that every honest running node has the same entries, the
    /// same statuses, the same membership state and the same equivocation
    /// proofs. Returns a description of the first difference.
    pub fn check_converged(&self) -> Result<(), String> {
        let honest = self.honest_indices();
        let Some(first) = honest.first() else {
            return Ok(());
        };
        let reference = match self.nodes[*first].views.first() {
            Some(v) => Snapshot::of(v.store()),
            None => return Ok(()),
        };
        for i in honest.iter().skip(1) {
            let Some(v) = self.nodes[*i].views.first() else {
                continue;
            };
            let s = Snapshot::of(v.store());
            if s != reference {
                return Err(format!(
                    "seed {:#x}: {} and {} differ: {}\n  {}",
                    self.seed,
                    self.nodes[*first].name,
                    self.nodes[*i].name,
                    diff(&reference, &s),
                    self.describe()
                ));
            }
        }
        // Honest nodes never have anything that a server keeps out.
        if self.nodes.iter().all(|n| n.adversary.is_none()) {
            for n in &self.nodes {
                let kept_out = n.views.iter().map(|v| v.stats().kept_out).sum::<u64>();
                if kept_out > 0 {
                    return Err(format!(
                        "seed {:#x}: {} kept {kept_out} honest entries out",
                        self.seed, n.name
                    ));
                }
            }
        }
        Ok(())
    }

    /// MLS mode: checks that, for every group, every honest running device
    /// the membership log wants in it is in it, at the same epoch on the
    /// same chain, with no leaf the log doesn't want.
    pub fn check_groups(&self) -> Result<(), String> {
        let honest = self.honest_indices();
        let Some(first) = honest.first() else {
            return Ok(());
        };
        let Some(store) = self.nodes[*first].views.first().map(|v| v.store()) else {
            return Ok(());
        };
        let view = store.membership();
        let specs = pooch_group::roster::desired(view, &view.state());
        for (kind, spec) in &specs {
            let mut reference: Option<(String, Vec<EntryId>, Option<u64>)> = None;
            for i in &honest {
                let n = &self.nodes[*i];
                let (Some(e), Some(a)) = (&n.engine, &n.author) else {
                    continue;
                };
                let leaf = pooch_group::Leaf {
                    identity: a.id(),
                    device: a.key().public(),
                };
                if !spec.leaves.contains(&leaf) {
                    continue;
                }
                let got = (e.chain(*kind), e.epoch(*kind));
                if got.1.is_none() {
                    return Err(format!(
                        "seed {:#x}: {} is not in group {kind:?} (chain {})",
                        self.seed,
                        n.name,
                        got.0.len()
                    ));
                }
                let leaves: BTreeSet<pooch_group::Leaf> = e.leaves(*kind).into_iter().collect();
                if !leaves.is_subset(&spec.leaves) {
                    return Err(format!(
                        "seed {:#x}: {} has unwanted leaves in {kind:?}",
                        self.seed, n.name
                    ));
                }
                match &reference {
                    None => reference = Some((n.name.clone(), got.0, got.1)),
                    Some((rn, chain, epoch)) => {
                        if *chain != got.0 || *epoch != got.1 {
                            let short = |c: &[EntryId]| {
                                c.iter()
                                    .map(|x| x.to_hex()[..6].to_string())
                                    .collect::<Vec<_>>()
                            };
                            return Err(format!(
                                "seed {:#x}: group {kind:?}: {rn} at epoch {epoch:?} (chain {:?}) but {} at {:?} (chain {:?})\n  {}",
                                self.seed,
                                short(chain),
                                n.name,
                                got.1,
                                short(&got.0),
                                self.describe()
                            ));
                        }
                    }
                }
            }
        }
        Ok(())
    }

    /// Fork proofs held by a node.
    pub fn fork_proofs(&self, name: &str) -> Result<Vec<ForkProof>, SimError> {
        Ok(self.sync(name)?.fork_proofs().to_vec())
    }

    /// The simulation's seeded random source (for scripts that want more
    /// randomness from the same seed).
    pub fn rng(&mut self) -> &mut SimRng {
        &mut self.rng
    }
}

/// MLS mode: runs a node's engine until it has nothing more to say this
/// tick, inserting the key-log entries it returns, then sends what the
/// outbox can seal now. `whole`: see [`Engine::nothing_missing`].
fn run_engine(node: &mut SimNode, whole: bool, ts: u64) {
    if node.views.len() != 1 {
        return;
    }
    let (Some(engine), Some(author), Some(view)) = (
        node.engine.as_mut(),
        node.author.as_mut(),
        node.views.first_mut(),
    ) else {
        return;
    };
    engine.nothing_missing(whole, ts);
    for _ in 0..6 {
        let bodies = engine.step(view.store(), author.key(), ts);
        if bodies.is_empty() {
            break;
        }
        for b in bodies {
            let e = author.key_entry(view.store(), &b, ts);
            let _ = view.add_local(e.bytes());
        }
    }
    // Entries sealed on a losing branch, sealed again (decided
    // 21 Dec 2026); one not sendable yet waits for a later tick.
    for r in engine.reposts_due(view.store()) {
        if let Ok(e) = author.reposted(engine, view.store(), &r, ts) {
            let _ = view.add_local(e.bytes());
        }
    }
    while let Some((log, body)) = node.outbox.front() {
        match author.sealed(engine, view.store(), *log, body, ts) {
            Ok(e) => {
                let _ = view.add_local(e.bytes());
                node.outbox.pop_front();
            }
            // No longer a reader (removed meanwhile): drop it, like a
            // client that tells its user the message can't be sent. The same
            // for an agent at the loop limit: it would wait for a person who
            // may never write, and nothing would come to rest.
            Err(Blocked::NotAllowed | Blocked::UnknownLog | Blocked::AgentsInARow) => {
                node.outbox.pop_front();
            }
            Err(_) => break,
        }
    }
}

/// Filters entries written by censored identities out of an `Entries`
/// message (forking server only).
fn censor_event(ev: TransportEvent, censor: Option<&BTreeSet<IdentityId>>) -> TransportEvent {
    let Some(censor) = censor.filter(|c| !c.is_empty()) else {
        return ev;
    };
    let TransportEvent::Frame { from, frame } = ev else {
        return ev;
    };
    let Ok(Message::Entries { req, entries }) = Message::decode(frame.as_bytes()) else {
        return TransportEvent::Frame { from, frame };
    };
    let kept: Vec<Vec<u8>> = entries
        .into_iter()
        .filter(|b| SignedEntry::decode(b).map_or(true, |e| !censor.contains(&e.author_identity())))
        .collect();
    // Fewer entries than a frame that already fit, so this cannot fail;
    // fall back to the original frame anyway.
    let frame = Frame::new(Message::Entries { req, entries: kept }.encode()).unwrap_or(frame);
    TransportEvent::Frame { from, frame }
}

/// A short description of how two snapshots differ.
pub fn diff(a: &Snapshot, b: &Snapshot) -> String {
    let ka: BTreeSet<_> = a.statuses.keys().collect();
    let kb: BTreeSet<_> = b.statuses.keys().collect();
    let only_a = ka.difference(&kb).count();
    let only_b = kb.difference(&ka).count();
    if only_a > 0 || only_b > 0 {
        return format!(
            "entry sets differ ({} vs {} entries; {only_a} only in the first, {only_b} only in the second)",
            a.len(),
            b.len()
        );
    }
    let status = a
        .statuses
        .iter()
        .find(|(id, s)| b.statuses.get(*id) != Some(*s));
    if let Some((id, s)) = status {
        return format!("status of {id:?}: {s:?} vs {:?}", b.statuses.get(id));
    }
    if a.logs != b.logs {
        return "display orders differ".into();
    }
    if a.state != b.state {
        return format!("membership states differ: {:?} vs {:?}", a.state, b.state);
    }
    if a.equivocations != b.equivocations {
        return format!(
            "equivocations differ: {:?} vs {:?}",
            a.equivocations, b.equivocations
        );
    }
    if a.forked_chains != b.forked_chains {
        return format!(
            "forked statement chains differ: {:?} vs {:?}",
            a.forked_chains, b.forked_chains
        );
    }
    "unknown difference".into()
}
