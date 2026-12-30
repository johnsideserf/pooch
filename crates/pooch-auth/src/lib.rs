//! # pooch-auth
//!
//! Membership and permission state, and the permission-conflict resolver
//! (protocol-outline §5.4), plus agent caps and trust tags (§11).
//!
//! - [`MembershipView`]: a resolved membership log. Gives a [`Verdict`] for
//!   every entry and the [`CommunityState`] at any frontier.
//! - [`Resolver`] / [`StrongRemovalResolver`]: the pluggable resolver (rank
//!   first, strong removal, mutual removal held for owner review,
//!   transitive invalidation, LWW settings, owner always exists).
//! - [`MembershipView::check_content`]: validation steps 3–4 for channel and
//!   thread entries, against the state at their `auth_heads`.
//! - [`trust_tag`]: the tag an agent sees on a message.
//! - Spike 4: the server list, restricted channels and DMs in the state
//!   ([`CommunityState::readers`]), key-log checks
//!   ([`MembershipView::check_key_entry`]) and which logs an agent may read
//!   ([`agent_access`]), which decide MLS group membership in `pooch-group`.
//! - Spike 7: display names (`profile_set`, the rules in [`names`]),
//!   agent pause (owner) and mute (admin), which stop an agent's entries
//!   at the resolver.
//! - Spike 8: the sequencer priority list ([`sequencers`], moved here from
//!   `pooch-group` so anchoring uses the same list), and
//!   [`MembershipView::cut_offs`] / [`MembershipView::standing_in`], the
//!   membership side of anchoring late content entries.
//! - Spike 10: `member_remove`, and the moderation log
//!   ([`MembershipView::moderation_events`]).
//! - Spike 14: which names look alike ([`looks`]) and the badges
//!   ([`mod@badge`]). Both only say something about a name; neither decides
//!   whether an entry counts.
//!
//! Every result is a pure function of the set of entries: timestamps are
//! never read, and ties break by entry ID.

mod agent;
pub mod badge;
mod content;
pub mod looks;
mod modlog;
pub mod names;
mod people;
mod recovery;
mod resolver;
mod rules;
mod sequencers;
mod state;
mod view;

pub use agent::{MessageRef, TrustInput, TrustTag, trust_tag};
pub use content::{
    AgentAccess, ContentCheck, ContentFlag, ContentReason, ContentVerdict, agent_access,
    default_agent_cap, effective_agent_caps,
};
pub use modlog::{ModAction, ModEvent};
pub use people::{Happening, PeopleEvent};
pub use pooch_identity::{CodeError, CodeText, GROUPS as CODE_GROUPS, RecoveryCode};
pub use recovery::puts_out_or_demotes;
pub use resolver::{Parsed, Resolution, Resolver, ResolverInput, StrongRemovalResolver};
pub use rules::{Effect, Facts, MemberValue, Reason, TargetKey};
pub use sequencers::{seniority, sequencers};
pub use state::{
    AgentInfo, ChannelInfo, CommunityState, MemberStatus, PendingBan, Profile, Readers,
};
pub use view::{DeviceFate, MembershipView, Verdict, ViewError};

#[cfg(test)]
mod tests;
