//! Community state at a frontier, folded from effective entries.
//!
//! The state is a set of **registers**, each written by entries:
//!
//! | register             | written by                              | concurrent writes resolve by          |
//! |----------------------|-----------------------------------------|---------------------------------------|
//! | member `T`           | `member_add`, `role_set`, `ban`,        | most restrictive, then lowest ID      |
//! |                      | `unban`, `member_remove` (spike 10)     |                                       |
//! | channel `C` name     | `channel_create`, `channel_set`         | last writer: highest entry ID         |
//! | channel `C` topic    | `channel_create`, `channel_set`         | last writer: highest entry ID         |
//! | agent `A` cert       | `agent_cert`                            | highest entry ID                      |
//! | agent `A` cap        | `agent_cap`                             | intersection of the concurrent caps   |
//! | server list          | `server_list`                           | last writer: highest entry ID         |
//! | channel `C` readers  | `channel_members`                       | last writer: highest entry ID         |
//! | profile of `I`       | `profile_set` by `I`                    | last writer: highest entry ID         |
//! | agent `A` paused     | `agent_pause` by `A`'s owner            | on wins (the safe side)               |
//! | agent `A` muted      | `agent_mute` by an admin                | on wins (the safe side)               |
//! | level                | `protocol_level` by the owner           | the highest one there ever was        |
//!
//! `dm_open` writes no register: each one creates a DM with fixed members.
//!
//! A register's value at a frontier comes from its **causally latest**
//! writes: those that no other write to the same register has in its past.
//! If there is one, it wins. If several are concurrent, the rule in the
//! table picks. Timestamps play no part (DD §5).
//!
//! Rank-first conflicts never reach this table: a lower-rank write that
//! conflicts with a concurrent higher-rank one is already invalid (see
//! [`crate::resolver`]). So the member tiebreak only sees equal ranks, and
//! the pairs rank doesn't decide (a ban against a removal; an add against
//! either): "less privilege wins" is the safe choice for all of them.
//!
//! Because each value depends only on the set of effective entries in the
//! frontier and on the causal order between them, the fold gives the same
//! result whatever order the entries were received in.

use std::collections::{BTreeMap, BTreeSet};

use pooch_wire::body::{AgentCaps, AgentCert, Role};
use pooch_wire::dag::{BitSet, CausalGraph};
use pooch_wire::label::Labelling;
use pooch_wire::{ChannelId, EntryId, IdentityId};

use crate::rules::{Effect, Facts, MemberValue, Reason};

/// A member's status.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MemberStatus {
    /// A member with this role.
    Member(Role),
    /// Banned.
    Banned,
}

/// A ban (or, spike 10, a removal) held for owner review after a mutual
/// removal (§5.4 rule 3).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PendingBan {
    /// The contested `ban` or `member_remove` entry.
    pub ban: EntryId,
    /// Who issued it.
    pub by: IdentityId,
    /// Who it would ban or remove.
    pub target: IdentityId,
    /// True if it is a `member_remove`, not a ban.
    pub remove: bool,
}

/// Channel settings.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ChannelInfo {
    /// Current name.
    pub name: String,
    /// Current topic.
    pub topic: String,
    /// `None` for an open channel; for a restricted one, the identities
    /// that may read and post (spike 4, decision 3).
    pub members: Option<Vec<IdentityId>>,
}

/// Who may read a content log.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Readers {
    /// An open channel: every member (and agents whose caps allow it).
    Open,
    /// A restricted channel: these identities, plus the servers.
    Restricted(Vec<IdentityId>),
    /// A DM: exactly these identities (no server).
    Dm(Vec<IdentityId>),
}

/// A certified agent.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AgentInfo {
    /// The owner who signed the cert.
    pub owner: IdentityId,
    /// The cert in force.
    pub cert: AgentCert,
    /// The entry that holds the cert.
    pub cert_entry: EntryId,
}

