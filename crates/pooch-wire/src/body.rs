//! Entry bodies, one type per known kind.
//!
//! A body is a fixed-order CBOR array, stored inside the entry's `body`
//! byte string. Keeping the body opaque at the entry level is what lets an
//! app store and sync an entry whose kind it does not understand.
//!
//! From spike 4, content bodies (channel and thread kinds) are sealed under
//! a period key: the entry's `body` holds a [`crate::envelope::Sealed`],
//! and these types describe the plaintext inside it. Membership and key-log
//! bodies (the "access envelope" kinds, §5.2) stay readable.
//!
//! Rules: `Option` is `null` when absent; set-like lists (`Scope` members,
//! `ChannelScope::Only`, mentions) are sorted and deduplicated on encode and
//! must be strictly ascending on decode; strings are UTF-8 text.

use pooch_crypto::PublicKey;

use crate::codec::{Dec, Enc, decode_canonical};
use crate::file::Attachment;
use crate::{ChannelId, EntryId, IdentityId, Kind, WireError};

/// Membership roles, lowest to highest. `Ord` follows rank:
/// `Member < Mod < Admin < Owner`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Role {
    /// Ordinary member.
    Member,
    /// Moderator.
    Mod,
    /// Administrator.
    Admin,
    /// The community owner. Exactly one, fixed at genesis in spike 1.
    Owner,
}

impl Role {
    fn code(self) -> u8 {
        match self {
            Role::Member => 0,
            Role::Mod => 1,
            Role::Admin => 2,
            Role::Owner => 3,
        }
    }

    fn from_code(c: u8) -> Result<Role, WireError> {
        Ok(match c {
            0 => Role::Member,
            1 => Role::Mod,
            2 => Role::Admin,
            3 => Role::Owner,
            _ => return Err(WireError::Shape(format!("unknown role {c}"))),
        })
    }
}

/// Community type, a hook for future pop-up rooms (§17). Spike 1 does not
/// act on it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CommunityKind {
    /// A normal, long-lived community.
    Standard,
    /// A temporary room that expires.
    Ephemeral,
}

/// Task status (DD §11).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum TaskStatus {
    /// Open.
    Open,
    /// In progress.
    InProgress,
    /// Blocked.
    Blocked,
    /// Done.
    Done,
}

impl TaskStatus {
    fn code(self) -> u8 {
        match self {
            TaskStatus::Open => 0,
            TaskStatus::InProgress => 1,
            TaskStatus::Blocked => 2,
            TaskStatus::Done => 3,
        }
    }

    fn from_code(c: u8) -> Result<TaskStatus, WireError> {
        Ok(match c {
            0 => TaskStatus::Open,
            1 => TaskStatus::InProgress,
            2 => TaskStatus::Blocked,
            3 => TaskStatus::Done,
            _ => return Err(WireError::Shape(format!("unknown task status {c}"))),
        })
    }
}

/// Which channels an agent cap applies to.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ChannelScope {
    /// Every channel.
    All,
    /// Only these channels.
    Only(Vec<ChannelId>),
}

impl ChannelScope {
    /// True if `channel` is covered.
    pub fn contains(&self, channel: &ChannelId) -> bool {
        match self {
            ChannelScope::All => true,
            ChannelScope::Only(list) => list.contains(channel),
        }
    }

    /// The channels covered by both scopes.
    pub fn intersect(&self, other: &ChannelScope) -> ChannelScope {
        match (self, other) {
            (ChannelScope::All, x) | (x, ChannelScope::All) => x.clone(),
            (ChannelScope::Only(a), ChannelScope::Only(b)) => {
                // Sorted, so the result does not depend on operand order.
                let mut both: Vec<ChannelId> =
                    a.iter().filter(|c| b.contains(c)).copied().collect();
                both.sort();
                both.dedup();
                ChannelScope::Only(both)
            }
        }
    }
}

/// What an agent may do. Used both for the admin cap (`agent_cap`) and for
/// the capabilities the owner requests in the cert (`agent_cert`). The
/// effective permission is the intersection of the two (§11.2).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AgentCaps {
    /// Channels the agent may use.
    pub channels: ChannelScope,
    /// May post.
    pub can_post: bool,
    /// May read history from before it joined.
    pub can_read_history: bool,
    /// May send and receive DMs.
    pub can_dm: bool,
    /// May read attachments (separate from messages, DD §11).
    pub can_read_attachments: bool,
    /// Posts per minute, enforced by the server (not in spike 1).
    pub rate_limit_per_min: u32,
}

impl AgentCaps {
    /// The intersection: each permission only if both allow it, the lower
    /// rate limit, and the common channels.
    pub fn intersect(&self, other: &AgentCaps) -> AgentCaps {
        AgentCaps {
            channels: self.channels.intersect(&other.channels),
            can_post: self.can_post && other.can_post,
            can_read_history: self.can_read_history && other.can_read_history,
            can_dm: self.can_dm && other.can_dm,
            can_read_attachments: self.can_read_attachments && other.can_read_attachments,
            rate_limit_per_min: self.rate_limit_per_min.min(other.rate_limit_per_min),
        }
    }

    /// Everything allowed, every channel. A neutral element for
    /// [`AgentCaps::intersect`].
    pub fn all() -> AgentCaps {
        AgentCaps {
            channels: ChannelScope::All,
            can_post: true,
            can_read_history: true,
            can_dm: true,
            can_read_attachments: true,
            rate_limit_per_min: u32::MAX,
        }
    }
}

/// Who may ask or command an agent (DD §10). An empty scope (the default)
/// means nobody but the owner.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Scope {
    /// Specific identities.
    pub users: Vec<IdentityId>,
    /// Anyone posting in these channels.
    pub channels: Vec<ChannelId>,
    /// Anyone holding at least this role.
    pub roles: Vec<Role>,
    /// Every member.
    pub everyone: bool,
}

/// Body of `community_genesis`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CommunityGenesis {
    /// Community name.
    pub name: String,
    /// Standard or ephemeral (hook only).
    pub community_kind: CommunityKind,
    /// Expiry for an ephemeral community (hook only).
    pub expires_at: Option<u64>,
    /// The public half of the founder's recovery code (spike 17). It can't
    /// be added later, so there always is one.
    pub recovery: PublicKey,
}

