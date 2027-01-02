//! Community state at a frontier, folded from effective entries.
//!
//! The state is a set of **registers**, each written by entries:
//!
//! | register             | written by                              | concurrent writes resolve by          |
//! |----------------------|-----------------------------------------|---------------------------------------|
//! | member `T`           | `member_add`, `role_set`, `ban`,        | most restrictive, then lowest ID; a   |
//! |                      | `unban`, `member_remove` (spike 10)     | server's `member_add` last of all     |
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
//!
//! ## One register at a time
//!
//! Which entries can write a register is read from their bodies once
//! ([`Registers`]). So a rule that asks for the role of one person looks at
//! what was written about them ([`Seen`]), and not at the whole log: that
//! happens for every entry, each time the log changes.

use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::hash::Hash;
use std::rc::Rc;

use pooch_wire::body::{AgentCaps, AgentCert, Body, Role};
use pooch_wire::dag::{BitSet, CausalGraph, NodeList, Nodes};
use pooch_wire::{ChannelId, EntryId, IdentityId};

use crate::rules::{Effect, Facts, MemberValue, TargetKey, structural_target};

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

/// What the permission table asks about the community.
pub(crate) trait Standing {
    /// The community's owner.
    fn owner(&self) -> IdentityId;
    /// The role of a current member; `None` if not a member or banned.
    fn role(&self, id: &IdentityId) -> Option<Role>;
    /// True if `id` is banned.
    fn is_banned(&self, id: &IdentityId) -> bool;
    /// True if `id` is on the server list.
    fn is_server(&self, id: &IdentityId) -> bool;
    /// True if a ban against `id` awaits owner review.
    fn has_pending(&self, id: &IdentityId) -> bool;
    /// True for an agent that is paused or muted.
    fn is_stopped(&self, id: &IdentityId) -> bool;
    /// True if the channel exists.
    fn has_channel(&self, id: &ChannelId) -> bool;
    /// The community's level.
    fn level(&self) -> u32;
}

impl Standing for CommunityState {
    fn owner(&self) -> IdentityId {
        self.owner
    }
    fn role(&self, id: &IdentityId) -> Option<Role> {
        CommunityState::role(self, id)
    }
    fn is_banned(&self, id: &IdentityId) -> bool {
        CommunityState::is_banned(self, id)
    }
    fn is_server(&self, id: &IdentityId) -> bool {
        self.servers.contains(id)
    }
    fn has_pending(&self, id: &IdentityId) -> bool {
        CommunityState::has_pending(self, id)
    }
    fn is_stopped(&self, id: &IdentityId) -> bool {
        self.paused.contains(id) || self.muted.contains(id)
    }
    fn has_channel(&self, id: &ChannelId) -> bool {
        self.channels.contains_key(id)
    }
    fn level(&self) -> u32 {
        self.level
    }
}

/// From how many entries on a list is a long one.
pub(crate) const MANY: usize = if cfg!(test) { 3 } else { 32 };

/// The entries that can write each register, by their bodies alone, whether
/// they count or not.
#[derive(Clone, Debug, Default)]
pub(crate) struct Registers {
    members: HashMap<IdentityId, NodeList>,
    names: HashMap<ChannelId, NodeList>,
    topics: HashMap<ChannelId, NodeList>,
    readers: HashMap<ChannelId, NodeList>,
    certs: HashMap<IdentityId, NodeList>,
    caps: HashMap<IdentityId, NodeList>,
    profiles: HashMap<IdentityId, NodeList>,
    paused: HashMap<IdentityId, NodeList>,
    muted: HashMap<IdentityId, NodeList>,
    servers: NodeList,
    levels: NodeList,
    channels: Vec<(usize, ChannelId)>,
    dms: Vec<usize>,
    /// What says if somebody is a member, or stops them.
    about: HashMap<IdentityId, NodeList>,
}

