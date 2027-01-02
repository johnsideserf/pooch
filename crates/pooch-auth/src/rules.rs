//! Per-kind permission rules for membership-log entries.
//!
//! A rule looks only at the entry and at the community state in the entry's
//! causal past (its "own heads", §5.4 rule 1). It either rejects the entry
//! with a [`Reason`] or returns [`Facts`]: the author's rank there, whether
//! the entry is an authority action, what it removes, and its effect.
//!
//! ## Permission table (spike 1)
//!
//! | kind             | who may                                   | target rules                                   |
//! |------------------|-------------------------------------------|------------------------------------------------|
//! | `member_add`     | mod+, or a server on the list             | identity exists, not a member, not banned      |
//! | `role_set`       | admin+, rank ≥ target's and ≥ new role    | member; not owner; agents stay `member`        |
//! | `ban`            | mod+, rank ≥ target's (if they have one)  | identity exists, not banned; not owner or self |
//! | `member_remove`  | mod+, rank ≥ target's                     | member; not owner; not self                    |
//! | `unban`          | mod+                                      | banned (or, owner only, a pending case)        |
//! | `channel_create` | admin+                                    |                                                |
//! | `channel_set`    | admin+                                    | channel exists; sets name and/or topic         |
//! | `agent_cert`     | any member                                | identity's genesis says `agent_of` = author    |
//! | `agent_cap`      | admin+                                    | identity is an agent                           |
//! | `server_list`    | the owner                                 | every listed identity is a plain member        |
//! | `channel_members`| admin+                                    | channel exists; listed identities exist        |
//! | `dm_open`        | any member                                | ≥ 2 members, author among them, all members    |
//!
//! | `profile_set`    | any member but an agent                   | the author's own; name and avatar well formed  |
//! | `agent_pause`    | the agent's owner (per its genesis)       | identity is an agent                           |
//! | `agent_mute`     | admin+                                    | identity is an agent                           |
//! | `protocol_level` | the community's owner                     | higher than the level so far                   |
//! | `void`           | the community's owner                     | bans, removals and demotions before it         |
//!
//! `server_list`, `channel_members` and `dm_open` are spike 4 kinds;
//! `profile_set`, `agent_pause` and `agent_mute` are spike 7 kinds.
//! `profile_set` and `agent_pause` are not authority actions (like
//! `agent_cert`, they are about the author's own things); `agent_mute` is.
//! While an agent is paused or muted it can sign no membership entry.
//! `server_list` and `channel_members` are last-writer-wins registers (one
//! for the list, one per channel); `dm_open` creates a DM log with fixed
//! participants and, like `agent_cert`, is not an authority action.
//!
//! A `ban` may name someone who is out already (spike 10): removed, or
//! never let in. They have no rank then, so any mod may. It keeps them out:
//! no `member_add` counts until an `unban`, and one written at the same
//! time loses to the ban.
//!
//! While a member has a ban or removal **pending owner review**, only the
//! owner may ban, remove, unban or set the role of that member.
//!
//! **Servers.** A server is an ordinary member whom the owner put on the
//! server list. For that it may let people in, and nothing else here. What
//! says whether it is in, or as what (`member_add`, `member_remove`, `ban`,
//! `unban`, `role_set`), counts only from the owner, whatever date or place
//! in the log it has, unless the list came after it and has seen it. And it
//! never has a rank. That is settled before any permission is looked at
//! ([`crate::resolver`]), so nobody can wait for it or tie it into a knot.
//! The owner can always put out a server that somebody has taken over.
//!
//! Every kind except `agent_cert` is an **authority** entry, subject to
//! strong removal. Every membership entry, `agent_cert` included, is subject
//! to device-level strong removal (signed by a device that was revoked
//! concurrently).

use std::fmt;

use pooch_crypto::PublicKey;
use pooch_wire::body::{AgentCaps, AgentCert, Ban, Body, MemberRemove, Role};
use pooch_wire::{ChannelId, EntryId, IdentityId};

use crate::state::Standing;

/// A member register value (the state one write sets for its target).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MemberValue {
    /// A member with this role.
    Member(Role),
    /// Banned.
    Banned,
    /// Not a member (after a `member_remove` or an unban).
    NotMember,
    /// A contested ban: the target stays a plain member and the ban waits
    /// for the owner.
    PendingBan,
    /// A contested `member_remove` (spike 10): the same, for a removal.
    PendingRemove,
}