/// Body of `identity_genesis`: whose identity it is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum IdentityGenesis {
    /// A person's.
    Person {
        /// The public half of their recovery code (spike 17), as in
        /// [`CommunityGenesis`].
        recovery: PublicKey,
    },
    /// An agent's. It has no code: its owner can set up another agent.
    Agent {
        /// Its owner's identity ID. An `agent_cert` is only accepted for an
        /// identity whose genesis names the cert's author.
        of: IdentityId,
    },
    /// A community server's. It has no code either: its keys are backed up
    /// with the community.
    Server,
}

impl IdentityGenesis {
    /// An agent's owner.
    pub fn agent_of(&self) -> Option<IdentityId> {
        match self {
            IdentityGenesis::Agent { of } => Some(*of),
            _ => None,
        }
    }

    /// A person's recovery key.
    pub fn recovery(&self) -> Option<PublicKey> {
        match self {
            IdentityGenesis::Person { recovery } => Some(*recovery),
            _ => None,
        }
    }
}

/// Most devices one `identity_recover` can name.
pub const MAX_RECOVER_DEVICES: usize = 32;

/// Body of `identity_recover` (spike 17), signed with the key made from a
/// recovery code. In this entry the `device` field holds that key.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct IdentityRecover {
    /// The public half of the next code: each one works once.
    pub next: PublicKey,
    /// The identity's devices from here on, and no others: 1 to
    /// [`MAX_RECOVER_DEVICES`]. `None` only replaces the code.
    pub devices: Option<Vec<PublicKey>>,
}

/// Body of `device_add` and `device_remove`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DeviceChange {
    /// The device key being added or revoked.
    pub device: PublicKey,
}

/// Body of `member_add`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MemberAdd {
    /// The identity joining.
    pub identity: IdentityId,
}

/// Body of `role_set`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RoleSet {
    /// Whose role changes.
    pub target: IdentityId,
    /// The new role.
    pub role: Role,
}

/// Body of `ban`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Ban {
    /// Who is banned.
    pub target: IdentityId,
    /// Optional reason, shown in the audit log.
    pub reason: Option<String>,
}

/// Body of `unban`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Unban {
    /// Whose ban is lifted.
    pub target: IdentityId,
}

/// Body of `member_remove` (spike 10). There is no reason field on purpose:
/// it would put an accusation in a permanent log every member holds.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MemberRemove {
    /// Who is removed.
    pub target: IdentityId,
}

/// Body of `protocol_level`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProtocolLevel {
    /// The level from here on ([`crate::LEVEL`]).
    pub level: u32,
}

/// Most entries one `void` can list.
pub const MAX_VOID: usize = 100;

/// Body of `void`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Void {
    /// The entries that don't count: 1 to [`MAX_VOID`] bans, removals or
    /// demotions.
    pub entries: Vec<EntryId>,
}

/// Body of `channel_create`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ChannelCreate {
    /// Initial name.
    pub name: String,
    /// Initial topic.
    pub topic: String,
}

/// Body of `channel_set`. At least one field must be set.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ChannelSet {
    /// The channel (its `channel_create` entry ID).
    pub channel: ChannelId,
    /// New name, if changing.
    pub name: Option<String>,
    /// New topic, if changing.
    pub topic: Option<String>,
}

/// Body of `agent_cert`, signed by the owner (§11.1).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AgentCert {
    /// The agent's per-community identity ID.
    pub agent: IdentityId,
    /// Provider label, e.g. `anthropic` or `local` (a declaration).
    pub provider: String,
    /// Whether the agent keeps memory.
    pub memory: bool,
    /// What the owner allows the agent to do.
    pub requested: AgentCaps,
    /// Who may ask (answers only).
    pub ask: Scope,
    /// Who may command (actions).
    pub command: Scope,
    /// Optional expiry, checked against the evaluating device's clock.
    pub expires_at: Option<u64>,
}

/// Body of `agent_cap`, signed by an admin (§11.2).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AgentCap {
    /// The agent identity.
    pub agent: IdentityId,
    /// The cap.
    pub caps: AgentCaps,
}

/// Body of `server_list` (protocol-outline §13): the community's servers,
/// primary first. The order is the sequencer priority (§7.4). Only the
/// owner's counts.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ServerList {
    /// Server identities, primary first, no repeats.
    pub servers: Vec<IdentityId>,
}

/// Body of `channel_members`: makes a channel restricted (decision 3: it
/// gets its own MLS group) or open again.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ChannelMembers {
    /// The channel.
    pub channel: ChannelId,
    /// `None`: open to every member. `Some(list)`: only these identities
    /// (plus the community's servers, which serve it in default mode).
    pub members: Option<Vec<IdentityId>>,
}

/// Body of `dm_open`: a DM or group DM. Its log ID is the entry ID; its
/// MLS group has only the listed identities' devices (no server).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DmOpen {
    /// The participants, the author included.
    pub members: Vec<IdentityId>,
}

/// Body of `profile_set`: the author's own display name in this
/// community, and an optional avatar (an emoji, or `hue:N` for one of the
/// app's colours). Last-writer-wins per identity. Names are not unique;
/// apps show a key-derived badge next to them (design-decisions "Names").
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProfileSet {
    /// The display name (checked by the reader: see `pooch-auth`'s name
    /// rules). Empty clears it back to the key-derived name.
    pub name: String,
    /// The avatar, if any.
    pub avatar: Option<String>,
}

/// Body of `agent_pause` (owner) and `agent_mute` (admin): turns the flag
/// on or off for one agent (protocol-outline §11.5).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AgentFlag {
    /// The agent.
    pub agent: IdentityId,
    /// `true` pauses (mutes); `false` resumes (unmutes).
    pub on: bool,
}

/// Body of `approval_request`: an agent asks for one exact action to be
/// approved (protocol-outline §11.5).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ApprovalRequest {
    /// BLAKE3 of the exact action (the agent's daemon computes it from the
    /// action's canonical bytes and releases the action only for a
    /// response naming the same hash).
    pub action_hash: crate::Hash,
    /// What the action is, in plain words, for the approval card.
    pub summary: String,
    /// Who may answer (the owner, and anyone else named).
    pub approvers: Vec<IdentityId>,
    /// Admins may answer too (for community actions).
    pub admin: bool,
    /// After this (ms since 1970, the responder's clock) answers don't
    /// count.
    pub expires_at: u64,
}

/// Body of `approval_response`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ApprovalResponse {
    /// The `approval_request` entry.
    pub request: EntryId,
    /// The action hash, repeated: a response only counts if it matches.
    pub action_hash: crate::Hash,
    /// `true` approves, `false` denies.
    pub approve: bool,
}

/// A 32-byte MLS group reference (Pooch's name for an MLS group ID).
pub type GroupRef = crate::Hash;