impl Registers {
    /// Adds the entry at `n`, by `author`.
    pub(crate) fn push(&mut self, n: usize, id: EntryId, author: IdentityId, body: &Body) {
        fn put<K: Eq + std::hash::Hash>(map: &mut HashMap<K, NodeList>, key: K, n: usize) {
            map.entry(key).or_default().push(n, MANY);
        }
        match body {
            Body::ChannelCreate(_) => {
                self.channels.push((n, id));
                put(&mut self.names, id, n);
                put(&mut self.topics, id, n);
            }
            Body::ChannelSet(b) => {
                if b.name.is_some() {
                    put(&mut self.names, b.channel, n);
                }
                if b.topic.is_some() {
                    put(&mut self.topics, b.channel, n);
                }
            }
            Body::ChannelMembers(b) => put(&mut self.readers, b.channel, n),
            Body::DmOpen(_) => self.dms.push(n),
            Body::ServerList(_) => self.servers.push(n, MANY),
            Body::ProtocolLevel(_) => self.levels.push(n, MANY),
            Body::AgentCert(b) => put(&mut self.certs, b.agent, n),
            Body::ProfileSet(_) => put(&mut self.profiles, author, n),
            Body::AgentPause(b) => {
                put(&mut self.paused, b.agent, n);
                put(&mut self.about, b.agent, n);
            }
            Body::AgentMute(b) => {
                put(&mut self.muted, b.agent, n);
                put(&mut self.about, b.agent, n);
            }
            body => match structural_target(body) {
                Some(TargetKey::Member(t)) => {
                    put(&mut self.members, t, n);
                    put(&mut self.about, t, n);
                }
                Some(TargetKey::AgentCap(a)) => put(&mut self.caps, a, n),
                None => {}
            },
        }
    }

    /// The entries that say whether `who` is a member and as what, or that
    /// stop them.
    pub(crate) fn about(&self, who: &IdentityId) -> Option<&NodeList> {
        self.about.get(who)
    }

    /// The entries that say which servers there are.
    pub(crate) fn servers(&self) -> &NodeList {
        &self.servers
    }

    /// The entries that raise the community's level.
    pub(crate) fn levels(&self) -> &NodeList {
        &self.levels
    }
}

/// Read access to effective entries, during and after resolution.
pub(crate) trait Effective {
    /// For an effective node: its facts, and whether it is contested.
    fn effective(&self, node: usize) -> Option<(&Facts, bool)>;

    /// All of them.
    fn counts(&self) -> &BitSet;

    /// Them by what they write.
    fn written(&self) -> &Written;
}

/// Effective entries by what they write about somebody.
#[derive(Clone, Debug, Default)]
pub(crate) struct Written {
    /// By how restrictive the value is.
    values: [BitSet; 8],
    /// Of those, the ones about somebody who was in.
    was_in: BitSet,
    /// What a server signed to let somebody in ([`Facts::let_in`]).
    let_in: BitSet,
    /// Everything that let somebody in, whoever signed it.
    enters: BitSet,
    /// What lifted a ban.
    lifts: BitSet,
    /// Bans and removals, also those that wait for the owner.
    puts_out: BitSet,
    /// What stops an agent.
    on: BitSet,
}

/// Every value, the most restrictive first.
const VALUES: [MemberValue; 8] = [
    MemberValue::Banned,
    MemberValue::NotMember,
    MemberValue::PendingBan,
    MemberValue::PendingRemove,
    MemberValue::Member(Role::Member),
    MemberValue::Member(Role::Mod),
    MemberValue::Member(Role::Admin),
    MemberValue::Member(Role::Owner),
];

impl Written {
    /// Notes that the entry at `n` takes effect.
    pub(crate) fn push(&mut self, n: usize, facts: &Facts, contested: bool) {
        if let Some(v) = value_of(facts, contested) {
            let lifts = v == MemberValue::NotMember && facts.removal_of.is_none();
            if facts.let_in {
                self.let_in.insert(n);
            } else if lifts {
                self.lifts.insert(n);
            } else {
                self.values[v.restrictiveness() as usize].insert(n);
            }
            if facts.enters {
                self.enters.insert(n);
            } else if !lifts && !matches!(v, MemberValue::Member(_)) {
                self.puts_out.insert(n);
            }
            if !facts.was_out && !lifts {
                self.was_in.insert(n);
            }
        }
        if matches!(facts.effect, Effect::AgentFlag { on: true, .. }) {
            self.on.insert(n);
        }
    }
}

/// What an effective entry writes about a member.
fn value_of(facts: &Facts, contested: bool) -> Option<MemberValue> {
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
}

/// The causally latest writes of one register.
enum Top {
    /// The highest first.
    Few(Vec<usize>),
    /// Of a long list that somebody wrote side by side.
    Many(Rc<BitSet>),
}

