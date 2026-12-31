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

use crate::rules::{Effect, MemberValue};
use crate::state::{Effective, Standing};
use crate::view::MembershipView;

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
}

impl MembershipView {
    /// Every moderation action that counts, in the log's order (causes
    /// before effects, ties by entry ID: the same on every device).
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
                });
                continue;
            }
            let Some((facts, held)) = self.resolution().effective(n) else {
                continue;
            };
            let Some(body) = self.checked_body(n) else {
                continue;
            };
            let (target, action) = match (body, &facts.effect) {
                (Body::Ban(b), _) => (b.target, ModAction::Banned),
                (Body::MemberRemove(b), _) => (b.target, ModAction::Removed),
                (Body::Unban(b), Effect::Member { value, .. }) => (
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
                _ => continue,
            };
            out.push(ModEvent {
                id: graph.id(n),
                by: facts.author,
                target,
                ts: self.entries()[n].entry().ts,
                action,
                held,
            });
        }
        out
    }
}