/// Body of `key_package`: the author device's MLS KeyPackage
/// (TLS-serialized, RFC 9420 §10). Marked last-resort, so it can be used
/// for several groups and for a re-add after a lost fork.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct KeyPackageBody {
    /// The TLS-serialized KeyPackage.
    pub key_package: Vec<u8>,
}

/// Bytes carried in the entry itself, or split across `key_blob` entries
/// when they would not fit (post-quantum MLS messages are large: a
/// Welcome carries the ratchet tree, about 1.2 KB of X-Wing key per node).
/// Encoded `[0, bytes]` or `[1, [blob hash...]]`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Blob {
    /// The bytes.
    Inline(Vec<u8>),
    /// The BLAKE3 hashes of `key_blob` data, in order; the bytes are their
    /// concatenation. Never empty.
    Parts(Vec<crate::Hash>),
}

/// Body of `key_blob`: one piece of a [`Blob`]. Its address is
/// `BLAKE3(data)`, so any member may carry it and copies are harmless.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct KeyBlob {
    /// The piece.
    pub data: Vec<u8>,
}

impl KeyBlob {
    /// The piece's address.
    pub fn address(&self) -> crate::Hash {
        pooch_crypto::hash_blake3(&self.data)
    }
}

/// Body of `mls_commit`: one MLS Commit taking `group` from `epoch` to
/// `epoch + 1`. It counts only once a sequencer orders it (`mls_order`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MlsCommit {
    /// The group.
    pub group: GroupRef,
    /// The epoch the Commit was made in.
    pub epoch: u64,
    /// The ordered `mls_commit` that produced `epoch`; `None` for a group
    /// that the author created locally at epoch 0.
    pub prev: Option<EntryId>,
    /// The TLS-serialized MLS message holding the Commit.
    pub commit: Blob,
    /// The TLS-serialized Welcome for added devices, if any.
    pub welcome: Option<Blob>,
}

/// Body of `mls_order`: the author, a sequencer, picks the one Commit for
/// `group` at `epoch`. The entry signature is the sequencer's signature.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MlsOrder {
    /// The group.
    pub group: GroupRef,
    /// The epoch the chosen Commit was made in.
    pub epoch: u64,
    /// The chosen `mls_commit` entry.
    pub commit: EntryId,
}

/// Body of `history_grant`: old period keys for one device, sealed with
/// HPKE (the suite's X-Wing KEM) to that device's KeyPackage init key.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HistoryGrant {
    /// The group the keys belong to.
    pub group: GroupRef,
    /// The receiving device.
    pub device: PublicKey,
    /// The `key_package` entry whose init key the grant is sealed to.
    pub key_package: EntryId,
    /// HPKE encapsulated key.
    pub kem_output: Vec<u8>,
    /// HPKE ciphertext of the encoded key list.
    pub ciphertext: Vec<u8>,
}

/// Body of `message`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Message {
    /// Text.
    pub text: String,
    /// Mentioned identities.
    pub mentions: Vec<IdentityId>,
    /// The message this replies to.
    pub reply_to: Option<EntryId>,
    /// Files, at most [`crate::file::MAX_FILES`] (spike 9). Written only
    /// when there are any, so a message without files is encoded as it
    /// always was.
    pub files: Vec<Attachment>,
}

/// Body of `edit`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Edit {
    /// The message being edited.
    pub target: EntryId,
    /// Replacement text.
    pub text: String,
}

/// Body of `delete`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Delete {
    /// The message being deleted.
    pub target: EntryId,
}

/// Body of `react`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct React {
    /// The entry reacted to.
    pub target: EntryId,
    /// Emoji, or a custom emoji's hash in hex.
    pub emoji: String,
    /// `true` adds the reaction, `false` removes it.
    pub on: bool,
}

/// Body of `thread_open`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ThreadOpen {
    /// The message the thread hangs off.
    pub root: EntryId,
    /// Thread title.
    pub title: String,
}

/// Body of `task_set`: each field is last-writer-wins on its own. For
/// `assignee` and `due`, `None` leaves the field alone, `Some(None)` clears
/// it and `Some(Some(x))` sets it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TaskSet {
    /// New status.
    pub status: Option<TaskStatus>,
    /// New assignee (human or agent).
    pub assignee: Option<Option<IdentityId>>,
    /// New due date (ms since the Unix epoch).
    pub due: Option<Option<u64>>,
}

/// A decoded body.
#[derive(Clone, Debug, PartialEq, Eq)]
#[allow(missing_docs)]
pub enum Body {
    CommunityGenesis(CommunityGenesis),
    IdentityGenesis(IdentityGenesis),
    DeviceAdd(DeviceChange),
    DeviceRemove(DeviceChange),
    IdentityRecover(IdentityRecover),
    MemberAdd(MemberAdd),
    RoleSet(RoleSet),
    Ban(Ban),
    Unban(Unban),
    MemberRemove(MemberRemove),
    ProtocolLevel(ProtocolLevel),
    Void(Void),
    ChannelCreate(ChannelCreate),
    ChannelSet(ChannelSet),
    AgentCert(AgentCert),
    AgentCap(AgentCap),
    ServerList(ServerList),
    ChannelMembers(ChannelMembers),
    DmOpen(DmOpen),
    ProfileSet(ProfileSet),
    AgentPause(AgentFlag),
    AgentMute(AgentFlag),
    ApprovalRequest(ApprovalRequest),
    ApprovalResponse(ApprovalResponse),
    KeyPackage(KeyPackageBody),
    MlsCommit(MlsCommit),
    MlsOrder(MlsOrder),
    HistoryGrant(HistoryGrant),
    KeyBlob(KeyBlob),
    Message(Message),
    Edit(Edit),
    Delete(Delete),
    React(React),
    ThreadOpen(ThreadOpen),
    TaskSet(TaskSet),
}