impl Top {
    fn any(&self, set: &BitSet) -> bool {
        match self {
            Top::Few(all) => all.iter().any(|&n| set.contains(n)),
            Top::Many(all) => all.last_with(&[set]).is_some(),
        }
    }

    fn nodes(&self) -> Vec<usize> {
        match self {
            Top::Few(all) => all.clone(),
            Top::Many(all) => all.iter().collect(),
        }
    }
}

/// Which register of somebody's.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum Of {
    Member,
    Paused,
    Muted,
}

/// While entries are judged one after the other: the [`Top::Many`] of each
/// register for the last few entries that asked, to go on from there. The
/// next entry in a line has seen one or two writes more.
#[derive(Default)]
pub(crate) struct Kept {
    tops: Lines<(Of, IdentityId), Rc<BitSet>>,
    /// The same for [`Seen::only_forgiven`].
    lifted: Lines<IdentityId, Forgiven>,
}

/// By what was asked about: the entries that asked, and what each was told.
struct Lines<K, T>(RefCell<HashMap<K, Vec<(usize, T)>>>);

/// So many lines side by side are followed.
const LINES: usize = 8;

impl<K, T> Default for Lines<K, T> {
    fn default() -> Self {
        Lines(RefCell::default())
    }
}

impl<K: Eq + Hash, T> Lines<K, T> {
    /// What is known for the past of `n`, or the most that is known for one
    /// that `n` has seen.
    fn take(&self, graph: &CausalGraph, key: K, n: usize) -> Option<(usize, T)> {
        let mut all = self.0.borrow_mut();
        let all = all.get_mut(&key)?;
        let fits = |(_, (m, _)): &(usize, &(usize, T))| *m == n || graph.before(*m, n);
        let best = all.iter().enumerate().filter(fits);
        let best = best.max_by_key(|(_, (m, _))| *m).map(|(at, _)| at)?;
        Some(all.remove(best))
    }

    fn keep(&self, key: K, told: (usize, T)) {
        let mut all = self.0.borrow_mut();
        let all = all.entry(key).or_default();
        if all.len() == LINES {
            all.remove(0);
        }
        all.push(told);
    }
}

/// What whoever lifted somebody's ban had seen. It only grows with what an
/// entry has seen, so the next one in a line goes on from there.
#[derive(Default)]
struct Forgiven {
    /// All of that, and those words themselves.
    seen: BitSet,
    /// Of what let the person in, and isn't in there, what hasn't seen every
    /// ban and removal that is. That stays so.
    no_return: BitSet,
}

impl Forgiven {
    fn add(&mut self, graph: &CausalGraph, lifts: &BitSet) {
        let mut lifts: Vec<usize> = lifts.iter().collect();
        if self.seen.is_empty()
            && let Some(last) = lifts.pop()
        {
            graph.past(last).add_to(&mut self.seen);
            self.seen.insert(last);
        }
        // Only what isn't there yet is looked at. What is there has its
        // whole past there.
        while let Some(n) = lifts.pop() {
            if !self.seen.contains(n) {
                self.seen.insert(n);
                lifts.extend(graph.parents(n));
            }
        }
    }
}

/// The community as the effective entries in a causal closure have it, one
/// register at a time.
pub(crate) struct Seen<'a, S, P> {
    pub(crate) graph: &'a CausalGraph,
    pub(crate) owner: IdentityId,
    pub(crate) registers: &'a Registers,
    pub(crate) src: &'a S,
    pub(crate) past: &'a P,
    /// Only while no verdict on what was asked about can change any more.
    pub(crate) kept: Option<&'a Kept>,
}

