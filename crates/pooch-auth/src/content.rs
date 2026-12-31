//! Permission checks for content entries (channel and thread logs).
//!
//! A content entry cites membership heads in `auth_heads`. Validation steps
//! 3 and 4 (§5.3) run against the state at those heads, as resolved by the
//! current view (so a later invalidation of, say, the author's `member_add`
//! also invalidates their messages: rule 4, transitive invalidation):
//!
//! - the signing device was valid in the author's chain at `auth_heads`;
//! - the author was a member (not banned) there;
//! - the channel (or DM) existed there;
//! - for a restricted channel (spike 4), the author is on its reader list
//!   or is a server; for a DM, the author is a participant;
//! - an agent author has a cert from its owner, the owner is a member, and
//!   the effective permission (cert ∩ admin cap, §11.2) allows posting in
//!   that channel (in a DM: `can_dm`).
//!
//! Key-log entries (spike 4) use [`MembershipView::check_key_entry`]: a
//! valid device and, except for a joiner's own `key_package`, membership.
//!
//! ## Messages concurrent with a removal (threat-model Decisions item 10)
//!
//! Content written concurrently with its author's ban or removal, or with its signing
//! device's revocation, is **kept but flagged** so the UI can collapse it
//! ("sent around the time Mallory was removed"). Membership entries never
//! cite content, so "concurrent" needs evidence: the entry is flagged when
//! its `auth_heads` include a membership entry that the removal had not
//! seen. A message whose `auth_heads` lie entirely in the removal's past is
//! indistinguishable from one sent before it, and is accepted as such; see
//! the known gaps in `docs/poc/spike-1.md`.

use std::fmt;

use pooch_crypto::PublicKey;
use pooch_identity::IdOp;
use pooch_wire::body::{AgentCaps, Body, ChannelScope, Role};
use pooch_wire::dag::BitSet;
use pooch_wire::{ChannelId, EntryId, IdentityId};

use crate::MembershipView;
use crate::state::CommunityState;

/// Why a content entry is flagged (kept, shown collapsed).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ContentFlag {
    /// Written concurrently with the author's ban or removal.
    ConcurrentWithRemoval,
    /// Signed concurrently with the device's revocation.
    ConcurrentWithDeviceRevocation,
}

/// Why a content entry is invalid.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ContentReason {
    /// `auth_heads` empty or not all in the membership log.
    MissingAuthHeads,
    /// The device was not valid in the author's chain at `auth_heads`.
    DeviceNotValid,
    /// The author was not a member at `auth_heads`.
    NotAMember,
    /// The channel did not exist at `auth_heads`.
    UnknownChannel,
    /// An agent identity without a cert from its owner.
    AgentNotCertified,
    /// The agent's owner is not a member.
    AgentOwnerNotMember,
    /// The agent's effective permission does not allow this.
    AgentNotPermitted,
    /// The author is not on the restricted channel's list or in the DM.
    NoAccess,
    /// The author is an agent its owner paused (spike 7).
    AgentPaused,
    /// The author is an agent an admin muted (spike 7).
    AgentMuted,
}

impl fmt::Display for ContentReason {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{self:?}")
    }
}

/// The outcome of a content permission check.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ContentVerdict {
    /// Valid.
    Valid,
    /// Valid but concurrent with a removal; shown collapsed.
    Flagged(ContentFlag),
    /// Invalid.
    Invalid(ContentReason),
}

impl ContentVerdict {
    /// Valid or flagged: the entry takes effect.
    pub fn is_accepted(&self) -> bool {
        !matches!(self, ContentVerdict::Invalid(_))
    }
}

/// The check result plus what the caller needs for finer rules (deleting
/// someone else's message needs mod+).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ContentCheck {
    /// The verdict.
    pub verdict: ContentVerdict,
    /// The author's role at `auth_heads`.
    pub role: Option<Role>,
    /// True if the author is an agent identity.
    pub is_agent: bool,
}