impl Body {
    /// The kind this body belongs to.
    pub fn kind(&self) -> Kind {
        match self {
            Body::CommunityGenesis(_) => Kind::COMMUNITY_GENESIS,
            Body::IdentityGenesis(_) => Kind::IDENTITY_GENESIS,
            Body::DeviceAdd(_) => Kind::DEVICE_ADD,
            Body::DeviceRemove(_) => Kind::DEVICE_REMOVE,
            Body::IdentityRecover(_) => Kind::IDENTITY_RECOVER,
            Body::MemberAdd(_) => Kind::MEMBER_ADD,
            Body::RoleSet(_) => Kind::ROLE_SET,
            Body::Ban(_) => Kind::BAN,
            Body::Unban(_) => Kind::UNBAN,
            Body::MemberRemove(_) => Kind::MEMBER_REMOVE,
            Body::ProtocolLevel(_) => Kind::PROTOCOL_LEVEL,
            Body::Void(_) => Kind::VOID,
            Body::ChannelCreate(_) => Kind::CHANNEL_CREATE,
            Body::ChannelSet(_) => Kind::CHANNEL_SET,
            Body::AgentCert(_) => Kind::AGENT_CERT,
            Body::AgentCap(_) => Kind::AGENT_CAP,
            Body::ServerList(_) => Kind::SERVER_LIST,
            Body::ChannelMembers(_) => Kind::CHANNEL_MEMBERS,
            Body::DmOpen(_) => Kind::DM_OPEN,
            Body::ProfileSet(_) => Kind::PROFILE_SET,
            Body::AgentPause(_) => Kind::AGENT_PAUSE,
            Body::AgentMute(_) => Kind::AGENT_MUTE,
            Body::ApprovalRequest(_) => Kind::APPROVAL_REQUEST,
            Body::ApprovalResponse(_) => Kind::APPROVAL_RESPONSE,
            Body::KeyPackage(_) => Kind::KEY_PACKAGE,
            Body::MlsCommit(_) => Kind::MLS_COMMIT,
            Body::MlsOrder(_) => Kind::MLS_ORDER,
            Body::HistoryGrant(_) => Kind::HISTORY_GRANT,
            Body::KeyBlob(_) => Kind::KEY_BLOB,
            Body::Message(_) => Kind::MESSAGE,
            Body::Edit(_) => Kind::EDIT,
            Body::Delete(_) => Kind::DELETE,
            Body::React(_) => Kind::REACT,
            Body::ThreadOpen(_) => Kind::THREAD_OPEN,
            Body::TaskSet(_) => Kind::TASK_SET,
        }
    }

    /// Canonical encoding of the body.
    pub fn encode(&self) -> Vec<u8> {
        let mut e = Enc::new();
        self.write(&mut e);
        e.into_bytes()
    }

    /// Decodes the body of an entry of `kind`. Unknown kinds give
    /// [`WireError::UnknownKind`]; callers decide what that means (§10).
    pub fn decode(kind: Kind, bytes: &[u8]) -> Result<Body, WireError> {
        decode_canonical(bytes, |d| Body::read(kind, d), Body::encode)
    }

    fn write(&self, e: &mut Enc) {
        match self {
            Body::CommunityGenesis(b) => {
                e.array(4).str(&b.name);
                e.u64(match b.community_kind {
                    CommunityKind::Standard => 0,
                    CommunityKind::Ephemeral => 1,
                });
                e.opt(&b.expires_at, |e, x| {
                    e.u64(*x);
                });
                e.key(&b.recovery);
            }
            Body::IdentityGenesis(b) => {
                match b {
                    IdentityGenesis::Person { recovery } => e.array(2).u64(0).key(recovery),
                    IdentityGenesis::Agent { of } => e.array(2).u64(1).hash(of),
                    IdentityGenesis::Server => e.array(1).u64(2),
                };
            }
            Body::IdentityRecover(b) => {
                e.array(2)
                    .key(&b.next)
                    .opt(&b.devices, |e, d| write_keys(e, d));
            }
            Body::DeviceAdd(b) | Body::DeviceRemove(b) => {
                e.array(1).key(&b.device);
            }
            Body::MemberAdd(b) => {
                e.array(1).hash(&b.identity);
            }
            Body::RoleSet(b) => {
                e.array(2).hash(&b.target).u64(u64::from(b.role.code()));
            }
            Body::Ban(b) => {
                e.array(2).hash(&b.target).opt(&b.reason, |e, x| {
                    e.str(x);
                });
            }
            Body::Unban(b) => {
                e.array(1).hash(&b.target);
            }
            Body::MemberRemove(b) => {
                e.array(1).hash(&b.target);
            }
            Body::ProtocolLevel(b) => {
                e.array(1).u64(u64::from(b.level));
            }
            Body::Void(b) => {
                e.array(1).hash_set(&b.entries);
            }
            Body::ChannelCreate(b) => {
                e.array(2).str(&b.name).str(&b.topic);
            }
            Body::ChannelSet(b) => {
                e.array(3).hash(&b.channel);
                e.opt(&b.name, |e, x| {
                    e.str(x);
                });
                e.opt(&b.topic, |e, x| {
                    e.str(x);
                });
            }
            Body::AgentCert(b) => {
                e.array(7).hash(&b.agent).str(&b.provider).bool(b.memory);
                write_caps(e, &b.requested);
                write_scope(e, &b.ask);
                write_scope(e, &b.command);
                e.opt(&b.expires_at, |e, x| {
                    e.u64(*x);
                });
            }
            Body::AgentCap(b) => {
                e.array(2).hash(&b.agent);
                write_caps(e, &b.caps);
            }
            Body::ServerList(b) => {
                e.array(1).list(&b.servers, |e, s| {
                    e.hash(s);
                });
            }
            Body::ChannelMembers(b) => {
                e.array(2).hash(&b.channel);
                match &b.members {
                    None => {
                        e.null();
                    }
                    Some(list) => {
                        e.hash_set(list);
                    }
                }
            }
            Body::DmOpen(b) => {
                e.array(1).hash_set(&b.members);
            }
            Body::ProfileSet(b) => {
                e.array(2).str(&b.name);
                e.opt(&b.avatar, |e, x| {
                    e.str(x);
                });
            }
            Body::AgentPause(b) | Body::AgentMute(b) => {
                e.array(2).hash(&b.agent).bool(b.on);
            }
            Body::ApprovalRequest(b) => {
                e.array(5)
                    .hash(&b.action_hash)
                    .str(&b.summary)
                    .hash_set(&b.approvers)
                    .bool(b.admin)
                    .u64(b.expires_at);
            }
            Body::ApprovalResponse(b) => {
                e.array(3)
                    .hash(&b.request)
                    .hash(&b.action_hash)
                    .bool(b.approve);
            }
            Body::KeyPackage(b) => {
                e.array(1).bytes(&b.key_package);
            }
            Body::MlsCommit(b) => {
                e.array(5).hash(&b.group).u64(b.epoch);
                e.opt(&b.prev, |e, x| {
                    e.hash(x);
                });
                write_blob(e, &b.commit);
                e.opt(&b.welcome, write_blob);
            }
            Body::KeyBlob(b) => {
                e.array(1).bytes(&b.data);
            }
            Body::MlsOrder(b) => {
                e.array(3).hash(&b.group).u64(b.epoch).hash(&b.commit);
            }
            Body::HistoryGrant(b) => {
                e.array(5)
                    .hash(&b.group)
                    .key(&b.device)
                    .hash(&b.key_package)
                    .bytes(&b.kem_output)
                    .bytes(&b.ciphertext);
            }
            Body::Message(b) => {
                e.array(if b.files.is_empty() { 3 } else { 4 })
                    .str(&b.text)
                    .hash_set(&b.mentions);
                e.opt(&b.reply_to, |e, x| {
                    e.hash(x);
                });
                if !b.files.is_empty() {
                    e.list(&b.files, |e, f| f.write(e));
                }
            }
            Body::Edit(b) => {
                e.array(2).hash(&b.target).str(&b.text);
            }
            Body::Delete(b) => {
                e.array(1).hash(&b.target);
            }
            Body::React(b) => {
                e.array(3).hash(&b.target).str(&b.emoji).bool(b.on);
            }
            Body::ThreadOpen(b) => {
                e.array(2).hash(&b.root).str(&b.title);
            }
            Body::TaskSet(b) => {
                e.array(3);
                e.opt(&b.status, |e, s| {
                    e.u64(u64::from(s.code()));
                });
                write_update(e, &b.assignee, |e, x| {
                    e.hash(x);
                });
                write_update(e, &b.due, |e, x| {
                    e.u64(*x);
                });
            }
        }
    }