impl MemberValue {
    /// How restrictive the value is; higher is more restrictive. Used to pick
    /// a winner between concurrent writes at equal rank: when in doubt, less
    /// privilege.
    pub fn restrictiveness(self) -> u8 {
        match self {
            MemberValue::Banned => 7,
            MemberValue::NotMember => 6,
            MemberValue::PendingBan => 5,
            MemberValue::PendingRemove => 4,
            MemberValue::Member(Role::Member) => 3,
            MemberValue::Member(Role::Mod) => 2,
            MemberValue::Member(Role::Admin) => 1,
            MemberValue::Member(Role::Owner) => 0,
        }
    }
}

/// Which register an entry writes, for rank-first conflicts.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum TargetKey {
    /// A member's status and role.
    Member(IdentityId),
    /// An agent's admin cap.
    AgentCap(IdentityId),
}

/// What an effective entry changes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Effect {
    /// Writes a member register.
    Member {
        /// Whose register.
        target: IdentityId,
        /// The value written.
        value: MemberValue,
    },
    /// Creates a channel with this ID (the entry's own ID).
    ChannelCreate {
        /// Channel ID.
        channel: ChannelId,
        /// Initial name.
        name: String,
        /// Initial topic.
        topic: String,
    },
    /// Changes channel settings (last-writer-wins per field).
    ChannelSet {
        /// Channel ID.
        channel: ChannelId,
        /// New name.
        name: Option<String>,
        /// New topic.
        topic: Option<String>,
    },
    /// Certifies an agent (last-writer-wins per agent).
    AgentCert {
        /// The agent.
        agent: IdentityId,
        /// The owner (the cert's author).
        owner: IdentityId,
        /// The cert (boxed: it is much larger than the other effects).
        cert: Box<AgentCert>,
    },
    /// Sets an agent cap (concurrent caps intersect).
    AgentCap {
        /// The agent.
        agent: IdentityId,
        /// The cap.
        caps: AgentCaps,
    },
    /// Replaces the server list (last-writer-wins).
    ServerList {
        /// Servers, primary first.
        servers: Vec<IdentityId>,
    },
    /// Restricts a channel or opens it (last-writer-wins per channel).
    ChannelMembers {
        /// Channel ID.
        channel: ChannelId,
        /// `None` = open; otherwise the readers.
        members: Option<Vec<IdentityId>>,
    },
    /// Opens a DM with this ID (the entry's own ID).
    DmOpen {
        /// DM log ID.
        dm: ChannelId,
        /// Participants.
        members: Vec<IdentityId>,
    },
    /// Raises the community's level (the highest one counts).
    Level {
        /// To what.
        level: u32,
    },
    /// Declares entries void. What that does is settled before any
    /// permission is looked at.
    Void,
    /// Sets the author's display name and avatar (last-writer-wins per
    /// identity).
    Profile {
        /// Whose (the author).
        who: IdentityId,
        /// The name (empty: back to the key-derived name).
        name: String,
        /// The avatar.
        avatar: Option<String>,
    },
    /// Pauses (owner) or mutes (admin) an agent, or lifts it.
    AgentFlag {
        /// The agent.
        agent: IdentityId,
        /// Mute (admin) rather than pause (owner).
        mute: bool,
        /// On or off.
        on: bool,
    },
}

/// What the resolver knows about an entry that passed its past checks.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Facts {
    /// Author identity.
    pub author: IdentityId,
    /// Signing device.
    pub device: PublicKey,
    /// Author's rank in the entry's causal past (never a claim in the entry).
    pub rank: Role,
    /// Authority entry: subject to strong removal of its author.
    pub authority: bool,
    /// The register written, for rank-first conflicts.
    pub target: Option<TargetKey>,
    /// The member this entry removes or demotes, if any.
    pub removal_of: Option<IdentityId>,
    /// A ban of someone who wasn't a member where it was written (spike
    /// 10). If it ends up held for the owner, that must not let them in.
    pub was_out: bool,
    /// A `member_add` by a server on the list, which has no rank for it. It
    /// weighs as much as an admin's against other entries: a ban or a removal
    /// beats it whoever signed that, but a moderator who dates a ban back to
    /// before somebody was let in puts out nobody above them. And if another
    /// entry from the same time gives the person a role, they have that.
    pub let_in: bool,
    /// Any `member_add`: somebody comes in. Lifting a ban doesn't put them
    /// out again if whoever lifted it hadn't seen that.
    pub enters: bool,
    /// The effect.
    pub effect: Effect,
}

