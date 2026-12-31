//! Who should be a leaf in each group, and who may sequence, from the
//! membership log alone.
//!
//! **Leaves** (decision 3, protocol-outline §7.1). Every valid device of:
//!
//! - **open channel:** every current member; an agent only if its
//!   effective caps (cert ∩ admin cap, §11.2) cover this channel, so an
//!   agent scoped to some open channels is a leaf of exactly those
//!   (decided 21 Dec 2026);
//! - **restricted channel:** the listed identities and the servers; a
//!   listed agent only if its caps cover the channel;
//! - **DM:** the participants; an agent only with `can_dm`.
//!
//! Banned identities and revoked devices are never leaves.
//!
//! **Sequencers** (§7.4), in priority order: the server list in order,
//! then the owner and admins by rank, ties by **seniority** (the position
//! of the identity's `member_add` in the membership log's topological
//! order with ties by entry ID: never a timestamp). Only current members.

use std::collections::{BTreeMap, BTreeSet};

use pooch_auth::{CommunityState, MembershipView, agent_access};
use pooch_crypto::PublicKey;
use pooch_wire::IdentityId;

use crate::ids::GroupKind;

/// One leaf: an identity's device.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Leaf {
    /// The identity.
    pub identity: IdentityId,
    /// The device key (= the leaf's signature key).
    pub device: PublicKey,
}

/// What a group should look like.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct GroupSpec {
    /// Leaves that should be in the group.
    pub leaves: BTreeSet<Leaf>,
    /// Identities in the group that may receive keys from before they
    /// joined (people always; agents only with `can_read_history`).
    pub history: BTreeSet<IdentityId>,
}

/// Every group's desired leaves under `state`.
pub fn desired(view: &MembershipView, state: &CommunityState) -> BTreeMap<GroupKind, GroupSpec> {
    let set = view.graph().closure_of_ids(&view.heads());
    let devices = |id: &IdentityId| view.identities().devices_in(view.graph(), id, &set);
    let is_agent = |id: &IdentityId| view.identities().agent_of(view.graph(), id).is_some();
    let mut out: BTreeMap<GroupKind, GroupSpec> = BTreeMap::new();
    let mut put = |g: GroupKind, id: &IdentityId, history: bool| {
        let spec = out.entry(g).or_default();
        for d in devices(id) {
            spec.leaves.insert(Leaf {
                identity: *id,
                device: d,
            });
        }
        if history {
            spec.history.insert(*id);
        }
    };

    let members: BTreeSet<IdentityId> = state
        .members
        .keys()
        .filter(|id| state.is_member(id))
        .copied()
        .collect();
    for (channel, info) in &state.channels {
        let g = GroupKind::Channel(*channel);
        let ids: BTreeSet<IdentityId> = match &info.members {
            None => members.clone(),
            Some(list) => {
                let mut ids: BTreeSet<IdentityId> = list.iter().copied().collect();
                ids.extend(state.servers.iter().copied());
                ids
            }
        };
        // `agent_access` checks the agent's cert, its owner and its
        // effective scope for this channel.
        for id in ids.iter().filter(|id| state.is_member(id)) {
            if !is_agent(id) {
                put(g, id, true);
            } else if let Some(a) = agent_access(view, state, id, channel)
                && a.read
            {
                put(g, id, a.history);
            }
        }
    }
    for (dm, list) in &state.dms {
        let g = GroupKind::Dm(*dm);
        for id in list.iter().filter(|id| state.is_member(id)) {
            if !is_agent(id) {
                put(g, id, true);
            } else if let Some(a) = agent_access(view, state, id, dm)
                && a.read
            {
                put(g, id, a.history);
            }
        }
    }
    out
}

// Spike 8: the priority list moved to `pooch-auth`, so anchoring in
// `pooch-log` uses exactly the same one.
pub use pooch_auth::{seniority, sequencers};

/// Priority order for making Commits in a group: sequencers first (in
/// their order), then the group's other identities by seniority.
pub fn committers(
    view: &MembershipView,
    state: &CommunityState,
    spec: &GroupSpec,
) -> Vec<IdentityId> {
    let in_group: BTreeSet<IdentityId> = spec.leaves.iter().map(|l| l.identity).collect();
    let mut out: Vec<IdentityId> = sequencers(view, state)
        .into_iter()
        .filter(|id| in_group.contains(id))
        .collect();
    let senior = seniority(view);
    let mut rest: Vec<(usize, IdentityId)> = in_group
        .iter()
        .filter(|id| !out.contains(id))
        .map(|id| (senior.get(id).copied().unwrap_or(usize::MAX), *id))
        .collect();
    rest.sort();
    out.extend(rest.into_iter().map(|(_, id)| id));
    out
}
