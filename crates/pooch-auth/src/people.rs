//! What happened to the people here: who joined, was removed,
//! banned, let back in, got another role, or was put in a channel or taken
//! out of it, and by whom. Read from the signed membership log, so nobody
//! sends these lines and every device works out the same ones.
//!
//! Only entries that count make a line, and only while they do: a removal
//! that turns out not to count, or that waits for the owner, has none.

use std::collections::{BTreeMap, BTreeSet};

use pooch_wire::body::{Body, Role};
use pooch_wire::{ChannelId, EntryId, IdentityId};

use crate::modlog::ModAction;
use crate::state::Effective;
use crate::view::MembershipView;

/// What happened to somebody.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Happening {
    /// Joined for the first time. For an agent: its owner added it.
    Joined,
    /// Joined again after being removed or banned.
    CameBack,
    /// Was removed.
    Removed,
    /// Was banned.
    Banned,
    /// Their ban was lifted.
    Unbanned,
    /// Got another role.
    Role {
        /// The role before.
        from: Role,
        /// The new role.
        to: Role,
    },
    /// Was added to a channel only some people can read.
    AddedTo(ChannelId),
    /// Was taken out of one.
    TakenOutOf(ChannelId),
}

/// One line.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PeopleEvent {
    /// The signed entry. One entry can put several people in a channel, so
    /// this and the person together are unique.
    pub id: EntryId,
    /// Who did it. For [`Happening::Joined`] and [`Happening::CameBack`]:
    /// whoever let them in, which is mostly the community's server.
    pub by: IdentityId,
    /// To whom.
    pub who: IdentityId,
    /// When, by the clock of whoever signed it (ms since 1970).
    pub ts: u64,
    /// What.
    pub what: Happening,
}

impl MembershipView {
    /// The community's main channel: the first one made that everyone can
    /// read now. The same on every device.
    pub fn main_channel(&self) -> Option<ChannelId> {
        let state = self.state();
        let graph = self.graph();
        let made = graph.canonical_order().into_iter().map(|n| graph.id(n));
        made.into_iter().find(|id| {
            let c = state.channels.get(id);
            c.is_some_and(|c| c.members.is_none())
        })
    }

    /// Everything that happened to people, in the log's order (causes
    /// before effects: the same on every device). The community's servers
    /// aren't people.
    pub fn people_events(&self) -> Vec<PeopleEvent> {
        let servers = self.state().servers;
        let mut moderation: BTreeMap<EntryId, ModAction> = self
            .moderation_events()
            .into_iter()
            .filter(|e| !e.held)
            .map(|e| (e.id, e.action))
            .collect();
        let graph = self.graph();
        // Who is here, who ever was, and who can read each channel that is
        // only for some, as the log goes on.
        let mut here = BTreeSet::from([self.owner()]);
        let mut known = here.clone();
        let mut lists: BTreeMap<ChannelId, BTreeSet<IdentityId>> = BTreeMap::new();
        let mut out = Vec::new();
        for n in graph.canonical_order() {
            let (Some((facts, held)), Some(body)) =
                (self.resolution().effective(n), self.checked_body(n))
            else {
                continue;
            };
            if held {
                continue;
            }
            let id = graph.id(n);
            let mut say = |who: IdentityId, what: Happening| {
                if !servers.contains(&who) {
                    out.push(PeopleEvent {
                        id,
                        by: facts.author,
                        who,
                        ts: self.entries()[n].entry().ts,
                        what,
                    });
                }
            };
            match (body, moderation.remove(&id)) {
                (Body::MemberAdd(b), _) => {
                    let new = known.insert(b.identity);
                    if here.insert(b.identity) {
                        say(
                            b.identity,
                            if new {
                                Happening::Joined
                            } else {
                                Happening::CameBack
                            },
                        );
                    }
                }
                // (Two moderators may do it at once: one line.)
                (Body::MemberRemove(b), Some(ModAction::Removed)) => {
                    if here.remove(&b.target) {
                        say(b.target, Happening::Removed);
                    }
                }
                (Body::Ban(b), Some(ModAction::Banned)) => {
                    here.remove(&b.target);
                    say(b.target, Happening::Banned);
                }
                (Body::Unban(b), Some(ModAction::Unbanned)) => {
                    say(b.target, Happening::Unbanned);
                }
                (Body::RoleSet(b), Some(ModAction::Role { from, to })) => {
                    say(b.target, Happening::Role { from, to });
                }
                (Body::ChannelMembers(b), _) => match &b.members {
                    None => {
                        lists.remove(&b.channel);
                    }
                    Some(now) => {
                        let now: BTreeSet<IdentityId> = now.iter().copied().collect();
                        // Making a channel, or making it one for some, is
                        // not adding everybody in it.
                        if let Some(before) = lists.get(&b.channel) {
                            for who in now.difference(before) {
                                say(*who, Happening::AddedTo(b.channel));
                            }
                            for who in before.difference(&now) {
                                say(*who, Happening::TakenOutOf(b.channel));
                            }
                        }
                        lists.insert(b.channel, now);
                    }
                },
                _ => {}
            }
        }
        out
    }
}
