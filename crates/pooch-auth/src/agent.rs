//! Trust tags for agents (protocol-outline §11.3, DD §10).
//!
//! For each incoming message the agent's own core computes a tag **from the
//! signature chain and the membership state, never from message content**:
//!
//! - `owner (verified)`: signed by a current device of the agent's owner,
//!   and the message passed every check;
//! - `delegated: command`: the author is in the cert's command scope;
//! - `delegated: ask`: the author is in the cert's ask scope;
//! - `untrusted`: everyone else, including every other agent, and any
//!   message that is invalid or flagged (e.g. signed by a device that was
//!   being revoked at the time), or whose author or device was removed
//!   since.
//!
//! The default scope is empty, so by default only the owner is trusted.
//! [`trust_tag`] is a pure function; [`MembershipView::trust_tag`] gathers
//! its inputs from a view.

use std::fmt;

use pooch_crypto::PublicKey;
use pooch_wire::body::{Role, Scope};
use pooch_wire::{ChannelId, EntryId, IdentityId};

use crate::MembershipView;
use crate::content::ContentVerdict;

/// The tag an agent sees on a message.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TrustTag {
    /// From the agent's owner, verified.
    OwnerVerified,
    /// From someone the owner allows to ask (answers only).
    DelegatedAsk,
    /// From someone the owner allows to command (actions).
    DelegatedCommand,
    /// Everyone else.
    Untrusted,
}

impl fmt::Display for TrustTag {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            TrustTag::OwnerVerified => "owner (verified)",
            TrustTag::DelegatedAsk => "delegated: ask",
            TrustTag::DelegatedCommand => "delegated: command",
            TrustTag::Untrusted => "untrusted",
        })
    }
}

/// Inputs to [`trust_tag`].
#[derive(Clone, Copy, Debug)]
pub struct TrustInput<'a> {
    /// The agent's owner, from its cert.
    pub owner: IdentityId,
    /// The cert's ask scope.
    pub ask: &'a Scope,
    /// The cert's command scope.
    pub command: &'a Scope,
    /// The message's author.
    pub author: IdentityId,
    /// The message passed signature, device and membership checks and was
    /// not flagged.
    pub verified: bool,
    /// The author is an agent.
    pub author_is_agent: bool,
    /// The author's role at the message's `auth_heads`.
    pub author_role: Option<Role>,
    /// The channel the message was posted in (a thread's parent channel).
    pub channel: ChannelId,
}

/// True if the author falls in `scope`. Roles match at or above the listed
/// role ("mod" includes admins and the owner).
fn in_scope(scope: &Scope, input: &TrustInput<'_>) -> bool {
    scope.everyone
        || scope.users.contains(&input.author)
        || scope.channels.contains(&input.channel)
        || input
            .author_role
            .is_some_and(|r| scope.roles.iter().any(|min| r >= *min))
}

/// Computes the trust tag for one message. Pure.
pub fn trust_tag(input: &TrustInput<'_>) -> TrustTag {
    if !input.verified {
        return TrustTag::Untrusted;
    }
    if input.author == input.owner {
        return TrustTag::OwnerVerified;
    }
    if input.author_is_agent {
        // Agent-to-agent messages are untrusted unless from the owner.
        return TrustTag::Untrusted;
    }
    if in_scope(input.command, input) {
        TrustTag::DelegatedCommand
    } else if in_scope(input.ask, input) {
        TrustTag::DelegatedAsk
    } else {
        TrustTag::Untrusted
    }
}

/// A message as the trust-tag helper needs it.
#[derive(Clone, Copy, Debug)]
pub struct MessageRef<'a> {
    /// Author identity.
    pub author: IdentityId,
    /// Signing device.
    pub device: PublicKey,
    /// The message's `auth_heads`.
    pub auth_heads: &'a [EntryId],
    /// The channel (a thread's parent channel).
    pub channel: ChannelId,
}