/// A member's own display name and avatar (spike 7).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Profile {
    /// The display name (never empty: an empty `profile_set` removes the
    /// profile).
    pub name: String,
    /// The avatar, if set.
    pub avatar: Option<String>,
    /// The `profile_set` entry in force.
    pub entry: EntryId,
}

/// The community's membership and settings at one frontier.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CommunityState {
    /// The owner's identity (the founder, in spike 1).
    pub owner: IdentityId,
    /// Members and banned identities. The owner is always present.
    pub members: BTreeMap<IdentityId, MemberStatus>,
    /// Channels and their settings.
    pub channels: BTreeMap<ChannelId, ChannelInfo>,
    /// Certified agents.
    pub agents: BTreeMap<IdentityId, AgentInfo>,
    /// Admin caps per agent.
    pub agent_caps: BTreeMap<IdentityId, AgentCaps>,
    /// Bans waiting for the owner, sorted by entry ID.
    pub pending: Vec<PendingBan>,
    /// The server list, primary first (empty until a `server_list`).
    pub servers: Vec<IdentityId>,
    /// DMs and their participants.
    pub dms: BTreeMap<ChannelId, Vec<IdentityId>>,
    /// Display names and avatars people set for themselves.
    pub profiles: BTreeMap<IdentityId, Profile>,
    /// Agents their owners paused.
    pub paused: BTreeSet<IdentityId>,
    /// Agents an admin muted.
    pub muted: BTreeSet<IdentityId>,
    /// The community's level ([`pooch_wire::LEVEL`]).
    pub level: u32,
}

impl CommunityState {
    /// Who may read `log` (a channel or DM); `None` if it is neither.
    pub fn readers(&self, log: &ChannelId) -> Option<Readers> {
        if let Some(c) = self.channels.get(log) {
            return Some(match &c.members {
                None => Readers::Open,
                Some(list) => Readers::Restricted(list.clone()),
            });
        }
        self.dms.get(log).map(|m| Readers::Dm(m.clone()))
    }

    /// True if `id` may post in and read `log` as a person (agents also
    /// need their caps). Servers count for restricted channels.
    pub fn may_access(&self, id: &IdentityId, log: &ChannelId) -> bool {
        if !self.is_member(id) {
            return false;
        }
        match self.readers(log) {
            None => false,
            Some(Readers::Open) => true,
            Some(Readers::Restricted(list)) => list.contains(id) || self.servers.contains(id),
            Some(Readers::Dm(list)) => list.contains(id),
        }
    }

    /// The role of a current member; `None` if not a member or banned.
    pub fn role(&self, id: &IdentityId) -> Option<Role> {
        match self.members.get(id) {
            Some(MemberStatus::Member(r)) => Some(*r),
            _ => None,
        }
    }

    /// True if `id` is banned.
    pub fn is_banned(&self, id: &IdentityId) -> bool {
        self.members.get(id) == Some(&MemberStatus::Banned)
    }

    /// True if `id` is a current (not banned) member.
    pub fn is_member(&self, id: &IdentityId) -> bool {
        self.role(id).is_some()
    }

    /// True if a ban against `id` awaits owner review.
    pub fn has_pending(&self, id: &IdentityId) -> bool {
        self.pending.iter().any(|p| &p.target == id)
    }
}

/// Read access to effective entries, during and after resolution.
pub(crate) trait Effective {
    /// For an effective node: its facts, and whether it is contested.
    fn effective(&self, node: usize) -> Option<(&Facts, bool)>;
}

impl Effective for Labelling<Facts, Reason> {
    fn effective(&self, node: usize) -> Option<(&Facts, bool)> {
        use pooch_wire::label::Label;
        match self.label(node)? {
            Label::In => self.facts(node).map(|f| (f, false)),
            Label::Contested => self.facts(node).map(|f| (f, true)),
            Label::Out(_) => None,
        }
    }
}

