//! Who may sequence, in priority order (protocol-outline §7.4).
//!
//! Used by MLS Commit ordering in `pooch-group` (spike 4) and by anchoring
//! in `pooch-log` (spike 8), so both follow one list:
//!
//! 1. the servers in `server_list` order (current members only);
//! 2. then the owner and the admins by rank, ties by **seniority**: the
//!    position of the identity's first effective `member_add` in the
//!    membership log's topological order, ties by entry ID. Never a
//!    timestamp.

use std::collections::{BTreeMap, BTreeSet};

use pooch_crypto::PublicKey;
use pooch_identity::IdOp;
use pooch_wire::IdentityId;
use pooch_wire::body::{Body, Role, RoleSet};

use crate::{CommunityState, MembershipView};

impl MembershipView {
    /// Whether `identity` was on the server list at any time, by what
    /// counts here.
    pub fn was_server(&self, identity: &IdentityId) -> bool {
        let listed = |b: &Body| matches!(b, Body::ServerList(l) if l.servers.contains(identity));
        !self.effective_matching(listed).is_empty()
    }

    /// Everybody of whom [`MembershipView::was_server`] is true.
    pub fn ever_servers(&self) -> BTreeSet<IdentityId> {
        let lists = self.effective_matching(|b| matches!(b, Body::ServerList(_)));
        let lists = lists.into_iter().filter_map(|n| self.checked_body(n));
        let of = |b: &Body| match b {
            Body::ServerList(l) => l.servers.clone(),
            _ => Vec::new(),
        };
        lists.flat_map(of).collect()
    }

    /// Whether `identity` could ever say something about the order: it was on
    /// the server list, an admin or the owner at any time, by what counts
    /// here.
    pub fn was_sequencer(&self, identity: &IdentityId) -> bool {
        let raised = |b: &Body| {
            let admin = |r: &RoleSet| r.target == *identity && r.role >= Role::Admin;
            matches!(b, Body::RoleSet(r) if admin(r))
        };
        self.state().role(identity) >= Some(Role::Admin)
            || self.was_server(identity)
            || !self.effective_matching(raised).is_empty()
    }

    /// Every entry that counts and can be a cut-off
    /// ([`MembershipView::cut_offs`]) for something that counted before it,
    /// with who signed it: whatever puts somebody or a device out, stops an
    /// agent, or undoes that. Nothing that somebody wrote counted before
    /// their first `member_add`, or before the device was added, so those
    /// aren't among them.
    pub fn all_cut_offs(&self) -> Vec<(usize, IdentityId)> {
        let (ids, len) = (self.identities(), self.graph().len());
        let mut out: BTreeSet<IdentityId> = BTreeSet::new();
        for n in self.effective_matching(|b| matches!(b, Body::Ban(_) | Body::MemberRemove(_))) {
            match self.checked_body(n) {
                Some(Body::Ban(b)) => out.insert(b.target),
                Some(Body::MemberRemove(b)) => out.insert(b.target),
                _ => false,
            };
        }
        let mut all = self.effective_matching(|b| match b {
            Body::Ban(_)
            | Body::Unban(_)
            | Body::MemberRemove(_)
            | Body::AgentPause(_)
            | Body::AgentMute(_) => true,
            Body::MemberAdd(b) => out.contains(&b.identity),
            _ => false,
        });
        // The same for devices.
        let counts = || (0..len).filter(|&n| ids.is_effective(n));
        let mut gone: BTreeSet<(IdentityId, Option<PublicKey>)> = BTreeSet::new();
        for n in counts() {
            match ids.op(n) {
                Some(IdOp::Remove {
                    identity, device, ..
                }) => gone.insert((*identity, Some(*device))),
                Some(IdOp::Recover {
                    identity,
                    devices: Some(_),
                    ..
                }) => gone.insert((*identity, None)),
                _ => false,
            };
        }
        all.extend(counts().filter(|&n| match ids.op(n) {
            Some(IdOp::Remove { .. }) => true,
            Some(IdOp::Recover { devices, .. }) => devices.is_some(),
            Some(IdOp::Add {
                identity, device, ..
            }) => gone.contains(&(*identity, None)) || gone.contains(&(*identity, Some(*device))),
            _ => false,
        }));
        let by = |n: usize| (n, self.entries()[n].author_identity());
        all.into_iter().map(by).collect()
    }
}

/// Each identity's seniority: the owner is 0, then members in the order of
/// their first effective `member_add` (topological, ties by entry ID).
pub fn seniority(view: &MembershipView) -> BTreeMap<IdentityId, usize> {
    let g = view.graph();
    let mut out = BTreeMap::new();
    out.insert(view.owner(), 0);
    for n in g.topo_order_by(|i| g.id(i)) {
        let e = &view.entries()[n];
        if !view.is_effective(&e.id()) {
            continue;
        }
        if let Ok(Body::MemberAdd(b)) = Body::decode(e.entry().kind, &e.entry().body) {
            let next = out.len();
            out.entry(b.identity).or_insert(next);
        }
    }
    out
}

/// The sequencer priority list (§7.4) under `state`: servers in list
/// order, then the owner and admins by rank, then seniority.
pub fn sequencers(view: &MembershipView, state: &CommunityState) -> Vec<IdentityId> {
    let mut out: Vec<IdentityId> = state
        .servers
        .iter()
        .filter(|id| state.is_member(id))
        .copied()
        .collect();
    let senior = seniority(view);
    let mut admins: Vec<(std::cmp::Reverse<Role>, usize, IdentityId)> = state
        .members
        .keys()
        .filter_map(|id| {
            let r = state.role(id)?;
            (r >= Role::Admin && !out.contains(id)).then(|| {
                (
                    std::cmp::Reverse(r),
                    senior.get(id).copied().unwrap_or(usize::MAX),
                    *id,
                )
            })
        })
        .collect();
    admins.sort();
    out.extend(admins.into_iter().map(|(_, _, id)| id));
    out
}