    fn read(kind: Kind, d: &mut Dec<'_>) -> Result<Body, WireError> {
        Ok(match kind {
            Kind::COMMUNITY_GENESIS => {
                d.array_of(4)?;
                let name = d.str()?;
                let community_kind = match d.u8()? {
                    0 => CommunityKind::Standard,
                    1 => CommunityKind::Ephemeral,
                    c => return Err(WireError::Shape(format!("unknown community kind {c}"))),
                };
                Body::CommunityGenesis(CommunityGenesis {
                    name,
                    community_kind,
                    expires_at: d.opt(|d| d.u64())?,
                    recovery: d.key()?,
                })
            }
            Kind::IDENTITY_GENESIS => {
                let len = d.array_any()?;
                Body::IdentityGenesis(match (d.u64()?, len) {
                    (0, 2) => IdentityGenesis::Person { recovery: d.key()? },
                    (1, 2) => IdentityGenesis::Agent { of: d.hash()? },
                    (2, 1) => IdentityGenesis::Server,
                    (k, _) => return Err(WireError::Shape(format!("no such identity: {k}"))),
                })
            }
            Kind::IDENTITY_RECOVER => {
                d.array_of(2)?;
                Body::IdentityRecover(IdentityRecover {
                    next: d.key()?,
                    devices: d.opt(read_devices)?,
                })
            }
            Kind::DEVICE_ADD => {
                d.array_of(1)?;
                Body::DeviceAdd(DeviceChange { device: d.key()? })
            }
            Kind::DEVICE_REMOVE => {
                d.array_of(1)?;
                Body::DeviceRemove(DeviceChange { device: d.key()? })
            }
            Kind::MEMBER_ADD => {
                d.array_of(1)?;
                Body::MemberAdd(MemberAdd {
                    identity: d.hash()?,
                })
            }
            Kind::ROLE_SET => {
                d.array_of(2)?;
                let target = d.hash()?;
                let role = Role::from_code(d.u8()?)?;
                Body::RoleSet(RoleSet { target, role })
            }
            Kind::BAN => {
                d.array_of(2)?;
                let target = d.hash()?;
                let reason = d.opt(|d| d.str())?;
                Body::Ban(Ban { target, reason })
            }
            Kind::UNBAN => {
                d.array_of(1)?;
                Body::Unban(Unban { target: d.hash()? })
            }
            Kind::MEMBER_REMOVE => {
                d.array_of(1)?;
                Body::MemberRemove(MemberRemove { target: d.hash()? })
            }
            Kind::PROTOCOL_LEVEL => {
                d.array_of(1)?;
                Body::ProtocolLevel(ProtocolLevel { level: d.u32()? })
            }
            Kind::VOID => {
                d.array_of(1)?;
                let entries = d.hash_set()?;
                if entries.is_empty() || entries.len() > MAX_VOID {
                    return Err(WireError::Shape("void out of bounds".into()));
                }
                Body::Void(Void { entries })
            }
            Kind::CHANNEL_CREATE => {
                d.array_of(2)?;
                let name = d.str()?;
                let topic = d.str()?;
                Body::ChannelCreate(ChannelCreate { name, topic })
            }
            Kind::CHANNEL_SET => {
                d.array_of(3)?;
                let channel = d.hash()?;
                let name = d.opt(|d| d.str())?;
                let topic = d.opt(|d| d.str())?;
                Body::ChannelSet(ChannelSet {
                    channel,
                    name,
                    topic,
                })
            }
            Kind::AGENT_CERT => {
                d.array_of(7)?;
                let agent = d.hash()?;
                let provider = d.str()?;
                let memory = d.bool()?;
                let requested = read_caps(d)?;
                let ask = read_scope(d)?;
                let command = read_scope(d)?;
                let expires_at = d.opt(|d| d.u64())?;
                Body::AgentCert(AgentCert {
                    agent,
                    provider,
                    memory,
                    requested,
                    ask,
                    command,
                    expires_at,
                })
            }
            Kind::AGENT_CAP => {
                d.array_of(2)?;
                let agent = d.hash()?;
                let caps = read_caps(d)?;
                Body::AgentCap(AgentCap { agent, caps })
            }
            Kind::SERVER_LIST => {
                d.array_of(1)?;
                let servers = d.list(|d| d.hash())?;
                for (i, s) in servers.iter().enumerate() {
                    if servers[..i].contains(s) {
                        return Err(WireError::Shape("server listed twice".into()));
                    }
                }
                Body::ServerList(ServerList { servers })
            }
            Kind::CHANNEL_MEMBERS => {
                d.array_of(2)?;
                let channel = d.hash()?;
                let members = d.opt(|d| d.hash_set())?;
                Body::ChannelMembers(ChannelMembers { channel, members })
            }
            Kind::DM_OPEN => {
                d.array_of(1)?;
                Body::DmOpen(DmOpen {
                    members: d.hash_set()?,
                })
            }
            Kind::PROFILE_SET => {
                d.array_of(2)?;
                let name = d.str()?;
                let avatar = d.opt(|d| d.str())?;
                Body::ProfileSet(ProfileSet { name, avatar })
            }
            Kind::AGENT_PAUSE | Kind::AGENT_MUTE => {
                d.array_of(2)?;
                let flag = AgentFlag {
                    agent: d.hash()?,
                    on: d.bool()?,
                };
                if kind == Kind::AGENT_PAUSE {
                    Body::AgentPause(flag)
                } else {
                    Body::AgentMute(flag)
                }
            }
            Kind::APPROVAL_REQUEST => {
                d.array_of(5)?;
                let action_hash = d.hash()?;
                let summary = d.str()?;
                let approvers = d.hash_set()?;
                let admin = d.bool()?;
                let expires_at = d.u64()?;
                Body::ApprovalRequest(ApprovalRequest {
                    action_hash,
                    summary,
                    approvers,
                    admin,
                    expires_at,
                })
            }
            Kind::APPROVAL_RESPONSE => {
                d.array_of(3)?;
                let request = d.hash()?;
                let action_hash = d.hash()?;
                let approve = d.bool()?;
                Body::ApprovalResponse(ApprovalResponse {
                    request,
                    action_hash,
                    approve,
                })
            }
            Kind::KEY_PACKAGE => {
                d.array_of(1)?;
                Body::KeyPackage(KeyPackageBody {
                    key_package: d.bytes()?.to_vec(),
                })
            }
            Kind::MLS_COMMIT => {
                d.array_of(5)?;
                let group = d.hash()?;
                let epoch = d.u64()?;
                let prev = d.opt(|d| d.hash())?;
                let commit = read_blob(d)?;
                let welcome = d.opt(read_blob)?;
                Body::MlsCommit(MlsCommit {
                    group,
                    epoch,
                    prev,
                    commit,
                    welcome,
                })
            }
            Kind::KEY_BLOB => {
                d.array_of(1)?;
                Body::KeyBlob(KeyBlob {
                    data: d.bytes()?.to_vec(),
                })
            }
            Kind::MLS_ORDER => {
                d.array_of(3)?;
                let group = d.hash()?;
                let epoch = d.u64()?;
                let commit = d.hash()?;
                Body::MlsOrder(MlsOrder {
                    group,
                    epoch,
                    commit,
                })
            }
            Kind::HISTORY_GRANT => {
                d.array_of(5)?;
                let group = d.hash()?;
                let device = d.key()?;
                let key_package = d.hash()?;
                let kem_output = d.bytes()?.to_vec();
                let ciphertext = d.bytes()?.to_vec();
                Body::HistoryGrant(HistoryGrant {
                    group,
                    device,
                    key_package,
                    kem_output,
                    ciphertext,
                })
            }
            Kind::MESSAGE => {
                let n = d.array_any()?;
                if n != 3 && n != 4 {
                    return Err(WireError::Shape("message length".into()));
                }
                let text = d.str()?;
                let mentions = d.hash_set()?;
                let reply_to = d.opt(|d| d.hash())?;
                let files = if n == 4 {
                    d.list(Attachment::read)?
                } else {
                    Vec::new()
                };
                if (n == 4 && files.is_empty()) || files.len() > crate::file::MAX_FILES {
                    return Err(WireError::Shape("number of files".into()));
                }
                Body::Message(Message {
                    text,
                    mentions,
                    reply_to,
                    files,
                })
            }
            Kind::EDIT => {
                d.array_of(2)?;
                let target = d.hash()?;
                let text = d.str()?;
                Body::Edit(Edit { target, text })
            }
            Kind::DELETE => {
                d.array_of(1)?;
                Body::Delete(Delete { target: d.hash()? })
            }
            Kind::REACT => {
                d.array_of(3)?;
                let target = d.hash()?;
                let emoji = d.str()?;
                let on = d.bool()?;
                Body::React(React { target, emoji, on })
            }
            Kind::THREAD_OPEN => {
                d.array_of(2)?;
                let root = d.hash()?;
                let title = d.str()?;
                Body::ThreadOpen(ThreadOpen { root, title })
            }
            Kind::TASK_SET => {
                d.array_of(3)?;
                let status = d.opt(|d| TaskStatus::from_code(d.u8()?))?;
                let assignee = read_update(d, |d| d.hash())?;
                let due = read_update(d, |d| d.u64())?;
                Body::TaskSet(TaskSet {
                    status,
                    assignee,
                    due,
                })
            }
            other => return Err(WireError::UnknownKind(other)),
        })
    }
}