/// Keeps the causally latest writes of one register. `writes` are in index
/// order, so nothing comes before one that it builds on.
///
/// From the last one backwards, noting what those that are kept have seen:
/// this runs for every entry of the log, and comparing every write with
/// every other let one person who renamed themselves a thousand times cost
/// everybody seconds per entry.
fn latest(graph: &CausalGraph, writes: &[usize]) -> Vec<usize> {
    let mut seen = BitSet::default();
    let mut out = Vec::new();
    for &w in writes.iter().rev() {
        if !seen.contains(w) {
            seen.union_with(graph.past(w));
            out.push(w);
        }
    }
    out.reverse();
    out
}

/// Folds the effective entries in `set` into a state.
pub(crate) fn fold(
    graph: &CausalGraph,
    owner: IdentityId,
    src: &dyn Effective,
    set: &BitSet,
) -> CommunityState {
    let mut member_w: BTreeMap<IdentityId, Vec<usize>> = BTreeMap::new();
    let mut name_w: BTreeMap<ChannelId, Vec<usize>> = BTreeMap::new();
    let mut topic_w: BTreeMap<ChannelId, Vec<usize>> = BTreeMap::new();
    let mut cert_w: BTreeMap<IdentityId, Vec<usize>> = BTreeMap::new();
    let mut cap_w: BTreeMap<IdentityId, Vec<usize>> = BTreeMap::new();
    let mut created: BTreeMap<ChannelId, ()> = BTreeMap::new();
    let mut servers_w: Vec<usize> = Vec::new();
    let mut readers_w: BTreeMap<ChannelId, Vec<usize>> = BTreeMap::new();
    let mut dms: BTreeMap<ChannelId, Vec<IdentityId>> = BTreeMap::new();
    let mut profile_w: BTreeMap<IdentityId, Vec<usize>> = BTreeMap::new();
    let mut pause_w: BTreeMap<IdentityId, Vec<usize>> = BTreeMap::new();
    let mut mute_w: BTreeMap<IdentityId, Vec<usize>> = BTreeMap::new();
    let mut level = pooch_wire::FIRST_LEVEL;

    for n in set.iter() {
        let Some((facts, _)) = src.effective(n) else {
            continue;
        };
        match &facts.effect {
            Effect::Member { target, .. } => member_w.entry(*target).or_default().push(n),
            Effect::ChannelCreate { channel, .. } => {
                created.insert(*channel, ());
                name_w.entry(*channel).or_default().push(n);
                topic_w.entry(*channel).or_default().push(n);
            }
            Effect::ChannelSet {
                channel,
                name,
                topic,
            } => {
                if name.is_some() {
                    name_w.entry(*channel).or_default().push(n);
                }
                if topic.is_some() {
                    topic_w.entry(*channel).or_default().push(n);
                }
            }
            Effect::AgentCert { agent, .. } => cert_w.entry(*agent).or_default().push(n),
            Effect::AgentCap { agent, .. } => cap_w.entry(*agent).or_default().push(n),
            Effect::ServerList { .. } => servers_w.push(n),
            Effect::ChannelMembers { channel, .. } => {
                readers_w.entry(*channel).or_default().push(n);
            }
            Effect::DmOpen { dm, members } => {
                dms.insert(*dm, members.clone());
            }
            Effect::Level { level: l } => level = level.max(*l),
            Effect::Profile { who, .. } => profile_w.entry(*who).or_default().push(n),
            Effect::AgentFlag { agent, mute, .. } => {
                let w = if *mute { &mut mute_w } else { &mut pause_w };
                w.entry(*agent).or_default().push(n);
            }
        }
    }

    let value_of = |n: usize| -> Option<MemberValue> {
        let (facts, contested) = src.effective(n)?;
        match facts.effect {
            Effect::Member { value, .. } => Some(match value {
                MemberValue::Banned if contested => MemberValue::PendingBan,
                // `removal_of` tells a `member_remove` from an `unban`,
                // which writes the same value but removes nobody.
                MemberValue::NotMember if contested && facts.removal_of.is_some() => {
                    MemberValue::PendingRemove
                }
                v => v,
            }),
            _ => None,
        }
    };

    let mut state = CommunityState {
        owner,
        members: BTreeMap::new(),
        channels: BTreeMap::new(),
        agents: BTreeMap::new(),
        agent_caps: BTreeMap::new(),
        pending: Vec::new(),
        servers: Vec::new(),
        dms,
        profiles: BTreeMap::new(),
        paused: BTreeSet::new(),
        muted: BTreeSet::new(),
        level,
    };

    for (target, writes) in &member_w {
        let top = latest(graph, writes);
        let winner = top
            .iter()
            .copied()
            .filter_map(|n| value_of(n).map(|v| (n, v)))
            .max_by(|(na, va), (nb, vb)| {
                va.restrictiveness()
                    .cmp(&vb.restrictiveness())
                    // Lowest entry ID wins among equals: reverse for max_by.
                    .then_with(|| graph.id(*nb).cmp(&graph.id(*na)))
            });
        match winner.map(|(_, v)| v) {
            Some(MemberValue::Member(r)) => {
                state.members.insert(*target, MemberStatus::Member(r));
            }
            // They stay, if anything says they were in: a held ban of
            // someone who was out already doesn't let them in (spike 10).
            Some(MemberValue::PendingBan | MemberValue::PendingRemove) => {
                let was_in = |n: &usize| src.effective(*n).is_some_and(|(f, _)| !f.was_out);
                if top.iter().any(was_in) {
                    state
                        .members
                        .insert(*target, MemberStatus::Member(Role::Member));
                }
            }
            Some(MemberValue::Banned) => {
                state.members.insert(*target, MemberStatus::Banned);
            }
            Some(MemberValue::NotMember) | None => {}
        }
        // Once for each who did it, however often they signed it:
        // a ban rather than a removal, then the lowest ID.
        let mut by: BTreeMap<IdentityId, (bool, EntryId)> = BTreeMap::new();
        for &n in &top {
            let remove = match value_of(n) {
                Some(MemberValue::PendingBan) => false,
                Some(MemberValue::PendingRemove) => true,
                _ => continue,
            };
            if let Some((facts, _)) = src.effective(n) {
                let this = (remove, graph.id(n));
                let first = by.entry(facts.author).or_insert(this);
                *first = this.min(*first);
            }
        }
        let held = by.into_iter().map(|(by, (remove, ban))| PendingBan {
            ban,
            by,
            target: *target,
            remove,
        });
        state.pending.extend(held);
    }
    // The owner role always exists (§5.4 rule 6).
    state
        .members
        .insert(owner, MemberStatus::Member(Role::Owner));
    state.pending.sort_by_key(|p| p.ban);

    // Last writer wins: highest entry ID among the causally latest writes.
    let lww = |writes: &[usize]| -> Option<usize> {
        latest(graph, writes)
            .into_iter()
            .max_by_key(|&n| graph.id(n))
    };
    for channel in created.keys() {
        let pick = |writes: Option<&Vec<usize>>, field: fn(&Effect) -> Option<&String>| {
            writes
                .and_then(|w| lww(w))
                .and_then(|n| src.effective(n))
                .and_then(|(f, _)| field(&f.effect).cloned())
                .unwrap_or_default()
        };
        let name = pick(name_w.get(channel), |e| match e {
            Effect::ChannelCreate { name, .. } => Some(name),
            Effect::ChannelSet { name, .. } => name.as_ref(),
            _ => None,
        });
        let topic = pick(topic_w.get(channel), |e| match e {
            Effect::ChannelCreate { topic, .. } => Some(topic),
            Effect::ChannelSet { topic, .. } => topic.as_ref(),
            _ => None,
        });
        let members = readers_w
            .get(channel)
            .and_then(|w| lww(w))
            .and_then(|n| src.effective(n))
            .and_then(|(f, _)| match &f.effect {
                Effect::ChannelMembers { members, .. } => members.clone(),
                _ => None,
            });
        state.channels.insert(
            *channel,
            ChannelInfo {
                name,
                topic,
                members,
            },
        );
    }
    if let Some(n) = lww(&servers_w)
        && let Some((
            Facts {
                effect: Effect::ServerList { servers },
                ..
            },
            _,
        )) = src.effective(n)
    {
        state.servers = servers.clone();
    }

    for (agent, writes) in &cert_w {
        if let Some(n) = lww(writes)
            && let Some((
                Facts {
                    effect: Effect::AgentCert { owner, cert, .. },
                    ..
                },
                _,
            )) = src.effective(n)
        {
            state.agents.insert(
                *agent,
                AgentInfo {
                    owner: *owner,
                    cert: (**cert).clone(),
                    cert_entry: graph.id(n),
                },
            );
        }
    }

    for (agent, writes) in &cap_w {
        let caps = latest(graph, writes)
            .into_iter()
            .filter_map(|n| match src.effective(n) {
                Some((
                    Facts {
                        effect: Effect::AgentCap { caps, .. },
                        ..
                    },
                    _,
                )) => Some(caps.clone()),
                _ => None,
            })
            .reduce(|a, b| a.intersect(&b));
        if let Some(caps) = caps {
            state.agent_caps.insert(*agent, caps);
        }
    }

    for (who, writes) in &profile_w {
        if let Some(n) = lww(writes)
            && let Some((
                Facts {
                    effect: Effect::Profile { name, avatar, .. },
                    ..
                },
                _,
            )) = src.effective(n)
            && !name.is_empty()
        {
            state.profiles.insert(
                *who,
                Profile {
                    name: name.clone(),
                    avatar: avatar.clone(),
                    entry: graph.id(n),
                },
            );
        }
    }

    // Pause and mute: among the causally latest writes, any "on" wins, so
    // a concurrent resume never silently undoes a stop.
    let flag_on = |writes: &[usize]| {
        latest(graph, writes).into_iter().any(|n| {
            matches!(
                src.effective(n),
                Some((
                    Facts {
                        effect: Effect::AgentFlag { on: true, .. },
                        ..
                    },
                    _
                ))
            )
        })
    };
    for (agent, writes) in &pause_w {
        if flag_on(writes) {
            state.paused.insert(*agent);
        }
    }
    for (agent, writes) in &mute_w {
        if flag_on(writes) {
            state.muted.insert(*agent);
        }
    }

    state
}

