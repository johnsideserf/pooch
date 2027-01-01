//! Errors from receiving an entry, and the status of a stored entry.

use std::fmt;

use pooch_auth::{ContentFlag, ContentReason, Reason};
use pooch_identity::IdReason;
use pooch_wire::{EntryId, Kind, LogId, WireError};

/// Why an entry was not stored. These are the *structural* checks, which
/// never change as more entries arrive: validation steps 1 (encoding,
/// signature, algorithm IDs) and 2 (everything referenced is present).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum InsertError {
    /// Step 1: not canonical, bad signature, unknown algorithm or version.
    Wire(WireError),
    /// The body's encryption doesn't fit the kind: membership and key-log
    /// entries must be plaintext (`aead = 0`, no epoch); a content entry is
    /// plaintext or sealed (`aead = 2`, an epoch, a [`Sealed`] body), and
    /// sealed only if the store requires it.
    ///
    /// [`Sealed`]: pooch_wire::envelope::Sealed
    UnsupportedEncryption,
    /// The entry belongs to another community.
    WrongCommunity,
    /// The first entry of a store must be a well-formed community genesis.
    NotGenesis,
    /// A second community genesis.
    GenesisNotAllowed,
    /// Step 2: these entries are referenced but not here yet (parents,
    /// `auth_heads`, or the channel/thread that creates the log). Fetch them
    /// and retry.
    MissingDependencies(Vec<EntryId>),
    /// A known kind in the wrong kind of log (e.g. a ban in a channel).
    WrongLogForKind(Kind),
    /// A parent that is in a different log.
    ParentInOtherLog(EntryId),
    /// The log it names is an entry that is here and makes no log.
    NotALog(EntryId),
    /// The log it names is an entry that is here, of a kind that this build
    /// doesn't know. In a later version it may make a log, so whoever sent
    /// this did nothing wrong.
    UnknownLog(EntryId),
    /// A membership entry with no parents (only the genesis has none).
    NoParents,
    /// A membership entry must not cite `auth_heads`.
    UnexpectedAuthHeads,
    /// A content entry must cite at least one membership head.
    MissingAuthHeads,
}

impl fmt::Display for InsertError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            InsertError::Wire(e) => write!(f, "{e}"),
            InsertError::MissingDependencies(ids) => {
                write!(f, "missing {} referenced entries", ids.len())
            }
            other => write!(f, "{other:?}"),
        }
    }
}

impl std::error::Error for InsertError {}

impl From<WireError> for InsertError {
    fn from(e: WireError) -> Self {
        InsertError::Wire(e)
    }
}

/// Why a stored entry is currently invalid.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Invalid {
    /// A membership entry rejected by the resolver.
    Membership(Reason),
    /// An identity-chain entry rejected by the chain rules.
    Identity(IdReason),
    /// A content entry whose author lacked permission at its `auth_heads`.
    Content(ContentReason),
    /// The body did not decode.
    BadBody,
    /// An edit, delete, react or thread target that is missing from the
    /// entry's causal past, of the wrong kind, or itself invalid.
    BadTarget,
    /// Editing (or deleting, below mod) someone else's message.
    NotAuthor,
    /// A thread entry whose `thread_open` is invalid.
    ThreadNotValid,
    /// `task_set` outside a thread.
    NotAThread,
    /// A task assignee who is not a member.
    AssigneeNotMember,
    /// Spike 7: an agent's entry after [`crate::AGENT_LOOP_LIMIT`] agent
    /// entries in a row with no person's in between (protocol-outline
    /// §11.5).
    LoopLimit,
    /// Spike 7: an `approval_request` not written by an agent, or with no
    /// approvers.
    BadRequest,
    /// Spike 7: an `approval_response` by someone who may not answer.
    NotApprover,
    /// Spike 7: an `approval_response` whose action hash isn't the
    /// request's.
    ActionMismatch,
    /// Spike 7: an `approval_response` written after the request expired
    /// (by the responder's clock).
    Expired,
    /// Spike 8: a content entry the community first saw after its author
    /// was stopped (paused, muted), removed or had the device revoked; the
    /// reason is the author's standing at that point. Checked against the
    /// sequencers' heads statements, so a backdated `auth_heads` doesn't
    /// help (see `crate::anchor`).
    SeenAfter(ContentReason),
}

/// The status of a stored entry, computed from everything currently known.
/// It can change as entries arrive (§5.4 validity is not monotone), so it is
/// always recomputed, never cached.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum EntryStatus {
    /// Valid.
    Valid,
    /// Membership entry in a mutual removal (applied as a demotion; a ban is
    /// held for owner review).
    Contested,
    /// Content entry kept but flagged (concurrent with a removal).
    Flagged(ContentFlag),
    /// Invalid.
    Invalid(Invalid),
    /// Unknown kind: stored and synced, not shown.
    Ignored,
    /// The community is at this level, which is above what this build
    /// understands: processing stopped, the app needs an update.
    Blocked(u32),
    /// Spike 8: a content entry whose author was stopped, removed or
    /// revoked in a way its `auth_heads` don't show, and the statements
    /// held here can't yet say whether the community saw it before or
    /// after. Not accepted (nothing it targets changes); shown as pending.
    /// Settles once the statements that decide it arrive.
    Pending,
}

impl EntryStatus {
    /// Valid, contested or flagged: the entry takes effect.
    pub fn is_accepted(&self) -> bool {
        matches!(
            self,
            EntryStatus::Valid | EntryStatus::Contested | EntryStatus::Flagged(_)
        )
    }
}

/// Whether a community's logs can be processed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LogStatus {
    /// Fine.
    Ok,
    /// The community is at this level, which is above what this build
    /// understands; update the app.
    NeedsUpdate(u32),
}

/// A log ID together with what kind of log it is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LogRef {
    /// The membership log.
    Membership,
    /// A channel log (ID = `channel_create` entry ID) or a DM log (ID =
    /// `dm_open` entry ID).
    Channel(LogId),
    /// A thread log (ID = `thread_open` entry ID) in a channel.
    Thread {
        /// The thread log ID.
        thread: LogId,
        /// The channel the thread belongs to.
        channel: LogId,
    },
    /// The community's key log (spike 4); its ID is
    /// [`pooch_wire::envelope::key_log_id`] of the community.
    Keys(LogId),
}

impl LogRef {
    /// The log's ID (`community` for the membership log).
    pub fn id(&self, community: LogId) -> LogId {
        match self {
            LogRef::Membership => community,
            LogRef::Channel(c) | LogRef::Keys(c) => *c,
            LogRef::Thread { thread, .. } => *thread,
        }
    }
}