fn write_blob(e: &mut Enc, b: &Blob) {
    e.array(2);
    match b {
        Blob::Inline(bytes) => {
            e.u64(0).bytes(bytes);
        }
        Blob::Parts(parts) => {
            e.u64(1).list(parts, |e, h| {
                e.hash(h);
            });
        }
    }
}

fn read_blob(d: &mut Dec<'_>) -> Result<Blob, WireError> {
    d.array_of(2)?;
    match d.u64()? {
        0 => Ok(Blob::Inline(d.bytes()?.to_vec())),
        1 => {
            let parts = d.list(|d| d.hash())?;
            if parts.is_empty() {
                return Err(WireError::Shape("blob with no parts".into()));
            }
            Ok(Blob::Parts(parts))
        }
        _ => Err(WireError::Shape("unknown blob form".into())),
    }
}

fn write_caps(e: &mut Enc, c: &AgentCaps) {
    e.array(6);
    match &c.channels {
        ChannelScope::All => {
            e.null();
        }
        ChannelScope::Only(list) => {
            e.hash_set(list);
        }
    }
    e.bool(c.can_post)
        .bool(c.can_read_history)
        .bool(c.can_dm)
        .bool(c.can_read_attachments)
        .u64(u64::from(c.rate_limit_per_min));
}

fn read_caps(d: &mut Dec<'_>) -> Result<AgentCaps, WireError> {
    d.array_of(6)?;
    let channels = match d.opt(|d| d.hash_set())? {
        None => ChannelScope::All,
        Some(list) => ChannelScope::Only(list),
    };
    Ok(AgentCaps {
        channels,
        can_post: d.bool()?,
        can_read_history: d.bool()?,
        can_dm: d.bool()?,
        can_read_attachments: d.bool()?,
        rate_limit_per_min: d.u32()?,
    })
}

fn write_scope(e: &mut Enc, s: &Scope) {
    let mut roles: Vec<u8> = s.roles.iter().map(|r| r.code()).collect();
    roles.sort_unstable();
    roles.dedup();
    e.array(4).hash_set(&s.users).hash_set(&s.channels);
    e.list(&roles, |e, r| {
        e.u64(u64::from(*r));
    });
    e.bool(s.everyone);
}