impl<S: Effective, P: Nodes> Seen<'_, S, P> {
    /// The causally latest writes of one register, in index order.
    fn latest(&self, writes: Option<&NodeList>) -> Vec<usize> {
        let Some(writes) = writes else {
            return Vec::new();
        };
        let mut top = writes.latest(self.graph, self.past, self.src.counts());
        top.reverse();
        top
    }

    /// The same for one of somebody's.
    fn top(&self, of: Of, who: &IdentityId) -> Top {
        let regs = self.registers;
        let writes = match of {
            Of::Member => regs.members.get(who),
            Of::Paused => regs.paused.get(who),
            Of::Muted => regs.muted.get(who),
        };
        let (graph, counts) = (self.graph, self.src.counts());
        let Some(writes) = writes else {
            return Top::Few(Vec::new());
        };
        if writes.bits().is_none() {
            return Top::Few(writes.latest(graph, self.past, counts));
        }
        // Nearly always the last one has seen all the others.
        match writes.last_in(self.past, counts) {
            None => return Top::Few(Vec::new()),
            Some(last) if writes.saw_all(graph, last, counts) => return Top::Few(vec![last]),
            Some(_) => {}
        }
        let (Some(kept), Some(n)) = (self.kept, self.past.node()) else {
            return Top::Many(writes.latest_set(graph, self.past, counts, None).into());
        };
        let key = (of, *who);
        let top = match kept.tops.take(graph, key, n) {
            Some((m, top)) if m == n => top,
            earlier => {
                let own = |t: Rc<BitSet>| Rc::try_unwrap(t).unwrap_or_else(|t| (*t).clone());
                let earlier = earlier.map(|(m, top)| (m, own(top)));
                Rc::new(writes.latest_set(graph, self.past, counts, earlier))
            }
        };
        kept.tops.keep(key, (n, top.clone()));
        Top::Many(top)
    }

    /// Last writer wins: highest entry ID among the causally latest writes.
    fn last_writer(&self, writes: Option<&NodeList>) -> Option<&Effect> {
        let top = self.latest(writes).into_iter();
        let last = top.max_by_key(|&n| self.graph.id(n))?;
        self.effect(last)
    }

    fn effect(&self, n: usize) -> Option<&Effect> {
        self.src.effective(n).map(|(f, _)| &f.effect)
    }

    fn value_of(&self, n: usize) -> Option<MemberValue> {
        let (facts, contested) = self.src.effective(n)?;
        value_of(facts, contested)
    }

    /// Somebody's status, by the latest writes about them: the most
    /// restrictive one wins. (Two that say the same are the same.)
    fn status(&self, who: &IdentityId, top: &Top) -> Option<MemberStatus> {
        let written = self.src.written();
        let is = |v: &MemberValue| top.any(&written.values[v.restrictiveness() as usize]);
        let value = VALUES.into_iter().find(is);
        if value != Some(MemberValue::Banned) && self.only_forgiven(who, top) {
            return None;
        }
        let Some(value) = value else {
            // A server let them in, and nothing else says anything.
            let in_ = top.any(&written.let_in);
            return in_.then_some(MemberStatus::Member(Role::Member));
        };
        match value {
            MemberValue::Member(r) => Some(MemberStatus::Member(r)),
            // They stay, if anything says they were in: a held ban of
            // someone who was out already doesn't let them in (spike 10).
            MemberValue::PendingBan | MemberValue::PendingRemove => {
                let in_ = top.any(&written.was_in);
                in_.then_some(MemberStatus::Member(Role::Member))
            }
            MemberValue::Banned => Some(MemberStatus::Banned),
            MemberValue::NotMember => None,
        }
    }

    /// Whether somebody's ban was lifted, and they haven't come back since.
    /// If they have, and nobody who lifted one knew that (two people may
    /// lift the same ban), it takes nothing from them, nor from who gave them
    /// a role since: lifting a ban puts nobody out. And it lets nobody in:
    /// a role from the same time as the ban isn't enough, nor is it that a
    /// server lets them in as if from before the ban. They came back if that
    /// has seen every ban and removal that whoever lifted one had seen.
    fn only_forgiven(&self, who: &IdentityId, top: &Top) -> bool {
        let written = self.src.written();
        if !top.any(&written.lifts) {
            return false;
        }
        let Some(writes) = self.registers.members.get(who) else {
            return false;
        };
        if matches!(top, Top::Few(all) if all.len() == 1) {
            // It has seen all the others.
            return true;
        }
        let (graph, counts) = (self.graph, self.src.counts());
        let Some(all) = writes.bits() else {
            let here = |n: &&usize| counts.contains(**n) && self.past.has(**n);
            let all: Vec<usize> = writes.nodes().iter().filter(here).copied().collect();
            let of = |set: &BitSet| all.iter().copied().filter(|n| set.contains(*n)).collect();
            let lifts: Vec<usize> = of(&written.lifts);
            let known = |n: &usize| lifts.iter().any(|&u| graph.before(*n, u));
            let (mut out, mut enters): (Vec<usize>, Vec<usize>) =
                (of(&written.puts_out), of(&written.enters));
            out.retain(known);
            enters.retain(|a| !known(a));
            return !enters
                .iter()
                .any(|&a| out.iter().all(|&o| graph.before(o, a)));
        };
        let here = |set: &BitSet| {
            let mut some = all.clone();
            some.keep_in(set);
            some
        };
        let mut lifts = here(&written.lifts);
        self.past.narrow(&mut lifts);
        let line = self.kept.zip(self.past.node());
        let earlier = line.and_then(|(kept, n)| kept.lifted.take(graph, *who, n));
        let mut known = match earlier {
            Some((m, known)) => {
                graph.past(m).take_from(&mut lifts);
                known
            }
            None => Forgiven::default(),
        };
        known.add(graph, &lifts);
        let mut out = here(&written.puts_out);
        out.keep_in(&known.seen);
        let mut enters = here(&written.enters);
        self.past.narrow(&mut enters);
        enters.take_out(&known.seen);
        enters.take_out(&known.no_return);
        let last = out.last();
        let back = enters.iter().find(|&a| {
            let past = graph.past(a);
            let after = last.is_none_or(|o| past.contains(o))
                && past.last_of(&[&out], usize::MAX, false).is_none();
            if !after {
                known.no_return.insert(a);
            }
            after
        });
        if let Some((kept, n)) = line {
            kept.lifted.keep(*who, (n, known));
        }
        back.is_none()
    }

    /// Whose register it is, as what they stand there.
    fn member(&self, id: &IdentityId) -> Option<MemberStatus> {
        // The owner role always exists (§5.4 rule 6).
        if *id == self.owner {
            return Some(MemberStatus::Member(Role::Owner));
        }
        self.status(id, &self.top(Of::Member, id))
    }

    /// Pause and mute: one that is on wins among the causally latest writes,
    /// so a concurrent resume never silently undoes a stop.
    fn flag_on(&self, of: Of, agent: &IdentityId) -> bool {
        self.top(of, agent).any(&self.src.written().on)
    }

    /// Whether [`Seen::held`] has any.
    fn any_held(&self, top: &Top) -> bool {
        let waits = [MemberValue::PendingBan, MemberValue::PendingRemove];
        let written = self.src.written();
        let any = |v: MemberValue| top.any(&written.values[v.restrictiveness() as usize]);
        waits.into_iter().any(any)
    }

    /// Bans and removals that wait for the owner: once for each who did it,
    /// however often they signed it: a ban rather than a removal, then the
    /// lowest ID.
    fn held(&self, target: IdentityId, top: &[usize]) -> impl Iterator<Item = PendingBan> {
        let mut by: BTreeMap<IdentityId, (bool, EntryId)> = BTreeMap::new();
        for &n in top {
            let remove = match self.value_of(n) {
                Some(MemberValue::PendingBan) => false,
                Some(MemberValue::PendingRemove) => true,
                _ => continue,
            };
            if let Some((facts, _)) = self.src.effective(n) {
                let this = (remove, self.graph.id(n));
                let first = by.entry(facts.author).or_insert(this);
                *first = this.min(*first);
            }
        }
        by.into_iter().map(move |(by, (remove, ban))| PendingBan {
            ban,
            by,
            target,
            remove,
        })
    }

    /// All of it.
    pub(crate) fn fold(&self) -> CommunityState {
        let mut state = CommunityState {
            owner: self.owner,
            members: BTreeMap::new(),
            channels: BTreeMap::new(),
            agents: BTreeMap::new(),
            agent_caps: BTreeMap::new(),
            pending: Vec::new(),
            servers: Vec::new(),
            dms: BTreeMap::new(),
            profiles: BTreeMap::new(),
            paused: BTreeSet::new(),
            muted: BTreeSet::new(),
            level: Standing::level(self),
        };
        let regs = self.registers;
        for target in regs.members.keys() {
            let top = self.top(Of::Member, target);
            if let Some(status) = self.status(target, &top) {
                state.members.insert(*target, status);
            }
            if self.any_held(&top) {
                state.pending.extend(self.held(*target, &top.nodes()));
            }
        }
        // The owner role always exists (§5.4 rule 6).
        let owner = MemberStatus::Member(Role::Owner);
        state.members.insert(self.owner, owner);
        state.pending.sort_by_key(|p| p.ban);

        for (n, channel) in &regs.channels {
            if !self.past.has(*n) || !self.src.counts().contains(*n) {
                continue;
            }
            let name = match self.last_writer(regs.names.get(channel)) {
                Some(Effect::ChannelCreate { name, .. }) => name.clone(),
                Some(Effect::ChannelSet { name, .. }) => name.clone().unwrap_or_default(),
                _ => String::new(),
            };
            let topic = match self.last_writer(regs.topics.get(channel)) {
                Some(Effect::ChannelCreate { topic, .. }) => topic.clone(),
                Some(Effect::ChannelSet { topic, .. }) => topic.clone().unwrap_or_default(),
                _ => String::new(),
            };
            let members = match self.last_writer(regs.readers.get(channel)) {
                Some(Effect::ChannelMembers { members, .. }) => members.clone(),
                _ => None,
            };
            let info = ChannelInfo {
                name,
                topic,
                members,
            };
            state.channels.insert(*channel, info);
        }
        for &n in &regs.dms {
            if self.past.has(n)
                && let Some(Effect::DmOpen { dm, members }) = self.effect(n)
            {
                state.dms.insert(*dm, members.clone());
            }
        }
        if let Some(Effect::ServerList { servers }) = self.last_writer(Some(&regs.servers)) {
            state.servers = servers.clone();
        }

        for (agent, writes) in &regs.certs {
            let top = self.latest(Some(writes)).into_iter();
            if let Some(n) = top.max_by_key(|&n| self.graph.id(n))
                && let Some(Effect::AgentCert { owner, cert, .. }) = self.effect(n)
            {
                let info = AgentInfo {
                    owner: *owner,
                    cert: (**cert).clone(),
                    cert_entry: self.graph.id(n),
                };
                state.agents.insert(*agent, info);
            }
        }
        for (agent, writes) in &regs.caps {
            let caps = self
                .latest(Some(writes))
                .into_iter()
                .filter_map(|n| match self.effect(n) {
                    Some(Effect::AgentCap { caps, .. }) => Some(caps.clone()),
                    _ => None,
                })
                .reduce(|a, b| a.intersect(&b));
            if let Some(caps) = caps {
                state.agent_caps.insert(*agent, caps);
            }
        }
        for (who, writes) in &regs.profiles {
            let top = self.latest(Some(writes)).into_iter();
            if let Some(n) = top.max_by_key(|&n| self.graph.id(n))
                && let Some(Effect::Profile { name, avatar, .. }) = self.effect(n)
                && !name.is_empty()
            {
                let profile = Profile {
                    name: name.clone(),
                    avatar: avatar.clone(),
                    entry: self.graph.id(n),
                };
                state.profiles.insert(*who, profile);
            }
        }
        let on = |of: Of, all: &HashMap<IdentityId, NodeList>| {
            let on = all.keys().filter(|agent| self.flag_on(of, agent));
            on.copied().collect()
        };
        state.paused = on(Of::Paused, &regs.paused);
        state.muted = on(Of::Muted, &regs.muted);
        state
    }
}

