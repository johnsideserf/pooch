//! The entry-kind registry (protocol-outline §5.2, §10, §15).
//!
//! A kind is a `u32`. Every kind is either **critical** (it changes what the
//! log means, so an app that doesn't understand it can't take part where it
//! counts) or **optional** (stored and synced, but not shown).
//!
//! An app must be able to tell which one an *unknown* kind is, so the flag
//! is part of the number itself: **even codes are critical, odd codes are
//! optional**. The registry below assigns codes that follow this rule, and a
//! unit test checks it.
//!
//! ## The community's level
//!
//! An app that meets an unknown critical kind can't tell what it does, or
//! whether whoever signed it was allowed to. So the kind by itself stops
//! nobody: otherwise any member could stop everybody by making one up.
//! Instead:
//!
//! 1. Every critical kind that a later version adds, and every other change
//!    of what counts, belongs to a **level** above [`LEVEL`].
//! 2. It counts only where the community had reached that level: in the
//!    entry's own past, or for content and key-log entries at their
//!    `auth_heads`. The owner raises the level with a
//!    [`Kind::PROTOCOL_LEVEL`] entry, which every version understands.
//! 3. An app in a community above its own level stops, and asks for an
//!    update. It goes by that entry and not by the new kinds.
//! 4. Nothing that a later level adds may undo the entry that raised the
//!    level, or what that one rests on.
//! 5. The server is updated first. An honest one takes no level above its
//!    own, so an app asks what the server knows before it raises one.
//!
//! So an old app that goes on is right to ignore the unknown kind: it counts
//! for new apps neither. And wherever it counts, the entry that raised the
//! level is in its past, so an old app that has the one has the other, and
//! has stopped.
//!
//! Each known kind also says which log it belongs in: the membership log
//! (authority, identity chains, channel list, agents), a content log (one
//! per channel or thread), or, from spike 4, the community's **key log**
//! (MLS key packages, Commits, the sequencer's order, history grants). The
//! key log is kept apart from the membership log so that key-material
//! churn never rebuilds the authority view.

use core::fmt;

/// The level that every community starts at (see the module docs).
pub const FIRST_LEVEL: u32 = 1;

/// The highest level this build understands. 1 is recovery codes (spike
/// 17).
pub const LEVEL: u32 = 1;

/// An entry kind code.
#[derive(Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Kind(pub u32);

/// Which kind of log an entry kind lives in.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum LogClass {
    /// The community's membership log.
    Membership,
    /// A channel or thread log.
    Content,
    /// The community's key log (MLS handshake and history grants).
    Key,
}

/// Registry metadata for a known kind.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct KindInfo {
    /// The kind code.
    pub kind: Kind,
    /// Stable lowercase name, as used in the docs.
    pub name: &'static str,
    /// The log class this kind belongs in.
    pub log: LogClass,
}

