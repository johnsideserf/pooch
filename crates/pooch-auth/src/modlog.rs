//! The membership half of the moderation log (spike 10): who removed,
//! banned, unbanned, muted or changed the role of whom, read from the
//! signed membership log.
//!
//! Only entries that count are listed: a forged or outranked action is not
//! part of the community's history. The membership log is replicated to
//! every member, so this is a **view for** moderators, not a secret only
//! moderators can read.

use pooch_wire::body::{Body, Role};
use pooch_wire::{EntryId, IdentityId};

use crate::rules::{Effect, MemberValue, Reason};
use crate::state::{Effective, Standing};
use crate::view::{MembershipView, Verdict};

/// What a moderator did.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ModAction {
    /// Removed (they can come back with a new invite).
    Removed,
    /// Banned.
    Banned,
    /// Lifted a ban.
    Unbanned,
    /// The owner dismissed a ban or removal that waited for review.
    Dismissed,
    /// Changed a role.
    Role {
        /// The role before, where the entry was written.
        from: Role,
        /// The new role.
        to: Role,
    },
    /// Muted an agent.
    Muted,
    /// Unmuted an agent.
    Unmuted,
    /// Used their recovery code: other devices speak for this person from
    /// then on (spike 17). Done by nobody to anybody, but whoever keeps
    /// order should know.
    Recovered,
    /// The owner declared a ban, a removal or a lower role void: it counts
    /// as never written, and with it goes what it had undone. One for each
    /// entry that is void because of it.
    DeclaredVoid {
        /// The entry that is void.
        entry: EntryId,
        /// Who had signed that one.
        by: IdentityId,
        /// What it was.
        was: Undone,
    },
}

/// What the owner declared void.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Undone {
    /// A ban.
    Ban,
    /// A removal.
    Removal,
    /// A role lower than the one they had.
    Role(Role),
}

/// One moderation action.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ModEvent {
    /// The signed entry.
    pub id: EntryId,
    /// Who did it.
    pub by: IdentityId,
    /// To whom.
    pub target: IdentityId,
    /// When, by the actor's clock (ms since 1970). Never used to decide
    /// anything.
    pub ts: u64,
    /// What.
    pub action: ModAction,
    /// Two people did this to each other while disconnected: it was held
    /// for the owner instead of taking effect.
    pub held: bool,
    /// The owner declared it void since ([`ModAction::DeclaredVoid`]).
    pub void: bool,
}

impl MembershipView {
    /// Every moderation action that counts, in the log's order (causes
    /// before effects, ties by entry ID: the same on every device). Also
    /// what the owner declared void: people saw it happen, so it doesn't
    /// vanish. (That it had ever counted isn't asked: the owner knew it.)
    pub fn moderation_events(&self) -> Vec<ModEvent> {
        let graph = self.graph();
        let mut out = Vec::new();
        for n in graph.canonical_order() {
            if self.identities().starts_anew(n) && self.is_effective(&graph.id(n)) {
                let e = self.entries()[n].entry();
                out.push(ModEvent {
                    id: graph.id(n),
                    by: e.author,
                    target: e.author,
                    ts: e.ts,
                    action: ModAction::Recovered,
                    held: false,
                    void: false,
                });
                continue;
            }
            let effective = self.resolution().effective(n);
            let void = self.declared_void_by(n).is_some();
            if effective.is_none() && !void {
                continue;
            }
            let Some(body) = self.checked_body(n) else {
                continue;
            };
            let signed = &self.entries()[n];
            let event = |target, action| ModEvent {
                id: graph.id(n),
                by: signed.author_identity(),
                target,
                ts: signed.entry().ts,
                action,
                held: effective.is_some_and(|(_, held)| held),
                void,
            };
            let effect = effective.map(|(facts, _)| &facts.effect);
            let (target, action) = match (body, effect) {
                (Body::Ban(b), _) => (b.target, ModAction::Banned),
                (Body::MemberRemove(b), _) => (b.target, ModAction::Removed),
                (Body::Unban(b), Some(Effect::Member { value, .. })) => (
                    b.target,
                    if matches!(value, MemberValue::Member(_)) {
                        ModAction::Dismissed
                    } else {
                        ModAction::Unbanned
                    },
                ),
                (Body::RoleSet(b), _) => {
                    let from = self
                        .seen(&graph.past(n))
                        .role(&b.target)
                        .unwrap_or(Role::Member);
                    if from == b.role {
                        continue;
                    }
                    (b.target, ModAction::Role { from, to: b.role })
                }
                (Body::AgentMute(b), _) => (
                    b.agent,
                    if b.on {
                        ModAction::Muted
                    } else {
                        ModAction::Unmuted
                    },
                ),
                (Body::Void(_), _) => {
                    // Its line stands no earlier than what it cancelled,
                    // whatever date it was signed with.
                    let undone = self.undone_by(&graph.id(n));
                    let was = |(_, a): &(IdentityId, ModAction)| match a {
                        ModAction::DeclaredVoid { entry, .. } => graph.idx(entry),
                        _ => None,
                    };
                    let dates = undone.iter().filter_map(was).chain([n]);
                    let ts = dates.map(|i| self.entries()[i].entry().ts).max();
                    out.extend(undone.into_iter().map(|(target, action)| ModEvent {
                        ts: ts.unwrap_or(signed.entry().ts),
                        ..event(target, action)
                    }));
                    continue;
                }
                _ => continue,
            };
            out.push(event(target, action));
        }
        out
    }

    /// What the `void` with this ID did, and to whom: a
    /// [`ModAction::DeclaredVoid`] for each entry that is void because of
    /// it. Not for those it only lists: another one had done it already, or
    /// it can't be void.
    pub fn undone_by(&self, void: &EntryId) -> Vec<(IdentityId, ModAction)> {
        let n = self.graph().idx(void);
        match n.and_then(|n| Some((n, self.checked_body(n)?))) {
            Some((n, Body::Void(b))) => {
                let all = b.entries.iter();
                all.filter_map(|id| self.undone(n, id)).collect()
            }
            _ => Vec::new(),
        }
    }

    /// The `void` that made the entry at `n` void, if one did.
    fn declared_void_by(&self, n: usize) -> Option<EntryId> {
        match self.verdict_at(n) {
            Verdict::Invalid(Reason::DeclaredVoid(by)) => Some(by),
            _ => None,
        }
    }

    /// What the `void` at `n` did to the entry `id` that it lists, and whom
    /// that was about. `None` if another one had done it already, or if it
    /// couldn't be void.
    fn undone(&self, n: usize, id: &EntryId) -> Option<(IdentityId, ModAction)> {
        let i = self.graph().idx(id)?;
        if self.declared_void_by(i) != Some(self.graph().id(n)) {
            return None;
        }
        let (target, was) = match self.checked_body(i)? {
            Body::Ban(b) => (b.target, Undone::Ban),
            Body::MemberRemove(b) => (b.target, Undone::Removal),
            Body::RoleSet(b) => (b.target, Undone::Role(b.role)),
            _ => return None,
        };
        let by = self.entries()[i].author_identity();
        let entry = *id;
        Some((target, ModAction::DeclaredVoid { entry, by, was }))
    }
}