/// Why a membership entry is invalid.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Reason {
    /// Body missing, undecodable, or of a kind that does not belong here.
    BadBody,
    /// The signing device was not valid in the author's identity at the
    /// entry's parents.
    DeviceNotValid,
    /// Signed by a device whose revocation is concurrent with the entry.
    DeviceRevokedConcurrently,
    /// Signed by an earlier device of somebody who used their recovery code
    /// since, and not known when they did (spike 17).
    Overruled,
    /// The author is not a member (or is banned) at the entry's parents.
    AuthorNotMember,
    /// The author's rank is too low.
    InsufficientRank,
    /// The target identity does not exist in the entry's past.
    UnknownIdentity,
    /// The target is not a member.
    TargetNotMember,
    /// The target is already a member.
    AlreadyMember,
    /// The target is banned (already).
    TargetBanned,
    /// The target is not banned and has no pending ban.
    NotBanned,
    /// The owner cannot be banned or have their role changed.
    OwnerImmune,
    /// Nobody can set the owner role in spike 1.
    CannotGrantOwner,
    /// It is about somebody whom the owner put on the server list: whether
    /// they are in, and as what, is the owner's to say and nobody else's.
    OnlyTheOwner,
    /// A server has no rank: nobody gives one to somebody on the server list,
    /// and nobody with one is put there.
    ServerRank,
    /// An actor cannot ban themselves.
    SelfTarget,
    /// The target has a ban pending owner review; only the owner may act.
    PendingOwnerReview,
    /// Agents can only hold the member role.
    AgentRole,
    /// The channel does not exist.
    UnknownChannel,
    /// The identity is not an agent.
    NotAnAgent,
    /// The cert's author is not the agent's owner (per the agent's genesis).
    NotAgentOwner,
    /// A DM must list at least two members, the author among them.
    BadDmMembers,
    /// A display name or avatar that breaks the name rules (see
    /// [`crate::names`]).
    BadName(crate::names::NameError),
    /// Agents take their name from their owner's cert, not `profile_set`.
    AgentProfile,
    /// The author is an agent that is paused or muted.
    AgentStopped,
    /// A channel topic that breaks the topic rules
    /// ([`crate::names::check_topic`]).
    BadTopic(crate::names::TopicError),
    /// The community has that level already, or a higher one.
    LevelNotHigher,
    /// The owner declared it void, with this entry (the one with the lowest
    /// ID, if several did).
    DeclaredVoid(EntryId),
    /// A `void` that lists this, which isn't a ban, a removal or a demotion
    /// before it.
    NotVoidable(EntryId),
    /// Strong removal: the author was removed or demoted concurrently.
    ConcurrentRemoval(EntryId),
    /// Rank first: a concurrent conflicting action by a higher rank wins.
    Outranked(EntryId),
    /// Part of an authority cycle that is not a plain mutual removal.
    AuthorityCycle,
}

impl fmt::Display for Reason {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Reason::ConcurrentRemoval(by) => write!(f, "author removed concurrently by {by:?}"),
            Reason::Outranked(by) => write!(f, "outranked by concurrent {by:?}"),
            other => write!(f, "{other:?}"),
        }
    }
}

/// Everything a rule needs besides the community state.
pub(crate) struct RuleInput<'a> {
    pub id: EntryId,
    pub author: IdentityId,
    pub device: PublicKey,
    pub body: &'a Body,
    /// The community where the entry was written.
    pub state: &'a dyn Standing,
    /// Does this identity have an effective genesis in `past`?
    pub identity_exists: &'a dyn Fn(&IdentityId) -> bool,
    /// The `agent_of` owner named in an identity's genesis.
    pub agent_of: &'a dyn Fn(&IdentityId) -> Option<IdentityId>,
}

