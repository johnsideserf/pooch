//! What happened to the people here: who joined, was removed,
//! banned, let back in, got another role, or was put in a channel or taken
//! out of it, and by whom. Read from the signed membership log, so nobody
//! sends these lines and every device works out the same ones.
//!
//! Only entries that count make a line, and only while they do: a removal
//! that turns out not to count, or that waits for the owner, has none. The
//! exception is what the owner declared void: its line stays, marked, and
//! the owner's word has one of its own.

use std::collections::{BTreeMap, BTreeSet};

use pooch_wire::body::{Body, Role};
use pooch_wire::{ChannelId, EntryId, IdentityId};

use crate::modlog::{ModAction, ModEvent, Undone};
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
    /// The owner declared a ban of theirs, a removal or a lower role void.
    DeclaredVoid {
        /// The entry that is void.
        entry: EntryId,
        /// Who had signed that one.
        by: IdentityId,
        /// What it was.
        was: Undone,
    },
}

/// One line.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PeopleEvent {
    /// The signed entry. One entry can put several people in a channel, or
    /// declare several things void, so this and `who` and `what` together
    /// are unique.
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
    /// The owner declared it void since ([`Happening::DeclaredVoid`]).
    pub void: bool,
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
        let mut moderation: BTreeMap<EntryId, Vec<ModEvent>> = BTreeMap::new();
        for e in self.moderation_events().into_iter().filter(|e| !e.held) {
            moderation.entry(e.id).or_default().push(e);
        }
        let graph = self.graph();
        // Who is here, who ever was, and who can read each channel that is
        // only for some, as the log goes on.
        let mut here = BTreeSet::from([self.owner()]);
        let mut known = here.clone();
        let mut lists: BTreeMap<ChannelId, BTreeSet<IdentityId>> = BTreeMap::new();
        let mut out = Vec::new();
        for n in graph.canonical_order() {
            let Some(body) = self.checked_body(n) else {
                continue;
            };
            let id = graph.id(n);
            let done = moderation.remove(&id).unwrap_or_default();
            let mut say = |who: IdentityId, what: Happening, void: bool| {
                // (What the owner cancelled is always shown: whoever puts
                // somebody on the list of servers mustn't hide it.)
                let cancelled = void || matches!(what, Happening::DeclaredVoid { .. });
                if cancelled || !servers.contains(&who) {
                    out.push(PeopleEvent {
                        id,
                        by: self.entries()[n].author_identity(),
                        who,
                        ts: done.first().map_or(self.entries()[n].entry().ts, |e| e.ts),
                        what,
                        void,
                    });
                }
            };
            let Some((_, held)) = self.resolution().effective(n) else {
                // Declared void: it happened, and changed nothing.
                for e in &done {
                    let what = match e.action {
                        ModAction::Banned => Happening::Banned,
                        ModAction::Removed => Happening::Removed,
                        ModAction::Role { from, to } => Happening::Role { from, to },
                        _ => continue,
                    };
                    say(e.target, what, true);
                }
                continue;
            };
            if held {
                continue;
            }
            let mut say = |who, what| say(who, what, false);
            match (body, done.first().map(|e| e.action)) {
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
                (Body::Void(_) | Body::ServerList(_), _) => {
                    for e in &done {
                        if let ModAction::DeclaredVoid { entry, by, was } = e.action {
                            say(e.target, Happening::DeclaredVoid { entry, by, was });
                        }
                    }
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
