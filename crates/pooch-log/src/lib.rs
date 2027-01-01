//! # pooch-log
//!
//! The entry store for one community: the membership log plus one log per
//! channel and thread (protocol-outline §5.1), validated on receipt
//! (§5.3).
//!
//! - [`CommunityStore::insert`]: step 1 (signature, algorithm IDs,
//!   canonical encoding), step 2 (everything referenced is present, or
//!   [`InsertError::MissingDependencies`] says what to fetch) and step 5
//!   (equivocation, reported as an [`EquivocationProof`]).
//! - [`CommunityStore::status`]: steps 3 and 4 (device valid at the cited
//!   heads, permission at `auth_heads` via `pooch-auth`), recomputed from
//!   the current set of entries so every replica converges.
//! - [`CommunityStore::display_order`]: deterministic topological order,
//!   ties by `ts` then entry ID. `ts` never affects authority.
//! - [`CommunityStore::channel_view`] / [`CommunityStore::channel_view_with`]:
//!   messages with edits, deletes and reactions applied; threads; task
//!   fields. The `_with` form opens sealed bodies with the caller's keys.
//! - Spike 4: sealed content bodies, the key log
//!   ([`CommunityStore::key_entries`]), DM logs and
//!   [`CommunityStore::require_sealed`].
//! - Spike 7: the agent loop limit ([`AGENT_LOOP_LIMIT`]) as a validity
//!   rule, so every replica (the server included, which can't read
//!   sealed bodies: the rule needs only authors) rejects the same entries;
//!   and approval requests and responses ([`ApprovalView`]).
//! - Spike 8: anchoring ([`anchor`]): the store holds the sequencers'
//!   heads statements ([`CommunityStore::add_statement`]) and rejects a
//!   content entry the community first saw after its author was stopped,
//!   removed or revoked ([`Invalid::SeenAfter`]), or holds it as
//!   [`EntryStatus::Pending`] until the statements decide.
//! - [`letter`]: the same question for a private letter, which is in no log.
//!
//! Everything is in memory; storage is `pooch-store`'s job later.

pub mod anchor;
mod approval;
mod equivocation;
mod error;
pub mod letter;
mod room;
mod store;
mod views;

pub use anchor::{
    Chain, Side, StatementAdded, StatementChange, StatementFork, StatementForkKind, StatementLimits,
};
pub use approval::{
    ApprovalState, ApprovalView, MAX_APPROVERS, MAX_SUMMARY_CHARS, request_rule, response_rule,
};
pub use equivocation::EquivocationProof;
pub use error::{EntryStatus, InsertError, Invalid, LogRef, LogStatus};
pub use letter::{Letter, Standing};
pub use room::{FEW_ENDS, LogLimits, MOST_ENDS};
pub use store::{CITED, CommunityStore, Inserted, Receipt};
pub use views::{ChannelView, Deletion, MessageView, Opened, TaskChange, TaskState, ThreadInfo};

/// How many entries agents may write in a row in one log before a person
/// writes (protocol-outline §11.5, design-decisions §10: N = 5). The next
/// agent entry is invalid everywhere: the agent's daemon refuses to send
/// it, the server and every app reject it.
pub const AGENT_LOOP_LIMIT: usize = 5;