/// Applies the permission table. Device validity is checked by the caller.
/// Whatever this reads from the state has to be in
/// [`crate::resolver::Resolution::waits_for_past`].
pub(crate) fn check(input: &RuleInput<'_>) -> Result<Facts, Reason> {
    let st = input.state;
    let rank = st.role(&input.author).ok_or(Reason::AuthorNotMember)?;
    let facts = |authority, target, removal_of, effect| Facts {
        author: input.author,
        device: input.device,
        rank,
        authority,
        target,
        removal_of,
        was_out: false,
        let_in: false,
        enters: false,
        effect,
    };
    let need = |min: Role| {
        if rank >= min {
            Ok(())
        } else {
            Err(Reason::InsufficientRank)
        }
    };
    // Only the owner may touch a member whose ban awaits owner review.
    let review_gate = |t: &IdentityId| {
        if st.has_pending(t) && rank != Role::Owner {
            Err(Reason::PendingOwnerReview)
        } else {
            Ok(())
        }
    };
    // An agent that is paused or muted can sign nothing in the membership
    // log (its key-log entries are checked elsewhere).
    if st.is_stopped(&input.author) {
        return Err(Reason::AgentStopped);
    }

    match input.body {
        Body::MemberAdd(b) => {
            // A server on the list lets people in, without any rank.
            let server = rank < Role::Mod && st.is_server(&input.author);
            if !server {
                need(Role::Mod)?;
            }
            let t = b.identity;
            if !(input.identity_exists)(&t) {
                return Err(Reason::UnknownIdentity);
            }
            if st.is_banned(&t) {
                return Err(Reason::TargetBanned);
            }
            if st.role(&t).is_some() {
                return Err(Reason::AlreadyMember);
            }
            let add = facts(
                true,
                Some(TargetKey::Member(t)),
                None,
                Effect::Member {
                    target: t,
                    value: MemberValue::Member(Role::Member),
                },
            );
            Ok(Facts {
                rank: if server { Role::Admin } else { rank },
                let_in: server,
                enters: true,
                ..add
            })
        }
        Body::RoleSet(b) => {
            need(Role::Admin)?;
            let t = b.target;
            if t == st.owner() {
                return Err(Reason::OwnerImmune);
            }
            if b.role == Role::Owner {
                return Err(Reason::CannotGrantOwner);
            }
            let current = st.role(&t).ok_or(Reason::TargetNotMember)?;
            if rank < current || rank < b.role {
                return Err(Reason::InsufficientRank);
            }
            review_gate(&t)?;
            if b.role != Role::Member && (input.agent_of)(&t).is_some() {
                return Err(Reason::AgentRole);
            }
            let removal = (b.role < current).then_some(t);
            Ok(facts(
                true,
                Some(TargetKey::Member(t)),
                removal,
                Effect::Member {
                    target: t,
                    value: MemberValue::Member(b.role),
                },
            ))
        }
        Body::Ban(Ban { target, .. }) | Body::MemberRemove(MemberRemove { target }) => {
            need(Role::Mod)?;
            let t = *target;
            if t == st.owner() {
                return Err(Reason::OwnerImmune);
            }
            if t == input.author {
                return Err(Reason::SelfTarget);
            }
            let ban = matches!(input.body, Body::Ban(_));
            let current = st.role(&t);
            match current {
                Some(r) if rank < r => return Err(Reason::InsufficientRank),
                Some(_) => {}
                // Out already. There is nothing to remove, but a ban still
                // means something: it keeps them out.
                None if !ban => return Err(Reason::TargetNotMember),
                None if st.is_banned(&t) => return Err(Reason::TargetBanned),
                None if !(input.identity_exists)(&t) => return Err(Reason::UnknownIdentity),
                None => {}
            }
            review_gate(&t)?;
            let value = if ban {
                MemberValue::Banned
            } else {
                MemberValue::NotMember
            };
            Ok(Facts {
                was_out: current.is_none(),
                ..facts(
                    true,
                    Some(TargetKey::Member(t)),
                    Some(t),
                    Effect::Member { target: t, value },
                )
            })
        }
        Body::Unban(b) => {
            need(Role::Mod)?;
            let t = b.target;
            if t == st.owner() {
                return Err(Reason::OwnerImmune);
            }
            let value = if st.is_banned(&t) {
                MemberValue::NotMember
            } else if st.has_pending(&t) {
                review_gate(&t)?;
                // Dismissing a pending ban (or, spike 10, a pending
                // removal) keeps the member, as a member. If they were out
                // when it was signed, they stay out.
                match st.role(&t) {
                    Some(_) => MemberValue::Member(Role::Member),
                    None => MemberValue::NotMember,
                }
            } else {
                return Err(Reason::NotBanned);
            };
            Ok(facts(
                true,
                Some(TargetKey::Member(t)),
                None,
                Effect::Member { target: t, value },
            ))
        }
        Body::ProtocolLevel(b) => {
            // Everybody whose app is older has to stop, so nobody else may.
            need(Role::Owner)?;
            if b.level <= st.level() {
                return Err(Reason::LevelNotHigher);
            }
            Ok(facts(false, None, None, Effect::Level { level: b.level }))
        }
        Body::Void(_) => {
            // What it lists was looked at before.
            need(Role::Owner)?;
            Ok(facts(false, None, None, Effect::Void))
        }
        Body::ChannelCreate(b) => {
            need(Role::Admin)?;
            Ok(facts(
                true,
                None,
                None,
                Effect::ChannelCreate {
                    channel: input.id,
                    name: b.name.clone(),
                    topic: b.topic.clone(),
                },
            ))
        }
        Body::ChannelSet(b) => {
            need(Role::Admin)?;
            if !st.has_channel(&b.channel) {
                return Err(Reason::UnknownChannel);
            }
            if b.name.is_none() && b.topic.is_none() {
                return Err(Reason::BadBody);
            }
            if let Some(t) = &b.topic {
                crate::names::check_topic(t).map_err(Reason::BadTopic)?;
            }
            Ok(facts(
                true,
                None,
                None,
                Effect::ChannelSet {
                    channel: b.channel,
                    name: b.name.clone(),
                    topic: b.topic.clone(),
                },
            ))
        }
        Body::AgentCert(b) => {
            if !(input.identity_exists)(&b.agent) {
                return Err(Reason::UnknownIdentity);
            }
            if (input.agent_of)(&b.agent) != Some(input.author) {
                return Err(Reason::NotAgentOwner);
            }
            Ok(facts(
                false,
                None,
                None,
                Effect::AgentCert {
                    agent: b.agent,
                    owner: input.author,
                    cert: Box::new(b.clone()),
                },
            ))
        }
        Body::AgentCap(b) => {
            need(Role::Admin)?;
            if !(input.identity_exists)(&b.agent) {
                return Err(Reason::UnknownIdentity);
            }
            if (input.agent_of)(&b.agent).is_none() {
                return Err(Reason::NotAnAgent);
            }
            Ok(facts(
                true,
                Some(TargetKey::AgentCap(b.agent)),
                None,
                Effect::AgentCap {
                    agent: b.agent,
                    caps: b.caps.clone(),
                },
            ))
        }
        Body::ServerList(b) => {
            // The first server decides what the community saw first, and an
            // admin could put themselves there.
            need(Role::Owner)?;
            if b.servers.is_empty() {
                return Err(Reason::BadBody);
            }
            for s in &b.servers {
                match st.role(s) {
                    None => return Err(Reason::TargetNotMember),
                    Some(Role::Member) => {}
                    Some(_) => return Err(Reason::ServerRank),
                }
            }
            Ok(facts(
                true,
                None,
                None,
                Effect::ServerList {
                    servers: b.servers.clone(),
                },
            ))
        }
        Body::ChannelMembers(b) => {
            need(Role::Admin)?;
            if !st.has_channel(&b.channel) {
                return Err(Reason::UnknownChannel);
            }
            if let Some(list) = &b.members
                && list.iter().any(|m| !(input.identity_exists)(m))
            {
                return Err(Reason::UnknownIdentity);
            }
            Ok(facts(
                true,
                None,
                None,
                Effect::ChannelMembers {
                    channel: b.channel,
                    members: b.members.clone(),
                },
            ))
        }
        Body::DmOpen(b) => {
            if b.members.len() < 2 || !b.members.contains(&input.author) {
                return Err(Reason::BadDmMembers);
            }
            if b.members.iter().any(|m| st.role(m).is_none()) {
                return Err(Reason::TargetNotMember);
            }
            Ok(facts(
                false,
                None,
                None,
                Effect::DmOpen {
                    dm: input.id,
                    members: b.members.clone(),
                },
            ))
        }
        Body::ProfileSet(b) => {
            if (input.agent_of)(&input.author).is_some() {
                return Err(Reason::AgentProfile);
            }
            crate::names::check_stored_name(&b.name).map_err(Reason::BadName)?;
            if let Some(a) = &b.avatar {
                crate::names::check_avatar(a).map_err(Reason::BadName)?;
            }
            Ok(facts(
                false,
                None,
                None,
                Effect::Profile {
                    who: input.author,
                    name: b.name.clone(),
                    avatar: b.avatar.clone(),
                },
            ))
        }
        Body::AgentPause(b) => {
            if !(input.identity_exists)(&b.agent) {
                return Err(Reason::UnknownIdentity);
            }
            match (input.agent_of)(&b.agent) {
                None => return Err(Reason::NotAnAgent),
                Some(o) if o != input.author => return Err(Reason::NotAgentOwner),
                Some(_) => {}
            }
            Ok(facts(
                false,
                None,
                None,
                Effect::AgentFlag {
                    agent: b.agent,
                    mute: false,
                    on: b.on,
                },
            ))
        }
        Body::AgentMute(b) => {
            need(Role::Admin)?;
            if !(input.identity_exists)(&b.agent) {
                return Err(Reason::UnknownIdentity);
            }
            if (input.agent_of)(&b.agent).is_none() {
                return Err(Reason::NotAnAgent);
            }
            Ok(facts(
                true,
                None,
                None,
                Effect::AgentFlag {
                    agent: b.agent,
                    mute: true,
                    on: b.on,
                },
            ))
        }
        _ => Err(Reason::BadBody),
    }
}