/// What an admin cap allows when none has been set: post in every channel,
/// nothing else. Admins widen or narrow it with `agent_cap`.
pub fn default_agent_cap() -> AgentCaps {
    AgentCaps {
        channels: ChannelScope::All,
        can_post: true,
        can_read_history: false,
        can_dm: false,
        can_read_attachments: false,
        rate_limit_per_min: 10,
    }
}

/// The effective permission of an agent in `state`: its cert's requested
/// caps intersected with the admin cap (or [`default_agent_cap`]). `None` if
/// the agent has no cert.
pub fn effective_agent_caps(state: &CommunityState, agent: &IdentityId) -> Option<AgentCaps> {
    let info = state.agents.get(agent)?;
    let cap = state
        .agent_caps
        .get(agent)
        .cloned()
        .unwrap_or_else(default_agent_cap);
    Some(info.cert.requested.intersect(&cap))
}

impl MembershipView {
    /// [`MembershipView::check_content`], worked out.
    pub(crate) fn check_content_now(
        &self,
        author: &IdentityId,
        device: &PublicKey,
        auth_heads: &[EntryId],
        channel: &ChannelId,
    ) -> ContentCheck {
        let graph = self.graph();
        let is_agent = self.identities().agent_of(graph, author).is_some();
        let result = |verdict, role| ContentCheck {
            verdict,
            role,
            is_agent,
        };
        if auth_heads.is_empty() || !auth_heads.iter().all(|h| graph.contains(h)) {
            return result(
                ContentVerdict::Invalid(ContentReason::MissingAuthHeads),
                None,
            );
        }
        let set = graph.closure_of_ids(auth_heads);
        let state = self.state_in(&set);
        let role = state.role(author);

        if !self
            .identities()
            .device_valid_in(graph, author, device, &set)
        {
            return result(ContentVerdict::Invalid(ContentReason::DeviceNotValid), role);
        }
        if role.is_none() {
            return result(ContentVerdict::Invalid(ContentReason::NotAMember), role);
        }
        let Some(readers) = state.readers(channel) else {
            return result(ContentVerdict::Invalid(ContentReason::UnknownChannel), role);
        };
        if !state.may_access(author, channel) {
            return result(ContentVerdict::Invalid(ContentReason::NoAccess), role);
        }
        let dm = matches!(readers, crate::Readers::Dm(_));
        if is_agent && let Err(reason) = agent_may_post(self, &state, author, channel, dm) {
            return result(ContentVerdict::Invalid(reason), role);
        }
        if is_agent && let Some(reason) = self.agent_stopped(author, &state, &set) {
            return result(ContentVerdict::Invalid(reason), role);
        }

        // Decision 10: keep, but flag, content concurrent with a removal.
        let concurrent = |n: usize| {
            let seen = graph.closure(&[n]);
            !set.contains(n) && !set.is_subset(&seen)
        };
        if self
            .identities()
            .revocations(graph, author, device)
            .into_iter()
            .any(concurrent)
        {
            return result(
                ContentVerdict::Flagged(ContentFlag::ConcurrentWithDeviceRevocation),
                role,
            );
        }
        if self
            .effective_removals_of(author)
            .into_iter()
            .any(concurrent)
        {
            return result(
                ContentVerdict::Flagged(ContentFlag::ConcurrentWithRemoval),
                role,
            );
        }
        result(ContentVerdict::Valid, role)
    }