impl<S: Effective, P: Nodes> Standing for Seen<'_, S, P> {
    fn owner(&self) -> IdentityId {
        self.owner
    }

    fn role(&self, id: &IdentityId) -> Option<Role> {
        match self.member(id)? {
            MemberStatus::Member(r) => Some(r),
            MemberStatus::Banned => None,
        }
    }

    fn is_banned(&self, id: &IdentityId) -> bool {
        self.member(id) == Some(MemberStatus::Banned)
    }

    fn is_server(&self, id: &IdentityId) -> bool {
        matches!(self.last_writer(Some(&self.registers.servers)),
            Some(Effect::ServerList { servers }) if servers.contains(id))
    }

    fn has_pending(&self, id: &IdentityId) -> bool {
        self.any_held(&self.top(Of::Member, id))
    }

    fn is_stopped(&self, id: &IdentityId) -> bool {
        self.flag_on(Of::Paused, id) || self.flag_on(Of::Muted, id)
    }

    fn has_channel(&self, id: &ChannelId) -> bool {
        self.graph.idx(id).is_some_and(|n| {
            self.past.has(n) && matches!(self.effect(n), Some(Effect::ChannelCreate { .. }))
        })
    }

    fn level(&self) -> u32 {
        // Each that counts is higher than all it had seen.
        let top = self.latest(Some(&self.registers.levels)).into_iter();
        let levels = top.filter_map(|n| match self.effect(n) {
            Some(Effect::Level { level }) => Some(*level),
            _ => None,
        });
        levels.max().unwrap_or(0).max(pooch_wire::FIRST_LEVEL)
    }
}