/// The register a body writes, read from the body alone (no state). Used to
/// find rank-first conflict candidates before any facts exist.
pub(crate) fn structural_target(body: &Body) -> Option<TargetKey> {
    match body {
        Body::MemberAdd(b) => Some(TargetKey::Member(b.identity)),
        Body::RoleSet(b) => Some(TargetKey::Member(b.target)),
        Body::Ban(b) => Some(TargetKey::Member(b.target)),
        Body::Unban(b) => Some(TargetKey::Member(b.target)),
        Body::MemberRemove(b) => Some(TargetKey::Member(b.target)),
        Body::AgentCap(b) => Some(TargetKey::AgentCap(b.agent)),
        _ => None,
    }
}

/// The member a body might remove or demote (bans, removals and role
/// changes), read from the body alone.
pub(crate) fn structural_removal(body: &Body) -> Option<IdentityId> {
    match body {
        Body::Ban(b) => Some(b.target),
        Body::MemberRemove(b) => Some(b.target),
        Body::RoleSet(b) => Some(b.target),
        _ => None,
    }
}

/// If `body` says whether somebody is in, or as what: who that is, and why it
/// counts for nothing if the owner put them on the server list. `None` if the
/// owner may sign it then.
pub(crate) fn about_a_server(body: &Body, by_owner: bool) -> Option<(IdentityId, Reason)> {
    let Some(TargetKey::Member(who)) = structural_target(body) else {
        return None;
    };
    let ranks = matches!(body, Body::RoleSet(b) if b.role > Role::Member);
    match by_owner {
        false => Some((who, Reason::OnlyTheOwner)),
        true => ranks.then_some((who, Reason::ServerRank)),
    }
}

/// What a `void` can list: a ban, a removal, or a `role_set` to a role that
/// can be lower than what somebody had.
pub(crate) fn can_be_void(body: &Body) -> bool {
    match body {
        Body::Ban(_) | Body::MemberRemove(_) => true,
        Body::RoleSet(b) => matches!(b.role, Role::Member | Role::Mod),
        _ => false,
    }
}

/// True for kinds that are authority entries (everything but `agent_cert`
/// among the permission-checked kinds).
pub(crate) fn is_authority_kind(body: &Body) -> bool {
    matches!(
        body,
        Body::MemberAdd(_)
            | Body::RoleSet(_)
            | Body::Ban(_)
            | Body::Unban(_)
            | Body::MemberRemove(_)
            | Body::ChannelCreate(_)
            | Body::ChannelSet(_)
            | Body::AgentCap(_)
            | Body::ServerList(_)
            | Body::ChannelMembers(_)
            | Body::AgentMute(_)
    )
}