    /// Spike 7: is `agent` paused or muted for an entry citing `set`?
    /// Stopped at `set` itself, or by a pause or mute the entry is
    /// concurrent with (one it hadn't seen, while citing something the
    /// stop hadn't seen): had the agent seen the stop, it would have been
    /// stopped. Unlike a ban (decision 10, flagged), a stop rejects: it is
    /// the "stop it now" switch. An entry whose `auth_heads` lie wholly in
    /// the stop's past still passes; see the gaps in `docs/poc/spike-7.md`.
    fn agent_stopped(
        &self,
        agent: &IdentityId,
        state: &CommunityState,
        set: &BitSet,
    ) -> Option<ContentReason> {
        let words = |s: &CommunityState| {
            if s.muted.contains(agent) {
                Some(ContentReason::AgentMuted)
            } else if s.paused.contains(agent) {
                Some(ContentReason::AgentPaused)
            } else {
                None
            }
        };
        if let Some(r) = words(state) {
            return Some(r);
        }
        let graph = self.graph();
        for n in self.effective_stops_of(agent) {
            let seen = graph.closure(&[n]);
            if set.contains(n) || set.is_subset(&seen) {
                continue;
            }
            let mut joined = set.clone();
            joined.union_with(&seen);
            if let Some(r) = words(&self.state_in(&joined)) {
                return Some(r);
            }
        }
        None
    }

    /// The membership closure of `auth_heads`, for callers that need it.
    pub fn closure(&self, auth_heads: &[EntryId]) -> BitSet {
        self.graph().closure_of_ids(auth_heads)
    }

    /// Spike 8: the **cut-offs** of a content entry by `author`, signed by
    /// `device`, whose `auth_heads` close over `set`: effective membership
    /// entries outside `set` that change whether the author may post
    /// (node indices, ascending).
    ///
    /// - a revocation (or re-add) of `device` in the author's chain, or a
    ///   recovery of it (spike 17);
    /// - a ban, removal (spike 10) or unban of the author, or a
    ///   `member_add` of them;
    /// - for an agent: a pause or mute of it (on or off), and a ban,
    ///   removal, unban or `member_add` of its owner.
    ///
    /// An entry with no cut-offs needs no anchor: the existing rules
    /// decide it. `pooch-log` anchors the others (see `docs/poc/spike-8.md`).
    pub fn cut_offs(&self, author: &IdentityId, device: &PublicKey, set: &BitSet) -> Vec<usize> {
        let graph = self.graph();
        let ids = self.identities();
        let owner = ids.agent_of(graph, author);
        let about = |who: &IdentityId| who == author || Some(*who) == owner;
        let mut out = self.effective_matching(|b| match b {
            Body::Ban(b) => about(&b.target),
            Body::Unban(b) => about(&b.target),
            Body::MemberRemove(b) => about(&b.target),
            Body::MemberAdd(b) => about(&b.identity),
            Body::AgentPause(b) | Body::AgentMute(b) => &b.agent == author,
            _ => false,
        });
        out.extend((0..graph.len()).filter(|&n| {
            ids.is_effective(n)
                && match ids.op(n) {
                    Some(
                        IdOp::Remove {
                            identity,
                            device: d,
                            ..
                        }
                        | IdOp::Add {
                            identity,
                            device: d,
                            ..
                        },
                    ) => identity == author && d == device,
                    Some(IdOp::Recover {
                        identity, devices, ..
                    }) => identity == author && devices.is_some(),
                    _ => false,
                }
        }));
        out.retain(|&n| !set.contains(n));
        out.sort_unstable();
        out.dedup();
        out
    }

    /// Spike 8: whether `author`'s `device` may post given the membership
    /// entries in `set` (a causal closure): `None` if so, otherwise the
    /// reason. Covers what cut-offs change: the device is valid, the
    /// author is a member, and an agent's owner is a member and the agent
    /// is neither muted nor paused.
    pub fn standing_in(
        &self,
        author: &IdentityId,
        device: &PublicKey,
        set: &BitSet,
    ) -> Option<ContentReason> {
        let graph = self.graph();
        if !self
            .identities()
            .device_valid_in(graph, author, device, set)
        {
            return Some(ContentReason::DeviceNotValid);
        }
        let state = self.state_in(set);
        if state.role(author).is_none() {
            return Some(ContentReason::NotAMember);
        }
        if let Some(owner) = self.identities().agent_of(self.graph(), author) {
            if !state.is_member(&owner) {
                return Some(ContentReason::AgentOwnerNotMember);
            }
            if state.muted.contains(author) {
                return Some(ContentReason::AgentMuted);
            }
            if state.paused.contains(author) {
                return Some(ContentReason::AgentPaused);
            }
        }
        None
    }