#[cfg(test)]
mod tests {
    use pooch_wire::Hash;
    use proptest::prelude::*;

    use super::*;

    /// What [`latest`] was at first: slow, and plainly right.
    fn compare_all(graph: &CausalGraph, writes: &[usize]) -> Vec<usize> {
        let later = |w: usize| writes.iter().any(|&o| graph.before(w, o));
        writes.iter().copied().filter(|&w| !later(w)).collect()
    }

    proptest! {
        #[test]
        fn latest_is_the_same_as_comparing_every_pair(
            nodes in proptest::collection::vec(
                (proptest::collection::vec(any::<usize>(), 0..4), any::<bool>()),
                1..60,
            ),
        ) {
            let mut graph = CausalGraph::new();
            let mut writes = Vec::new();
            for (n, (on, writes_it)) in nodes.iter().enumerate() {
                let mut on: Vec<usize> = on.iter().filter(|_| n > 0).map(|p| p % n).collect();
                on.sort_unstable();
                on.dedup();
                let parents: Vec<EntryId> = on.into_iter().map(|p| graph.id(p)).collect();
                let id = Hash([u8::try_from(n + 1).expect("few"); 32]);
                graph.insert(id, &parents).expect("all there");
                if *writes_it {
                    writes.push(n);
                }
            }
            prop_assert_eq!(latest(&graph, &writes), compare_all(&graph, &writes));
        }
    }
}