fn read_scope(d: &mut Dec<'_>) -> Result<Scope, WireError> {
    d.array_of(4)?;
    let users = d.hash_set()?;
    let channels = d.hash_set()?;
    let codes = d.list(|d| d.u8())?;
    if !codes.windows(2).all(|w| w[0] < w[1]) {
        return Err(WireError::UnsortedSet);
    }
    let roles = codes
        .into_iter()
        .map(Role::from_code)
        .collect::<Result<_, _>>()?;
    Ok(Scope {
        users,
        channels,
        roles,
        everyone: d.bool()?,
    })
}

/// `None` = keep (null), `Some(None)` = clear (`[]`), `Some(Some(x))` = set
/// (`[x]`).
fn write_update<T>(e: &mut Enc, u: &Option<Option<T>>, f: impl FnOnce(&mut Enc, &T)) {
    match u {
        None => {
            e.null();
        }
        Some(None) => {
            e.array(0);
        }
        Some(Some(x)) => {
            e.array(1);
            f(e, x);
        }
    }
}

/// Writes a set of device keys.
fn write_keys(e: &mut Enc, keys: &[PublicKey]) {
    let mut keys = keys.to_vec();
    keys.sort();
    keys.dedup();
    e.list(&keys, |e, k| {
        e.key(k);
    });
}

/// Reads the devices a recovery names.
fn read_devices(d: &mut Dec<'_>) -> Result<Vec<PublicKey>, WireError> {
    let keys = d.list(|d| d.key())?;
    if !keys.windows(2).all(|w| w[0] < w[1]) {
        return Err(WireError::UnsortedSet);
    }
    if keys.is_empty() || keys.len() > MAX_RECOVER_DEVICES {
        return Err(WireError::Shape("recovery out of bounds".into()));
    }
    Ok(keys)
}