    /// Checks a key-log entry (spike 4): `auth_heads` present, the device
    /// valid in the author's chain there, and the author a member there.
    /// With `joining`, membership is not required: a joiner signs its own
    /// `key_package` before the server's `member_add` for it exists.
    pub fn check_key_entry(
        &self,
        author: &IdentityId,
        device: &PublicKey,
        auth_heads: &[EntryId],
        joining: bool,
    ) -> ContentVerdict {
        let graph = self.graph();
        if auth_heads.is_empty() || !auth_heads.iter().all(|h| graph.contains(h)) {
            return ContentVerdict::Invalid(ContentReason::MissingAuthHeads);
        }
        let set = graph.closure_of_ids(auth_heads);
        if !self
            .identities()
            .device_valid_in(graph, author, device, &set)
        {
            return ContentVerdict::Invalid(ContentReason::DeviceNotValid);
        }
        if !joining && !self.state_in(&set).is_member(author) {
            return ContentVerdict::Invalid(ContentReason::NotAMember);
        }
        ContentVerdict::Valid
    }
}

/// What an agent may do in `log` under `state`: read it, and whether its
/// history from before it joined (spike 4: who gets which keys).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AgentAccess {
    /// May hold the log's current keys.
    pub read: bool,
    /// May receive keys from before it joined.
    pub history: bool,
}

/// An agent's read access to a channel or DM: its owner is a member, its
/// cert is from that owner, and its effective caps cover the log (in a DM:
/// `can_dm`; in a restricted channel it must also be listed). `None` if
/// `agent` is not an agent identity; an agent without a cert in force gets
/// no access.
pub fn agent_access(
    view: &MembershipView,
    state: &CommunityState,
    agent: &IdentityId,
    log: &ChannelId,
) -> Option<AgentAccess> {
    let declared_owner = view.identities().agent_of(view.graph(), agent)?;
    let none = AgentAccess {
        read: false,
        history: false,
    };
    let Some(info) = state.agents.get(agent) else {
        return Some(none);
    };
    if info.owner != declared_owner || !state.is_member(&info.owner) || !state.is_member(agent) {
        return Some(none);
    }
    let Some(caps) = effective_agent_caps(state, agent) else {
        return Some(none);
    };
    let read = match state.readers(log) {
        None => false,
        Some(crate::Readers::Open) => caps.channels.contains(log),
        Some(crate::Readers::Restricted(list)) => {
            list.contains(agent) && caps.channels.contains(log)
        }
        Some(crate::Readers::Dm(list)) => list.contains(agent) && caps.can_dm,
    };
    Some(AgentAccess {
        read,
        history: read && caps.can_read_history,
    })
}

fn agent_may_post(
    view: &MembershipView,
    state: &CommunityState,
    agent: &IdentityId,
    channel: &ChannelId,
    dm: bool,
) -> Result<(), ContentReason> {
    let declared_owner = view.identities().agent_of(view.graph(), agent);
    let info = state
        .agents
        .get(agent)
        .ok_or(ContentReason::AgentNotCertified)?;
    if Some(info.owner) != declared_owner {
        return Err(ContentReason::AgentNotCertified);
    }
    if !state.is_member(&info.owner) {
        return Err(ContentReason::AgentOwnerNotMember);
    }
    let caps = effective_agent_caps(state, agent).ok_or(ContentReason::AgentNotCertified)?;
    let scope_ok = if dm {
        caps.can_dm
    } else {
        caps.channels.contains(channel)
    };
    if caps.can_post && scope_ok {
        Ok(())
    } else {
        Err(ContentReason::AgentNotPermitted)
    }
}