impl MembershipView {
    /// The tag `agent` should see on `msg`, using the agent's current view.
    /// `now_ms` is the agent device's clock, used only for the cert's
    /// optional expiry. Without a current, unexpired cert whose owner is a
    /// member, everything is untrusted.
    pub fn trust_tag(&self, agent: &IdentityId, msg: &MessageRef<'_>, now_ms: u64) -> TrustTag {
        let state = self.state();
        let Some(info) = state.agents.get(agent) else {
            return TrustTag::Untrusted;
        };
        if info.cert.expires_at.is_some_and(|t| now_ms > t) || !state.is_member(&info.owner) {
            return TrustTag::Untrusted;
        }
        // Who it is from has to stand behind it now, too: what somebody
        // asked before they were put out, or from a device that was taken
        // out since, stays readable but is no request any more.
        if !state.is_member(&msg.author)
            || self.removed_since(&msg.author, msg.auth_heads)
            || !self.device_valid_at(&msg.author, &msg.device, &self.heads())
        {
            return TrustTag::Untrusted;
        }
        let check = self.check_content(&msg.author, &msg.device, msg.auth_heads, &msg.channel);
        trust_tag(&TrustInput {
            owner: info.owner,
            ask: &info.cert.ask,
            command: &info.cert.command,
            author: msg.author,
            verified: check.verdict == ContentVerdict::Valid,
            author_is_agent: check.is_agent,
            author_role: check.role,
            channel: msg.channel,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pooch_wire::Hash;

    fn h(n: u8) -> Hash {
        Hash([n; 32])
    }

    fn input<'a>(ask: &'a Scope, command: &'a Scope) -> TrustInput<'a> {
        TrustInput {
            owner: h(1),
            ask,
            command,
            author: h(2),
            verified: true,
            author_is_agent: false,
            author_role: Some(Role::Member),
            channel: h(9),
        }
    }

    #[test]
    fn owner_is_verified() {
        let none = Scope::default();
        let i = TrustInput {
            author: h(1),
            ..input(&none, &none)
        };
        assert_eq!(trust_tag(&i), TrustTag::OwnerVerified);
        assert_eq!(TrustTag::OwnerVerified.to_string(), "owner (verified)");
    }

    #[test]
    fn default_scope_is_owner_only() {
        let none = Scope::default();
        assert_eq!(trust_tag(&input(&none, &none)), TrustTag::Untrusted);
    }

    #[test]
    fn unverified_owner_is_untrusted() {
        let none = Scope::default();
        let i = TrustInput {
            author: h(1),
            verified: false,
            ..input(&none, &none)
        };
        assert_eq!(trust_tag(&i), TrustTag::Untrusted);
    }

    #[test]
    fn scopes_by_user_channel_role_everyone() {
        let none = Scope::default();
        let by_user = Scope {
            users: vec![h(2)],
            ..Scope::default()
        };
        let by_channel = Scope {
            channels: vec![h(9)],
            ..Scope::default()
        };
        let by_role = Scope {
            roles: vec![Role::Mod],
            ..Scope::default()
        };
        let everyone = Scope {
            everyone: true,
            ..Scope::default()
        };
        assert_eq!(trust_tag(&input(&by_user, &none)), TrustTag::DelegatedAsk);
        assert_eq!(
            trust_tag(&input(&by_channel, &none)),
            TrustTag::DelegatedAsk
        );
        assert_eq!(trust_tag(&input(&everyone, &none)), TrustTag::DelegatedAsk);
        // A plain member is below "mod".
        assert_eq!(trust_tag(&input(&by_role, &none)), TrustTag::Untrusted);
        let admin = TrustInput {
            author_role: Some(Role::Admin),
            ..input(&by_role, &none)
        };
        assert_eq!(trust_tag(&admin), TrustTag::DelegatedAsk);
    }

    #[test]
    fn command_beats_ask() {
        let s = Scope {
            users: vec![h(2)],
            ..Scope::default()
        };
        assert_eq!(trust_tag(&input(&s, &s)), TrustTag::DelegatedCommand);
        assert_eq!(TrustTag::DelegatedCommand.to_string(), "delegated: command");
    }

    #[test]
    fn other_agents_are_untrusted_even_in_scope() {
        let everyone = Scope {
            everyone: true,
            ..Scope::default()
        };
        let i = TrustInput {
            author_is_agent: true,
            ..input(&everyone, &everyone)
        };
        assert_eq!(trust_tag(&i), TrustTag::Untrusted);
    }
}