macro_rules! kinds {
    ($($(#[$doc:meta])* $konst:ident = $code:expr, $name:expr, $log:ident;)+) => {
        impl Kind {
            $($(#[$doc])* pub const $konst: Kind = Kind($code);)+
        }

        /// Every kind this build understands.
        pub const REGISTRY: &[KindInfo] = &[
            $(KindInfo { kind: Kind::$konst, name: $name, log: LogClass::$log },)+
        ];
    };
}

kinds! {
    // ----- membership log -----
    /// Creates the community; also the founder's identity genesis.
    COMMUNITY_GENESIS = 0, "community_genesis", Membership;
    /// Starts a per-community identity chain, signed by its first device.
    IDENTITY_GENESIS = 2, "identity_genesis", Membership;
    /// Adds a device to the author's identity chain.
    DEVICE_ADD = 4, "device_add", Membership;
    /// Revokes a device from the author's identity chain.
    DEVICE_REMOVE = 6, "device_remove", Membership;
    /// Adds an identity as a member.
    MEMBER_ADD = 8, "member_add", Membership;
    /// Sets a member's role (admin, mod, member).
    ROLE_SET = 10, "role_set", Membership;
    /// Bans a member.
    BAN = 12, "ban", Membership;
    /// Lifts a ban (or, by the owner, dismisses a pending one).
    UNBAN = 14, "unban", Membership;
    /// Creates a channel; the channel ID is this entry's ID.
    CHANNEL_CREATE = 16, "channel_create", Membership;
    /// Changes a channel's name or topic (last-writer-wins).
    CHANNEL_SET = 18, "channel_set", Membership;
    /// Certifies an agent identity, signed by its owner.
    AGENT_CERT = 20, "agent_cert", Membership;
    /// Admin caps for an agent.
    AGENT_CAP = 22, "agent_cap", Membership;
    /// The ordered server list (primary first), signed by the owner.
    SERVER_LIST = 24, "server_list", Membership;
    /// Makes a channel restricted to listed members, or open again.
    CHANNEL_MEMBERS = 26, "channel_members", Membership;
    /// Opens a DM or group DM; the DM's log ID is this entry's ID.
    DM_OPEN = 28, "dm_open", Membership;
    /// Pauses or resumes an agent, signed by its owner (spike 7).
    AGENT_PAUSE = 30, "agent_pause", Membership;
    /// Mutes or unmutes an agent, signed by an admin (spike 7).
    AGENT_MUTE = 32, "agent_mute", Membership;
    /// Takes a member out without banning them (spike 10): they can come
    /// back with a new invite. Critical, so an old app never goes on
    /// treating someone who was removed as a member.
    MEMBER_REMOVE = 34, "member_remove", Membership;
    /// Names an identity's devices anew, signed with its recovery code
    /// (spike 17). Critical: an old app would go on trusting the devices
    /// it overrules.
    IDENTITY_RECOVER = 36, "identity_recover", Membership;
    /// Raises the community's level, signed by its owner (see the
    /// module docs).
    PROTOCOL_LEVEL = 38, "protocol_level", Membership;
    /// Declares chosen bans, removals and demotions void, as if they had
    /// never been, signed by the community's owner. Critical: an old app
    /// would see other members and channels.
    VOID = 40, "void", Membership;
    /// A member's own display name and avatar (last-writer-wins; optional:
    /// an old app shows the key-derived name instead).
    PROFILE_SET = 31, "profile_set", Membership;

    // ----- key log (spike 4) -----
    /// A device's MLS KeyPackage.
    KEY_PACKAGE = 128, "key_package", Key;
    /// An MLS Commit (with its Welcome) proposed for one group epoch.
    MLS_COMMIT = 130, "mls_commit", Key;
    /// A sequencer's choice of the one Commit for a group epoch.
    MLS_ORDER = 132, "mls_order", Key;
    /// Old period keys sealed to one joining device (history sharing).
    HISTORY_GRANT = 134, "history_grant", Key;
    /// A piece of an MLS message too large for one entry (content-addressed).
    KEY_BLOB = 136, "key_blob", Key;

    // ----- channel and thread logs -----
    /// A chat message.
    MESSAGE = 64, "message", Content;
    /// Replaces a message's text.
    EDIT = 66, "edit", Content;
    /// Best-effort tombstone for a message.
    DELETE = 68, "delete", Content;
    /// Adds or removes a reaction (optional: old apps can skip it).
    REACT = 65, "react", Content;
    /// Opens a thread on a message; the thread log ID is this entry's ID.
    THREAD_OPEN = 67, "thread_open", Content;
    /// Sets task fields on a thread (optional: old apps can skip it).
    TASK_SET = 69, "task_set", Content;
    /// An agent asks for approval of one exact action (optional: an old
    /// app can't show the buttons, and the action just waits).
    APPROVAL_REQUEST = 71, "approval_request", Content;
    /// An approver's answer to an `approval_request` (optional).
    APPROVAL_RESPONSE = 73, "approval_response", Content;
}

impl Kind {
    /// Critical kinds have an even code. Works for unknown kinds too.
    pub const fn is_critical(self) -> bool {
        self.0 & 1 == 0
    }

    /// Registry metadata, if this build knows the kind.
    pub fn info(self) -> Option<&'static KindInfo> {
        REGISTRY.iter().find(|k| k.kind == self)
    }

    /// True if this build knows the kind.
    pub fn is_known(self) -> bool {
        self.info().is_some()
    }

    /// The registry name, or `None` for an unknown kind.
    pub fn name(self) -> Option<&'static str> {
        self.info().map(|k| k.name)
    }
}

impl fmt::Debug for Kind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.name() {
            Some(n) => f.write_str(n),
            None => write!(f, "kind({})", self.0),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn codes_follow_the_parity_rule() {
        // Optional kinds: react, thread_open, task_set, and from spike 7
        // profile_set and the approval pair. Everything else changes what
        // the log means, so it is critical.
        let optional = [
            Kind::REACT,
            Kind::THREAD_OPEN,
            Kind::TASK_SET,
            Kind::PROFILE_SET,
            Kind::APPROVAL_REQUEST,
            Kind::APPROVAL_RESPONSE,
        ];
        for info in REGISTRY {
            assert_eq!(
                info.kind.is_critical(),
                !optional.contains(&info.kind),
                "{} has the wrong parity",
                info.name
            );
        }
    }

    #[test]
    fn codes_and_names_are_unique() {
        for (i, a) in REGISTRY.iter().enumerate() {
            for b in &REGISTRY[i + 1..] {
                assert_ne!(a.kind, b.kind);
                assert_ne!(a.name, b.name);
            }
        }
    }

    #[test]
    fn unknown_kinds_carry_their_flag() {
        assert!(!Kind(1001).is_known());
        assert!(!Kind(1001).is_critical());
        assert!(Kind(1000).is_critical());
    }

    #[test]
    fn log_classes() {
        assert_eq!(Kind::BAN.info().map(|i| i.log), Some(LogClass::Membership));
        assert_eq!(Kind::MESSAGE.info().map(|i| i.log), Some(LogClass::Content));
        assert_eq!(
            Kind::SERVER_LIST.info().map(|i| i.log),
            Some(LogClass::Membership)
        );
        assert_eq!(Kind::MLS_COMMIT.info().map(|i| i.log), Some(LogClass::Key));
    }
}