fn read_update<T>(
    d: &mut Dec<'_>,
    f: impl FnOnce(&mut Dec<'_>) -> Result<T, WireError>,
) -> Result<Option<Option<T>>, WireError> {
    d.opt(|d| match d.array_any()? {
        0 => Ok(None),
        1 => f(d).map(Some),
        n => Err(WireError::Shape(format!(
            "field update must have 0 or 1 items, got {n}"
        ))),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use pooch_crypto::Hash;

    fn h(n: u8) -> Hash {
        Hash([n; 32])
    }

    fn samples() -> Vec<Body> {
        let caps = AgentCaps {
            channels: ChannelScope::Only(vec![h(9), h(3)]),
            can_post: true,
            can_read_history: false,
            can_dm: false,
            can_read_attachments: true,
            rate_limit_per_min: 30,
        };
        vec![
            Body::CommunityGenesis(CommunityGenesis {
                name: "Pack".into(),
                community_kind: CommunityKind::Standard,
                expires_at: None,
                recovery: PublicKey([5; 32]),
            }),
            Body::IdentityGenesis(IdentityGenesis::Person {
                recovery: PublicKey([5; 32]),
            }),
            Body::IdentityGenesis(IdentityGenesis::Agent { of: h(1) }),
            Body::IdentityGenesis(IdentityGenesis::Server),
            Body::IdentityRecover(IdentityRecover {
                next: PublicKey([6; 32]),
                devices: None,
            }),
            Body::IdentityRecover(IdentityRecover {
                next: PublicKey([6; 32]),
                devices: Some(vec![PublicKey([4; 32])]),
            }),
            Body::DeviceAdd(DeviceChange {
                device: PublicKey([4; 32]),
            }),
            Body::DeviceRemove(DeviceChange {
                device: PublicKey([4; 32]),
            }),
            Body::MemberAdd(MemberAdd { identity: h(2) }),
            Body::RoleSet(RoleSet {
                target: h(2),
                role: Role::Admin,
            }),
            Body::Ban(Ban {
                target: h(2),
                reason: Some("spam".into()),
            }),
            Body::Unban(Unban { target: h(2) }),
            Body::MemberRemove(MemberRemove { target: h(2) }),
            Body::ProtocolLevel(ProtocolLevel { level: 2 }),
            Body::Void(Void {
                entries: vec![h(2), h(1)],
            }),
            Body::ChannelCreate(ChannelCreate {
                name: "general".into(),
                topic: String::new(),
            }),
            Body::ChannelSet(ChannelSet {
                channel: h(5),
                name: None,
                topic: Some("hi".into()),
            }),
            Body::AgentCert(AgentCert {
                agent: h(6),
                provider: "local".into(),
                memory: true,
                requested: caps.clone(),
                ask: Scope {
                    users: vec![h(8), h(7)],
                    roles: vec![Role::Admin, Role::Mod],
                    ..Scope::default()
                },
                command: Scope::default(),
                expires_at: Some(99),
            }),
            Body::AgentCap(AgentCap { agent: h(6), caps }),
            Body::ServerList(ServerList {
                servers: vec![h(3), h(1)],
            }),
            Body::ChannelMembers(ChannelMembers {
                channel: h(5),
                members: Some(vec![h(2), h(1)]),
            }),
            Body::ChannelMembers(ChannelMembers {
                channel: h(5),
                members: None,
            }),
            Body::DmOpen(DmOpen {
                members: vec![h(2), h(1)],
            }),
            Body::ProfileSet(ProfileSet {
                name: "Ana".into(),
                avatar: Some("🦊".into()),
            }),
            Body::ProfileSet(ProfileSet {
                name: String::new(),
                avatar: None,
            }),
            Body::AgentPause(AgentFlag {
                agent: h(6),
                on: true,
            }),
            Body::AgentMute(AgentFlag {
                agent: h(6),
                on: false,
            }),
            Body::ApprovalRequest(ApprovalRequest {
                action_hash: h(13),
                summary: "Delete branch old-ui".into(),
                approvers: vec![h(2), h(1)],
                admin: true,
                expires_at: 1_767_000_000_000,
            }),
            Body::ApprovalResponse(ApprovalResponse {
                request: h(14),
                action_hash: h(13),
                approve: true,
            }),
            Body::KeyPackage(KeyPackageBody {
                key_package: vec![1, 2, 3],
            }),
            Body::MlsCommit(MlsCommit {
                group: h(7),
                epoch: 3,
                prev: Some(h(8)),
                commit: Blob::Inline(vec![4, 5]),
                welcome: None,
            }),
            Body::MlsCommit(MlsCommit {
                group: h(7),
                epoch: 0,
                prev: None,
                commit: Blob::Inline(vec![4]),
                welcome: Some(Blob::Parts(vec![h(11), h(12)])),
            }),
            Body::KeyBlob(KeyBlob { data: vec![9; 3] }),
            Body::MlsOrder(MlsOrder {
                group: h(7),
                epoch: 3,
                commit: h(9),
            }),
            Body::HistoryGrant(HistoryGrant {
                group: h(7),
                device: PublicKey([4; 32]),
                key_package: h(10),
                kem_output: vec![6],
                ciphertext: vec![7, 8],
            }),
            Body::Message(Message {
                text: "hello".into(),
                mentions: vec![h(2)],
                reply_to: None,
                files: Vec::new(),
            }),
            Body::Edit(Edit {
                target: h(1),
                text: "hullo".into(),
            }),
            Body::Delete(Delete { target: h(1) }),
            Body::React(React {
                target: h(1),
                emoji: "🐶".into(),
                on: true,
            }),
            Body::ThreadOpen(ThreadOpen {
                root: h(1),
                title: "plan".into(),
            }),
            Body::TaskSet(TaskSet {
                status: Some(TaskStatus::Blocked),
                assignee: Some(None),
                due: Some(Some(1_767_000_000_000)),
            }),
        ]
    }

    #[test]
    fn every_body_round_trips() {
        for body in samples() {
            let bytes = body.encode();
            let back = Body::decode(body.kind(), &bytes).unwrap();
            // Sets come back sorted, so compare encodings.
            assert_eq!(back.encode(), bytes, "{:?}", body.kind());
        }
    }

    #[test]
    fn sets_are_sorted_on_encode() {
        let body = Body::Message(Message {
            text: String::new(),
            mentions: vec![h(3), h(1), h(3)],
            ..Message::default()
        });
        match Body::decode(Kind::MESSAGE, &body.encode()).unwrap() {
            Body::Message(m) => assert_eq!(m.mentions, vec![h(1), h(3)]),
            other => panic!("wrong body {other:?}"),
        }
    }

    #[test]
    fn wrong_kind_or_shape_is_rejected() {
        let bytes = Body::Delete(Delete { target: h(1) }).encode();
        assert!(Body::decode(Kind::BAN, &bytes).is_err());
        assert_eq!(
            Body::decode(Kind(1001), &bytes),
            Err(WireError::UnknownKind(Kind(1001)))
        );
    }

    /// Spike 17: a person's or a community's first entry can't leave out the
    /// recovery key, and nothing else can have one. What builds from before
    /// that wrote isn't read as something it isn't.
    #[test]
    fn a_first_entry_says_whose_it_is_and_a_person_has_a_recovery_key() {
        let k = [&[0x58, 0x20][..], &[5; 32]].concat();
        let read = |head: &[u8], rest: &[u8]| {
            Body::decode(Kind::IDENTITY_GENESIS, &[head, rest].concat()).ok()
        };
        let person = IdentityGenesis::Person {
            recovery: PublicKey([5; 32]),
        };
        assert_eq!(read(&[0x82, 0], &k), Some(Body::IdentityGenesis(person)));
        for (head, rest) in [
            (&[0x81, 0][..], &[][..]),
            (&[0x82, 0, 0xf6], &[]),
            (&[0x82, 2], &k),
            (&[0x82, 3], &k),
            // From before: nobody's, an agent's, a person's.
            (&[0x81, 0xf6], &[]),
            (&[0x81], &k),
            (&[0x82, 0xf6], &k),
        ] {
            assert_eq!(read(head, rest), None, "{head:?}");
        }
        for old in [3, 4] {
            let mut e = Enc::new();
            e.array(old).str("x").u64(0).null();
            if old == 4 {
                e.null();
            }
            assert!(Body::decode(Kind::COMMUNITY_GENESIS, &e.into_bytes()).is_err());
        }
    }

    /// Spike 17: a recovery names at least one device, and not too much.
    #[test]
    fn a_recovery_out_of_bounds_is_rejected() {
        let ok = |devices: usize| {
            let keys = (1..=devices as u8).map(|n| PublicKey([n; 32]));
            let body = Body::IdentityRecover(IdentityRecover {
                next: PublicKey([0; 32]),
                devices: Some(keys.collect()),
            });
            Body::decode(Kind::IDENTITY_RECOVER, &body.encode()).is_ok()
        };
        assert!(ok(1) && ok(MAX_RECOVER_DEVICES));
        assert!(!ok(0) && !ok(MAX_RECOVER_DEVICES + 1));
    }

    #[test]
    fn a_void_out_of_bounds_is_rejected() {
        let ok = |entries: usize| {
            let entries = (0..entries as u8).map(h).collect();
            Body::decode(Kind::VOID, &Body::Void(Void { entries }).encode()).is_ok()
        };
        assert!(ok(1) && ok(MAX_VOID));
        assert!(!ok(0) && !ok(MAX_VOID + 1));
    }

    #[test]
    fn unsorted_set_is_rejected() {
        // A message body whose mentions are written out of order by hand.
        let mut e = Enc::new();
        e.array(3).str("x").array(2).hash(&h(2)).hash(&h(1)).null();
        assert_eq!(
            Body::decode(Kind::MESSAGE, &e.into_bytes()),
            Err(WireError::UnsortedSet)
        );
    }

    #[test]
    fn server_list_keeps_order_and_refuses_repeats() {
        let body = Body::ServerList(ServerList {
            servers: vec![h(3), h(1)],
        });
        match Body::decode(Kind::SERVER_LIST, &body.encode()).unwrap() {
            Body::ServerList(s) => assert_eq!(s.servers, vec![h(3), h(1)]),
            other => panic!("wrong body {other:?}"),
        }
        let twice = Body::ServerList(ServerList {
            servers: vec![h(3), h(3)],
        });
        assert!(Body::decode(Kind::SERVER_LIST, &twice.encode()).is_err());
    }

    #[test]
    fn caps_intersection() {
        let a = AgentCaps {
            channels: ChannelScope::Only(vec![h(1), h(2)]),
            ..AgentCaps::all()
        };
        let b = AgentCaps {
            channels: ChannelScope::Only(vec![h(2), h(3)]),
            can_dm: false,
            rate_limit_per_min: 5,
            ..AgentCaps::all()
        };
        let c = a.intersect(&b);
        assert_eq!(c.channels, ChannelScope::Only(vec![h(2)]));
        assert!(!c.can_dm);
        assert!(c.can_post);
        assert_eq!(c.rate_limit_per_min, 5);
        assert_eq!(a.intersect(&AgentCaps::all()), a);
    }
}
